//! Redis transport — a connector that speaks to a single server or a sharded
//! cluster behind one type.
//!
//! # There is no pool here, and that is not a gap
//!
//! Both backends **multiplex**: one socket carries every concurrent command,
//! and the client matches each reply to the request that asked for it. A
//! [`RedisConnection`] is a handle to that socket, so cloning it costs nothing
//! and opens nothing — and a pool on top would add sockets without adding
//! throughput.
//!
//! Worth saying plainly, because the database layer next door *does* pool and
//! the difference is not an oversight. A SQL connection is **exclusive** for the
//! length of a statement, so concurrency there means more connections. A Redis
//! connection is not, so concurrency here means more requests in flight on the
//! one connection.
//!
//! Two things follow, and they are what [`RedisSettings`] is for.
//!
//! **There is nothing to size.** A process holds one connection per client —
//! one per node, on a cluster — so a server's `maxclients` divided by the number
//! of processes is the whole calculation, and no setting here moves it. Nothing
//! to exhaust means no `acquire` to queue on either: the hot-path failure a
//! pool's acquire timeout converts into a legible error arrives here in a
//! different shape, as a command that never returns, and
//! [`response_timeout`](RedisSettings::response_timeout) is what converts *that*
//! one.
//!
//! **There is nothing to recycle.** A pool guards against the socket a proxy
//! silently dropped by retiring connections after a while and opening fresh
//! ones. With one socket there is no fresh one to hand out, and a
//! `MultiplexedConnection` does not re-establish itself: once the socket is
//! gone, every command on every clone fails **for the life of the process**.
//! [`reconnect`](RedisSettings::reconnect) is the guard that applies to this
//! shape, and the one worth setting.

use std::time::Duration;

use rainier_support::{Error, Result};
use redis::aio::MultiplexedConnection;
use redis::io::tcp::{socket2::TcpKeepalive, TcpSettings};
use redis::{Cmd, FromRedisValue, IntoConnectionInfo};

use crate::SharedRedis;

/// How long a socket may be idle before the operating system asks the other
/// end whether it is still there, and how long it waits between asking again.
///
/// A server whose machine or network goes away closes nothing. A command it
/// had already taken, or a subscriber that only ever reads, then waits on a
/// socket nobody will write to again, with no error to recover from. This is
/// what turns that into one. It says nothing about a server that is there and
/// slow: see [`RedisSettings::response_timeout`] for that.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(15);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);

/// How long sent bytes may go unacknowledged before the socket is given up.
/// Linux otherwise goes on resending for about a quarter of an hour.
#[cfg(target_os = "linux")]
const UNACKNOWLEDGED_FOR: Duration = Duration::from_secs(30);

/// How many times a cluster connection dials a node it lost before leaving it
/// out: about six seconds, a refusal being immediate.
///
/// Without a limit it dials for as long as its slot map names the address, and
/// a node that came back at another one is named until something makes the
/// client read the map again. A node left out by mistake is dialled again by
/// the first command redirected to it, and by the next refresh.
#[cfg(feature = "redis-cluster")]
const NODE_REPAIR_ATTEMPTS: std::num::NonZeroUsize = std::num::NonZeroUsize::new(10).unwrap();

/// How long a subscription may hear nothing before it asks the server for a
/// sign of life, and how long it waits for one.
const SUBSCRIPTION_QUIET: Duration = Duration::from_secs(15);
const SUBSCRIPTION_ANSWER: Duration = Duration::from_secs(5);

/// How long opening a subscription may take where no connect timeout was
/// declared. A subscriber runs in a loop that tries again, and one attempt that
/// never ends is a loop that has stopped.
const SUBSCRIBE_WITHIN: Duration = Duration::from_secs(10);

/// The socket options every connection is opened with.
fn tcp_settings() -> TcpSettings {
    let settings = TcpSettings::default().set_keepalive(
        TcpKeepalive::new().with_time(KEEPALIVE_IDLE).with_interval(KEEPALIVE_INTERVAL),
    );
    #[cfg(target_os = "linux")]
    let settings = settings.set_user_timeout(UNACKNOWLEDGED_FOR);
    settings
}

/// A client for one server, with [`tcp_settings`].
fn single_client(url: &str) -> redis::RedisResult<redis::Client> {
    redis::Client::open(url.into_connection_info()?.set_tcp_settings(tcp_settings()))
}

/// How the connector reaches Redis.
#[derive(Clone)]
enum Backend {
    Single(redis::Client),
    #[cfg(feature = "redis-cluster")]
    Cluster(Box<redis::cluster::ClusterClient>),
}

/// What a connection may wait for, and what it does when its socket goes away.
///
/// **Not a pool**, because there is nothing here to pool — see the [module
/// docs](self) for why one socket is the right answer for Redis and what
/// changes as a result. These are the settings that shape of connection can
/// actually honour.
///
/// Every field is optional and **nothing is set by default**, so a connector
/// built without settings behaves exactly as it did before this type existed:
/// no timeouts, and no recovery from a dropped socket. Each one changes *when*
/// an application is told about a failure rather than whether it has one, which
/// is a deployment's decision rather than a default worth imposing on
/// everybody's tests.
///
/// ```
/// use std::time::Duration;
/// use rainier_drivers::{Reconnect, RedisSettings};
///
/// let settings = RedisSettings::new()
///     .connect_timeout(Duration::from_secs(2))
///     .response_timeout(Duration::from_millis(500))
///     .reconnect(Reconnect::new().max_backoff(Duration::from_secs(2)));
/// # let _ = settings;
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedisSettings {
    connect_timeout: Option<Duration>,
    response_timeout: Option<Duration>,
    command_deadline: Option<Duration>,
    reconnect: Option<Reconnect>,
}

impl Default for RedisSettings {
    /// **Reconnection is on.**
    ///
    /// It used to be off, on the reasoning that an application declaring no
    /// settings should get the behaviour it had before settings existed. That
    /// reasoning preserved a landmine: the behaviour it had was a connection
    /// that dies permanently the first time its socket drops, and every clone
    /// of it — the cache's, the queue's, the broadcaster's — dies with it until
    /// the process restarts.
    ///
    /// Production found it. A Redis pod was OOM-killed and came back in about
    /// a hundred seconds. The broadcast *subscriber* had its own retry loop and
    /// reconnected; the *publisher* was one of these connections and did not,
    /// so every feed for every session was built correctly and then thrown away
    /// at the final `PUBLISH` for twenty-two minutes, until someone restarted
    /// the workers.
    ///
    /// Surviving a dropped socket is not a tuning choice an application should
    /// have to know to make. The cost is spelled out in [`Reconnect`] — at
    /// least one command fails per loss, always — and that is the right
    /// default to pay: one failed command against every command until a human
    /// intervenes.
    ///
    /// [`without_reconnect`](RedisSettings::without_reconnect) opts out.
    fn default() -> Self {
        Self {
            connect_timeout: None,
            response_timeout: None,
            command_deadline: None,
            // Capped backoff, because this policy also governs the *first*
            // connection. Uncapped, a Redis that is down at boot backs off
            // exponentially through six attempts and the pod looks hung rather
            // than failing its readiness probe with something to read.
            reconnect: Some(Reconnect::new().max_backoff(Duration::from_secs(2))),
        }
    }
}

impl RedisSettings {
    /// Nothing set — the connector's behaviour with no settings at all.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How long opening a connection may take before it fails.
    ///
    /// Covers the socket *and* the handshake, which matters: a server that
    /// accepts the connection and then does not answer is indistinguishable
    /// from one that is merely slow, and without this the wait is however long
    /// the operating system's own connect takes — which for a silently dropped
    /// route is minutes.
    ///
    /// Applies to reconnection attempts too, so a connection being
    /// re-established cannot stall longer than this per attempt.
    #[must_use]
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// How long a command may wait for its reply before it fails.
    ///
    /// **The one to set on a hot path.** Sessions, cache reads, rate limits,
    /// queue pushes and broadcast publishes all go through Redis, so a server
    /// that accepted a command and never answered stalls every one of them at
    /// once — and the symptom is "the whole site is slow", which names nothing
    /// and points at nothing. A response timeout turns that into a
    /// [`ServiceUnavailable`](rainier_support::ErrorKind::ServiceUnavailable)
    /// that says Redis, which is the difference between an outage somebody can
    /// act on and an afternoon spent reading dashboards.
    ///
    /// Size it against what the call can afford, not against what Redis
    /// normally takes: a request that waits five seconds for a cache read has
    /// already failed the person waiting for it.
    #[must_use]
    pub fn response_timeout(mut self, timeout: Duration) -> Self {
        self.response_timeout = Some(timeout);
        self
    }

    /// The longest a whole call may take, retries and topology refreshes
    /// included, before [`RedisClient`] and [`SharedRedis`]
    /// give up on it and fail it.
    ///
    /// **Not the same thing as [`response_timeout`](Self::response_timeout).**
    /// That one is the client's, per reply on a socket. This one is ours,
    /// around everything: opening the connection, the client's own retries,
    /// and — on a cluster — the time a command spends queued behind a slot
    /// refresh. The cluster client refreshes its slot map under a lock that
    /// every command waits on, and it asks a node it already knows: a node
    /// that hung without closing its sockets answers neither yes nor no, so
    /// the refresh, and every command behind it, waits as long as the socket
    /// does. That wedged every identity replica on 2026-11-30 until they were
    /// restarted by hand.
    ///
    /// A call that runs out of time also **drops the connection** it was
    /// made on, so the next call opens a fresh one — on a cluster, a fresh
    /// slot map read from the seeds — rather than queueing behind the same
    /// stuck one.
    ///
    /// Unset, nothing bounds a call but the client's own timeouts.
    #[must_use]
    pub fn command_deadline(mut self, deadline: Duration) -> Self {
        self.command_deadline = Some(deadline);
        self
    }

    /// Re-establish the connection when its socket is lost.
    ///
    /// **The guard that replaces a pool's recycling-by-age.** Without it a
    /// dropped socket is permanent: the connection does not re-open itself, and
    /// every clone of it — the cache's, the queue's, the broadcaster's — fails
    /// every command until the process restarts. The usual cause is not a Redis
    /// outage at all but a proxy or a NAT table dropping a connection that had
    /// been idle, which is why the failure arrives at three in the morning and
    /// looks like nothing.
    ///
    /// The cost is spelled out in [`Reconnect`]: at least one command fails per
    /// loss, always. What this buys is that the *next* one does not.
    #[must_use]
    pub fn reconnect(mut self, reconnect: Reconnect) -> Self {
        self.reconnect = Some(reconnect);
        self
    }

    /// Do not re-establish the connection when its socket is lost.
    ///
    /// The connection then fails every command for the life of the process
    /// once its socket drops. Worth having for a caller that manages its own
    /// reconnection — a subscriber loop that reopens the connection itself
    /// gains nothing from a manager underneath it — and worth nothing else.
    #[must_use]
    pub fn without_reconnect(mut self) -> Self {
        self.reconnect = None;
        self
    }

    /// The connect timeout, if one was declared.
    #[must_use]
    pub fn connect_timeout_period(&self) -> Option<Duration> {
        self.connect_timeout
    }

    /// The response timeout, if one was declared.
    #[must_use]
    pub fn response_timeout_period(&self) -> Option<Duration> {
        self.response_timeout
    }

    /// The command deadline, if one was declared.
    #[must_use]
    pub fn command_deadline_period(&self) -> Option<Duration> {
        self.command_deadline
    }

    /// The reconnection policy, if one was declared.
    #[must_use]
    pub fn reconnection(&self) -> Option<Reconnect> {
        self.reconnect
    }

    /// Whether nothing at all is declared.
    ///
    /// The connector takes a different path for these, so that an application
    /// which declares no settings runs the same code it ran before settings
    /// existed rather than a configured path that happens to be configured with
    /// nothing.
    #[must_use]
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Whether these settings can be honoured, and a message when they cannot.
    ///
    /// Checked where a connector is built, so a bad declaration fails at boot
    /// rather than becoming a connection that quietly ignores what it was told.
    ///
    /// # Errors
    ///
    /// When a timeout is zero, or a reconnection policy would never reconnect.
    pub fn validate(&self) -> Result<()> {
        if self.connect_timeout == Some(Duration::ZERO) {
            return Err(Error::internal(
                "a `connect_timeout` of zero expires before the socket is open, so every \
                 connection fails; leave it unset to wait as long as the operating system does",
            ));
        }

        if self.response_timeout == Some(Duration::ZERO) {
            return Err(Error::internal(
                "a `response_timeout` of zero expires before the reply can arrive, so every \
                 command fails; leave it unset to wait indefinitely",
            ));
        }

        if self.command_deadline == Some(Duration::ZERO) {
            return Err(Error::internal(
                "a `command_deadline` of zero expires before any command can be sent, so every \
                 call fails; leave it unset to bound calls by the client's own timeouts only",
            ));
        }

        if let Some(reconnect) = self.reconnect {
            reconnect.validate()?;
        }
        Ok(())
    }

    /// These settings as the client's own connection options.
    ///
    /// Both timeouts are passed through as declared, `None` included. redis
    /// 1.x defaults to a 500ms response and 1s connect timeout where 0.27 had
    /// none; leaving an undeclared one to the client would have given every
    /// deployment a timeout it never asked for.
    fn async_config(&self) -> redis::AsyncConnectionConfig {
        redis::AsyncConnectionConfig::new()
            .set_connection_timeout(self.connect_timeout)
            .set_response_timeout(self.response_timeout)
    }

    /// These settings as the client's own reconnection options.
    ///
    /// Only the fields that were declared are set, so the rest stay at the
    /// client's defaults rather than at a second set of numbers kept here.
    fn manager_config(&self, reconnect: Reconnect) -> redis::aio::ConnectionManagerConfig {
        let mut config = redis::aio::ConnectionManagerConfig::new()
            .set_number_of_retries(reconnect.attempts as usize);

        if let Some(ceiling) = reconnect.max_backoff {
            config = config.set_max_delay(ceiling);
        }
        // As declared, `None` included — see `async_config`.
        config
            .set_connection_timeout(self.connect_timeout)
            .set_response_timeout(self.response_timeout)
    }
}

/// How hard to try to get the connection back.
///
/// **One command still fails per loss**, always: the failure is how the
/// connection finds out it is gone. Everything here is about the commands after
/// that one — whether they fail too, and for how long.
///
/// The defaults are the client's own: six attempts with an exponentially
/// growing wait between them, about six seconds in total. That is a deliberate
/// choice not to invent numbers, so a connector that declares
/// [`Reconnect::new`] and one that reaches the client directly agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconnect {
    attempts: u32,
    max_backoff: Option<Duration>,
}

impl Default for Reconnect {
    fn default() -> Self {
        Self { attempts: DEFAULT_RECONNECT_ATTEMPTS, max_backoff: None }
    }
}

/// What the client retries a lost connection by default.
///
/// Mirrored rather than invented — the client's own
/// `DEFAULT_NUMBER_OF_CONNECTION_RETRIES` — so that declaring the default
/// explicitly and leaving it out mean the same thing.
const DEFAULT_RECONNECT_ATTEMPTS: u32 = 6;

impl Reconnect {
    /// The client's own retry policy.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many times to retry re-establishing the connection.
    ///
    /// Once these are spent the connection stays down and commands go on
    /// failing, so this is not "give up and lose Redis" — a later attempt can
    /// still succeed — but the wait between attempts grows exponentially, and a
    /// large number is mostly a long tail of waiting.
    #[must_use]
    pub fn attempts(mut self, attempts: u32) -> Self {
        self.attempts = attempts;
        self
    }

    /// A ceiling on the wait between attempts.
    ///
    /// Worth setting. The wait doubles each time, so on a server that stays
    /// down the later attempts are minutes apart — and when it comes back, the
    /// application does not: it is asleep until whatever wait it last started.
    /// A ceiling bounds how stale that can get.
    #[must_use]
    pub fn max_backoff(mut self, ceiling: Duration) -> Self {
        self.max_backoff = Some(ceiling);
        self
    }

    /// How many retries this policy allows.
    #[must_use]
    pub fn attempt_limit(&self) -> u32 {
        self.attempts
    }

    /// The ceiling on the wait between attempts, if one was declared.
    #[must_use]
    pub fn backoff_ceiling(&self) -> Option<Duration> {
        self.max_backoff
    }

    /// Whether this policy can reconnect at all.
    ///
    /// # Errors
    ///
    /// When it allows no attempts, which reads as reconnection being on and
    /// behaves as it being off.
    fn validate(&self) -> Result<()> {
        if self.attempts == 0 {
            return Err(Error::internal(
                "a reconnection policy of zero attempts never reconnects, which is what leaving \
                 `reconnect` out already means; give it attempts or leave it out",
            ));
        }

        if self.max_backoff == Some(Duration::ZERO) {
            return Err(Error::internal(
                "a `max_backoff` of zero retries with no wait at all, which spends every attempt \
                 in the instant the connection dropped and reconnects to nothing",
            ));
        }
        Ok(())
    }
}

/// A live connection, single-node or cluster.
///
/// Both variants multiplex, so this is cheap to clone and does not need a pool:
/// concurrent commands share one socket per node and are matched up by the
/// client. A pool on top would add sockets without adding throughput.
///
/// # Not `rainier_queue::RedisConnection`
///
/// That one is a **declaration** — a URL and some settings, in the queue's
/// `connections` section, sibling to its `SqsConnection` and `KafkaConnection`.
/// This one is an open socket. Both names are right for their own family
/// ([`MemcachedConnector`](crate::MemcachedConnector) and
/// [`MemcachedConnection`](crate::MemcachedConnection) are the same pair here),
/// so neither is renamed to avoid the other — but nothing imports both today,
/// and anything that starts to should alias one at the `use`.
#[derive(Clone)]
pub enum RedisConnection {
    /// A multiplexed connection to one server.
    ///
    /// **Does not re-establish itself.** When the socket goes, every clone of
    /// this fails every command until the process restarts — see
    /// [`Reconnecting`](Self::Reconnecting), which is the same connection with
    /// that one difference.
    Single(MultiplexedConnection),

    /// The same multiplexed connection, re-opened when it is lost.
    ///
    /// What [`RedisSettings::reconnect`] asks for. One command still fails per
    /// loss — that failure is how the connection learns it is gone — and the
    /// ones after it do not.
    Reconnecting(redis::aio::ConnectionManager),

    /// A connection to a cluster, routing each command to the owning shard.
    #[cfg(feature = "redis-cluster")]
    Cluster(redis::cluster_async::ClusterConnection),
}

impl RedisConnection {
    /// Run a command and decode its reply.
    ///
    /// Takes `&mut self` because the underlying connections do; clone the
    /// connection rather than sharing one behind a lock, which is what makes
    /// concurrent use possible at all.
    pub async fn query<T: FromRedisValue>(&mut self, command: &Cmd) -> Result<T> {
        self.query_raw(command).await.map_err(redis_error)
    }

    /// [`query`](Self::query), with the client's own error — for a caller in
    /// this crate that has to tell a lost connection from a refused command.
    pub(crate) async fn query_raw<T: FromRedisValue>(
        &mut self,
        command: &Cmd,
    ) -> redis::RedisResult<T> {
        match self {
            RedisConnection::Single(connection) => command.query_async(connection).await,
            RedisConnection::Reconnecting(connection) => command.query_async(connection).await,
            #[cfg(feature = "redis-cluster")]
            RedisConnection::Cluster(connection) => command.query_async(connection).await,
        }
    }

    /// Run a pipeline and decode its replies.
    ///
    /// On a cluster every key in the pipeline has to share a slot: the client
    /// sends the whole pipeline to the node that owns the first key, and a
    /// second slot is a cross-slot error rather than a split. Commands for one
    /// hash tag are one slot.
    pub(crate) async fn query_pipeline_raw<T: FromRedisValue>(
        &mut self,
        pipeline: &redis::Pipeline,
    ) -> redis::RedisResult<T> {
        match self {
            RedisConnection::Single(connection) => pipeline.query_async(connection).await,
            RedisConnection::Reconnecting(connection) => pipeline.query_async(connection).await,
            #[cfg(feature = "redis-cluster")]
            RedisConnection::Cluster(connection) => pipeline.query_async(connection).await,
        }
    }

    /// Run `script` with `keys` and `args`: by its hash, falling back to its
    /// source when the server has not seen it.
    ///
    /// # Errors
    ///
    /// Before anything is sent, when `keys` span more than one hash slot — see
    /// [`RedisScript`](crate::RedisScript) — and otherwise as
    /// [`query`](Self::query).
    pub async fn eval<T, K, A>(
        &mut self,
        script: &crate::RedisScript,
        keys: &[K],
        args: &[A],
    ) -> Result<T>
    where
        T: FromRedisValue,
        K: AsRef<str>,
        A: redis::ToRedisArgs,
    {
        self.eval_raw(script, keys, args).await?.map_err(redis_error)
    }

    /// [`eval`](Self::eval), with the client's own error. The outer `Result` is
    /// the slot check.
    pub(crate) async fn eval_raw<T, K, A>(
        &mut self,
        script: &crate::RedisScript,
        keys: &[K],
        args: &[A],
    ) -> Result<redis::RedisResult<T>>
    where
        T: FromRedisValue,
        K: AsRef<str>,
        A: redis::ToRedisArgs,
    {
        let invocation = script.invocation(keys, args)?;
        Ok(match self {
            RedisConnection::Single(connection) => invocation.invoke_async(connection).await,
            RedisConnection::Reconnecting(connection) => invocation.invoke_async(connection).await,
            #[cfg(feature = "redis-cluster")]
            RedisConnection::Cluster(connection) => invocation.invoke_async(connection).await,
        })
    }

    /// Run a command, ignoring its reply.
    pub async fn run(&mut self, command: &Cmd) -> Result<()> {
        self.query::<()>(command).await
    }

    /// Whether this connection is talking to a cluster.
    #[must_use]
    pub fn is_cluster(&self) -> bool {
        match self {
            RedisConnection::Single(_) | RedisConnection::Reconnecting(_) => false,
            #[cfg(feature = "redis-cluster")]
            RedisConnection::Cluster(_) => true,
        }
    }

    /// Whether this connection re-opens itself after losing its socket.
    ///
    /// A cluster connection does, of its own accord. A single-server one does
    /// only where [`RedisSettings::reconnect`] asked for it, and this is the
    /// way to check at boot that it was asked for.
    #[must_use]
    pub fn reconnects(&self) -> bool {
        match self {
            RedisConnection::Single(_) => false,
            RedisConnection::Reconnecting(_) => true,
            #[cfg(feature = "redis-cluster")]
            RedisConnection::Cluster(_) => true,
        }
    }
}

impl std::fmt::Debug for RedisConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            RedisConnection::Single(_) => "RedisConnection::Single",
            RedisConnection::Reconnecting(_) => "RedisConnection::Reconnecting",
            #[cfg(feature = "redis-cluster")]
            RedisConnection::Cluster(_) => "RedisConnection::Cluster",
        })
    }
}

/// Opens connections to Redis.
///
/// Shared by [`rainier-cache`] and [`rainier-queue`] rather than each building
/// its own, so an application configures Redis once and both use the same
/// client — one version of the protocol code, one set of connections, one place
/// where a URL is parsed.
///
/// ```no_run
/// use rainier_drivers::RedisConnector;
///
/// # async fn run() -> rainier_support::Result<()> {
/// let redis = RedisConnector::open("redis://127.0.0.1/")?;
/// # Ok(()) }
/// ```
///
/// A sharded cluster needs the `redis-cluster` feature — see
/// [`open_cluster`](RedisConnector::open_cluster), whose example cannot live
/// here because this one compiles without it.
///
/// [`rainier-cache`]: https://docs.rs/rainier-cache
/// [`rainier-queue`]: https://docs.rs/rainier-queue
#[derive(Clone)]
pub struct RedisConnector {
    backend: Backend,
    description: String,
    settings: RedisSettings,
    /// Where [`subscribe`](Self::subscribe) opens its own connection.
    ///
    /// A subscriber cannot share the multiplexed connection: once a Redis
    /// connection subscribes it accepts nothing but more subscribe and
    /// unsubscribe commands, so a shared one would take the cache and the
    /// queue down with it.
    ///
    /// One node's address even on a cluster. Ordinary `PUBLISH` is propagated
    /// across the whole cluster — it is not slot-routed, which is why cluster
    /// mode has a separate `SPUBLISH` for the sharded kind — so a subscriber
    /// on any single node sees everything published anywhere.
    pubsub_url: String,
}

impl RedisConnector {
    /// Open a connector to a single server.
    ///
    /// `redis://host:port/db`, or `rediss://` for TLS.
    ///
    /// No timeouts and no recovery from a dropped socket — see
    /// [`open_with`](Self::open_with), which is this with settings.
    pub fn open(url: &str) -> Result<Self> {
        Self::open_with(url, RedisSettings::new())
    }

    /// Open a connector to a single server, with settings.
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use rainier_drivers::{Reconnect, RedisConnector, RedisSettings};
    ///
    /// # fn run() -> rainier_support::Result<()> {
    /// let redis = RedisConnector::open_with(
    ///     "redis://127.0.0.1/",
    ///     RedisSettings::new()
    ///         .response_timeout(Duration::from_millis(500))
    ///         .reconnect(Reconnect::new()),
    /// )?;
    /// # let _ = redis; Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// When the URL cannot be parsed, or the settings cannot be honoured. Both
    /// fail here rather than at the first command, so a mistake is a boot
    /// failure rather than a connection that quietly ignores what it was told.
    pub fn open_with(url: &str, settings: RedisSettings) -> Result<Self> {
        settings.validate()?;

        let client = single_client(url).map_err(|e| {
            // The URL frequently contains a password, so it is not echoed.
            Error::internal(format!("could not open a Redis client: {e}"))
        })?;

        Ok(Self {
            backend: Backend::Single(client),
            description: "redis".to_string(),
            settings,
            pubsub_url: url.to_string(),
        })
    }

    /// Open a connector to a sharded cluster.
    ///
    /// Every URL is a **seed**: the client asks one of them for the cluster's
    /// shape and routes each key to the node that owns its slot. Give it more
    /// than one, or a single dead seed makes the whole cluster unreachable.
    ///
    /// ```no_run
    /// use rainier_drivers::RedisConnector;
    ///
    /// # fn run() -> rainier_support::Result<()> {
    /// let cluster = RedisConnector::open_cluster([
    ///     "redis://10.0.0.1:6379",
    ///     "redis://10.0.0.2:6379",
    ///     "redis://10.0.0.3:6379",
    /// ])?;
    /// # Ok(()) }
    /// ```
    #[cfg(feature = "redis-cluster")]
    pub fn open_cluster(urls: impl IntoIterator<Item = impl Into<String>>) -> Result<Self> {
        Self::open_cluster_with(urls, RedisSettings::new())
    }

    /// Open a connector to a sharded cluster, with settings.
    ///
    /// A cluster connection already re-establishes itself and already retries,
    /// so [`reconnect`](RedisSettings::reconnect) here **tightens** a policy
    /// rather than turning one on. That is worth knowing before leaving it out:
    /// the client's own default is sixteen retries with a wait that grows to
    /// roughly eleven minutes, which is a long time for a command on a hot path
    /// to be neither answered nor failed.
    ///
    /// # Errors
    ///
    /// When there are no seeds, when a URL cannot be parsed, or when the
    /// settings cannot be honoured.
    #[cfg(feature = "redis-cluster")]
    pub fn open_cluster_with(
        urls: impl IntoIterator<Item = impl Into<String>>,
        settings: RedisSettings,
    ) -> Result<Self> {
        settings.validate()?;

        let seeds: Vec<String> = urls.into_iter().map(Into::into).collect();
        if seeds.is_empty() {
            return Err(Error::internal("a Redis cluster needs at least one seed node"));
        }
        let count = seeds.len();
        let first_seed = seeds[0].clone();

        // No timeout is set that was not declared. What is set regardless is
        // what notices a node that has gone and stops looking for it.
        let mut builder = redis::cluster::ClusterClient::builder(seeds)
            .tcp_settings(tcp_settings())
            .max_connection_attempts(NODE_REPAIR_ATTEMPTS);
        if let Some(timeout) = settings.connect_timeout_period() {
            builder = builder.connection_timeout(timeout);
        }
        if let Some(timeout) = settings.response_timeout_period() {
            builder = builder.response_timeout(timeout);
        }
        if let Some(reconnect) = settings.reconnection() {
            builder = builder.retries(reconnect.attempt_limit());
            if let Some(ceiling) = reconnect.backoff_ceiling() {
                builder =
                    builder.max_retry_wait(ceiling.as_millis().min(u128::from(u64::MAX)) as u64);
            }
        }

        let client = builder
            .build()
            .map_err(|e| Error::internal(format!("could not open a Redis cluster client: {e}")))?;

        Ok(Self {
            backend: Backend::Cluster(Box::new(client)),
            description: format!("redis-cluster({count} seeds)"),
            settings,
            // The first seed, because a subscriber wants one node and any node
            // will do — see `pubsub_url`. `seeds` is non-empty, checked above.
            pubsub_url: first_seed,
        })
    }

    /// Listen for everything published to channels matching `pattern`.
    ///
    /// `PSUBSCRIBE`, on a **new connection of its own** — see
    /// [`pubsub_url`](Self::pubsub_url). A pattern rather than a channel list
    /// because the interesting subscribers do not know their channels up
    /// front: a socket server learns them as clients arrive and forgets them as
    /// they leave, and re-issuing `SUBSCRIBE` on every one of those would race
    /// the events it exists to deliver.
    ///
    /// Glob syntax is Redis's own, so a prefix pattern ends in `*`:
    /// `"app-production:*"`.
    ///
    /// # Cluster
    ///
    /// One node is enough. `PUBLISH` is broadcast across the cluster rather
    /// than routed to a slot — the sharded variant is a separate command,
    /// `SPUBLISH` — so a subscriber attached to any single node receives what
    /// every node publishes.
    ///
    /// # A server that goes away
    ///
    /// A subscriber only reads, so it would never find out about a server that
    /// vanished without closing the socket. One that has heard nothing for 15
    /// seconds therefore sends a `PING`, and ends if that is not answered
    /// within five.
    ///
    /// # Errors
    ///
    /// When the connection cannot be opened or the subscribe is refused, or
    /// both are not done within the
    /// [connect timeout](RedisSettings::connect_timeout), ten seconds where none
    /// is declared.
    pub async fn subscribe(&self, pattern: &str) -> Result<RedisSubscription> {
        let within = self.settings.connect_timeout_period().unwrap_or(SUBSCRIBE_WITHIN);
        tokio::time::timeout(within, self.open_subscription(pattern)).await.unwrap_or_else(|_| {
            Err(Error::service_unavailable(format!(
                "could not subscribe to `{pattern}`: Redis did not answer within {}ms",
                within.as_millis()
            )))
        })
    }

    async fn open_subscription(&self, pattern: &str) -> Result<RedisSubscription> {
        // Built here rather than reusing `backend`: a cluster client cannot
        // hand out a plain pub/sub connection, and this needs a plain one.
        let client = single_client(&self.pubsub_url).map_err(|e| {
            // Never echoed — a Redis URL routinely carries a password.
            Error::internal(format!("could not open a Redis subscriber: {e}"))
        })?;

        let mut pubsub = client.get_async_pubsub().await.map_err(|e| {
            Error::service_unavailable(format!("could not reach Redis to subscribe: {e}"))
        })?;

        pubsub.psubscribe(pattern).await.map_err(|e| {
            Error::service_unavailable(format!("could not subscribe to `{pattern}`: {e}"))
        })?;

        let (sink, stream) = pubsub.split();
        Ok(RedisSubscription {
            sink,
            stream,
            quiet: SUBSCRIPTION_QUIET,
            answer: SUBSCRIPTION_ANSWER,
            ended: false,
        })
    }

    /// Where [`subscribe`](Self::subscribe) connects.
    ///
    /// The connector's own URL for a single server, and the first seed for a
    /// cluster.
    #[must_use]
    pub fn pubsub_url(&self) -> &str {
        &self.pubsub_url
    }

    /// A label for diagnostics.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The settings every connection from this connector is opened with.
    #[must_use]
    pub fn settings(&self) -> &RedisSettings {
        &self.settings
    }

    /// Whether this connector talks to a cluster.
    #[must_use]
    pub fn is_cluster(&self) -> bool {
        match self.backend {
            Backend::Single(_) => false,
            #[cfg(feature = "redis-cluster")]
            Backend::Cluster(_) => true,
        }
    }

    /// Open a connection.
    ///
    /// Call it once and clone the result for concurrent use — each call opens a
    /// socket, and a caller that connects per operation will exhaust the
    /// server's connection limit under load.
    pub async fn connect(&self) -> Result<RedisConnection> {
        match &self.backend {
            // No special case for "nothing declared" any more. It used to take
            // a separate path that skipped the connection manager, so the
            // applications least likely to have thought about reconnection were
            // exactly the ones that did not get it.
            Backend::Single(client) => match self.settings.reconnection() {
                Some(reconnect) => client
                    .get_connection_manager_with_config(self.settings.manager_config(reconnect))
                    .await
                    .map(RedisConnection::Reconnecting)
                    .map_err(redis_error),
                None => client
                    .get_multiplexed_async_connection_with_config(&self.settings.async_config())
                    .await
                    .map(RedisConnection::Single)
                    .map_err(redis_error),
            },

            // The cluster's settings were baked into the client when it was
            // opened, because that is where its builder takes them.
            #[cfg(feature = "redis-cluster")]
            Backend::Cluster(client) => client
                .get_async_connection()
                .await
                .map(RedisConnection::Cluster)
                .map_err(redis_error),
        }
    }

    /// A connection that opens on its first command, and re-opens itself.
    ///
    /// Has to be called inside a Tokio runtime.
    pub(crate) fn connect_later(&self) -> RedisConnection {
        match &self.backend {
            Backend::Single(client) => {
                let config =
                    self.settings.manager_config(self.settings.reconnection().unwrap_or_default());
                RedisConnection::Reconnecting(
                    redis::aio::ConnectionManager::new_lazy_with_config(client.clone(), config)
                        .expect("only resubscribing without a push sender is refused"),
                )
            }
            #[cfg(feature = "redis-cluster")]
            Backend::Cluster(client) => {
                // The timeouts again: a configuration replaces the client's.
                let mut config = redis::cluster::ClusterConfig::new();
                if let Some(timeout) = self.settings.connect_timeout_period() {
                    config = config.set_connection_timeout(timeout);
                }
                if let Some(timeout) = self.settings.response_timeout_period() {
                    config = config.set_response_timeout(timeout);
                }
                RedisConnection::Cluster(client.get_pending_async_connection_with_config(config))
            }
        }
    }

    /// Whether the server answers.
    pub async fn ping(&self) -> Result<bool> {
        let mut connection = self.connect().await?;
        let reply: String = connection.query(&redis::cmd("PING")).await?;
        Ok(reply.eq_ignore_ascii_case("pong"))
    }
}

/// Names the backend and the settings, and never the URL.
///
/// Hand-written rather than derived, and it stays that way: a Redis URL carries
/// its password inline — `redis://default:hunter2@host:6379` — so a derived
/// `Debug` would put it in the log of every process that dumped its
/// configuration at boot. [`RedisSettings`] holds no credential, so it is
/// rendered whole.
impl std::fmt::Debug for RedisConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisConnector")
            .field("backend", &self.description)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// Turn a Redis error into a framework one.
///
/// Everything is `ServiceUnavailable` rather than `Internal`, because a cache
/// or queue being unreachable is a dependency outage: it is retryable, it is
/// somebody's to page about, and it is not a bug in the request that hit it.
pub(crate) fn redis_error(error: redis::RedisError) -> Error {
    Error::new(
        rainier_support::ErrorKind::ServiceUnavailable,
        format!("Redis: {}", error.category_message()),
    )
    .with_source(anyhow_from(error))
}

/// `redis::RedisError` is `std::error::Error`, so anyhow can carry it.
fn anyhow_from(error: redis::RedisError) -> anyhow::Error {
    anyhow::Error::new(error)
}

/// A short description of what went wrong, for the message.
trait Category {
    fn category_message(&self) -> String;

    /// A `MOVED` or `ASK` redirect, said in words.
    fn redirect_message(&self) -> String;
}

impl Category for redis::RedisError {
    fn category_message(&self) -> String {
        // The full error frequently includes the connection string. The kind
        // and the detail are what a log line needs; the address is not.
        match self.kind() {
            redis::ErrorKind::Io => "the server could not be reached".to_string(),
            redis::ErrorKind::AuthenticationFailed => "authentication failed".to_string(),
            redis::ErrorKind::UnexpectedReturnType => {
                "the reply was not the expected type".to_string()
            }

            // The cluster kinds, each said rather than echoed.
            //
            // These used to fall to the arm below, whose `detail()` for a
            // redirect is the raw payload — a slot and an address, as in
            // `11221 :0`. That was the whole message. `Redis: 11221 :0`
            // appeared in every worker, session read and scheduled task for
            // three hours of a production outage without once saying that a
            // shard had lost its master, which is the only fact any of those
            // lines was carrying.
            redis::ErrorKind::Server(
                redis::ServerErrorKind::Moved | redis::ServerErrorKind::Ask,
            ) => self.redirect_message(),
            redis::ErrorKind::Server(redis::ServerErrorKind::ClusterDown) => {
                "the cluster is down: some slots have no node serving them".to_string()
            }
            redis::ErrorKind::Server(redis::ServerErrorKind::MasterDown) => {
                "the shard's master is down and the command cannot be served".to_string()
            }
            redis::ErrorKind::Server(redis::ServerErrorKind::TryAgain) => {
                "the slot is mid-migration; the command should be retried".to_string()
            }
            redis::ErrorKind::Server(redis::ServerErrorKind::CrossSlot) => {
                "the command's keys span more than one slot; they need a shared hash tag"
                    .to_string()
            }
            redis::ErrorKind::ClusterConnectionNotFound => {
                "no connection to the node that owns this slot".to_string()
            }

            redis::ErrorKind::Server(redis::ServerErrorKind::ResponseError) => {
                self.detail().unwrap_or("the server rejected the command").to_string()
            }
            _ => self.detail().unwrap_or("the command failed").to_string(),
        }
    }

    fn redirect_message(&self) -> String {
        let Some((address, slot)) = self.redirect_node() else {
            return "the cluster redirected the command, and the redirect could not be read"
                .to_string();
        };

        // An address of `:0` — no host, port zero — is a node the cluster
        // still credits with slots but has lost the address of; `CLUSTER
        // NODES` flags it `noaddr`. It is what a master that died with no
        // replica promoted in its place leaves behind, and the redirect is
        // unfollowable: there is nowhere to follow it to. Every command for a
        // key in that range gets this, indefinitely, and the shape of it is
        // nothing like an ordinary redirect — so it does not get an ordinary
        // redirect's wording.
        if address.is_empty() || address.starts_with(':') || address.ends_with(":0") {
            return format!(
                "slot {slot} has no reachable node: its master is gone and no replica took over"
            );
        }

        format!("slot {slot} has moved to {address}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_url_opens() {
        let connector = RedisConnector::open("redis://127.0.0.1:6379/").unwrap();

        assert!(!connector.is_cluster());
        assert_eq!(connector.description(), "redis");
    }

    #[test]
    fn a_rubbish_url_is_refused_without_echoing_it() {
        let err = RedisConnector::open("postgres://user:hunter2@host/db").unwrap_err();

        assert!(!err.message().contains("hunter2"), "{}", err.message());
    }

    #[test]
    #[cfg(feature = "redis-cluster")]
    fn a_cluster_needs_at_least_one_seed() {
        let err = RedisConnector::open_cluster(Vec::<String>::new()).unwrap_err();
        assert!(err.message().contains("at least one seed"), "{}", err.message());
    }

    #[test]
    #[cfg(feature = "redis-cluster")]
    fn a_cluster_reports_its_seed_count() {
        let connector =
            RedisConnector::open_cluster(["redis://10.0.0.1:6379", "redis://10.0.0.2:6379"])
                .unwrap();

        assert!(connector.is_cluster());
        assert!(connector.description().contains('2'), "{}", connector.description());
    }

    #[tokio::test]
    async fn connecting_to_nothing_is_a_503_not_a_500() {
        // A dependency being down is retryable and somebody's to page about;
        // it is not a bug in the request that happened to hit it.
        let connector = RedisConnector::open("redis://127.0.0.1:1/").unwrap();
        let err = connector.connect().await.unwrap_err();

        assert_eq!(err.status(), 503, "{}", err.message());
    }

    // --- settings -----------------------------------------------------------

    #[test]
    fn a_connector_with_no_settings_declares_none() {
        // The condition the connect path branches on: this is what keeps an
        // application that configured nothing on the code it ran before.
        assert!(RedisConnector::open("redis://127.0.0.1:6379/").unwrap().settings().is_unset());
    }

    #[test]
    fn the_settings_reach_the_connector_that_will_open_with_them() {
        let settings = RedisSettings::new()
            .connect_timeout(Duration::from_secs(2))
            .response_timeout(Duration::from_millis(250))
            .reconnect(Reconnect::new().attempts(3).max_backoff(Duration::from_secs(5)));

        let connector = RedisConnector::open_with("redis://127.0.0.1:6379/", settings).unwrap();

        assert!(!connector.settings().is_unset());
        assert_eq!(connector.settings().connect_timeout_period(), Some(Duration::from_secs(2)));
        assert_eq!(
            connector.settings().response_timeout_period(),
            Some(Duration::from_millis(250))
        );
        let reconnect = connector.settings().reconnection().expect("declared");
        assert_eq!(reconnect.attempt_limit(), 3);
        assert_eq!(reconnect.backoff_ceiling(), Some(Duration::from_secs(5)));
    }

    #[test]
    fn a_reconnection_policy_reaches_the_clients_own_options() {
        // One step further than the accessors: this is the value handed to the
        // client, so a setting that stopped being applied fails here.
        let settings = RedisSettings::new()
            .connect_timeout(Duration::from_secs(2))
            .response_timeout(Duration::from_millis(250));
        let reconnect = Reconnect::new().attempts(3).max_backoff(Duration::from_millis(1500));

        let rendered = format!("{:?}", settings.manager_config(reconnect));

        assert!(rendered.contains("number_of_retries: 3"), "{rendered}");
        assert!(rendered.contains("max_delay: Some(1.5s)"), "{rendered}");
        assert!(rendered.contains("connection_timeout: Some(2s)"), "{rendered}");
        assert!(rendered.contains("response_timeout: Some(250ms)"), "{rendered}");
    }

    #[test]
    fn an_undeclared_setting_is_left_at_the_clients_default_rather_than_ours() {
        // A second set of numbers kept here is a second set to drift — except
        // the two timeouts, which are passed as `None` on purpose: redis 1.x
        // defaults them to 500ms/1s where 0.27 had none, and an application
        // that never declared a timeout must not acquire one in an upgrade.
        let rendered = format!("{:?}", RedisSettings::new().manager_config(Reconnect::new()));

        assert!(rendered.contains("max_delay: None"), "{rendered}");
        assert!(rendered.contains("connection_timeout: None"), "{rendered}");
        assert!(rendered.contains("response_timeout: None"), "{rendered}");
        assert!(
            rendered.contains(&format!("number_of_retries: {DEFAULT_RECONNECT_ATTEMPTS}")),
            "{rendered}"
        );
    }

    #[test]
    fn a_zero_timeout_is_refused_rather_than_accepted_and_disabling_everything() {
        // Both read as "no waiting" and mean "nothing works", which is the
        // worst kind of setting to accept.
        let connect = RedisConnector::open_with(
            "redis://127.0.0.1:6379/",
            RedisSettings::new().connect_timeout(Duration::ZERO),
        )
        .unwrap_err();
        assert!(connect.message().contains("`connect_timeout` of zero"), "{}", connect.message());

        let response = RedisConnector::open_with(
            "redis://127.0.0.1:6379/",
            RedisSettings::new().response_timeout(Duration::ZERO),
        )
        .unwrap_err();
        assert!(
            response.message().contains("`response_timeout` of zero"),
            "{}",
            response.message()
        );
    }

    #[test]
    fn a_reconnection_that_would_never_reconnect_is_refused() {
        // It reads as reconnection being on and behaves as it being off, which
        // is exactly the belief that survives to production.
        let err = RedisConnector::open_with(
            "redis://127.0.0.1:6379/",
            RedisSettings::new().reconnect(Reconnect::new().attempts(0)),
        )
        .unwrap_err();

        assert!(err.message().contains("never reconnects"), "{}", err.message());
    }

    #[test]
    fn settings_are_refused_before_the_url_is_even_parsed() {
        // So a bad declaration cannot be masked by a URL that also happens to
        // be wrong, and so the message names the setting.
        let err = RedisConnector::open_with(
            "postgres://user:hunter2@host/db",
            RedisSettings::new().response_timeout(Duration::ZERO),
        )
        .unwrap_err();

        assert!(err.message().contains("`response_timeout`"), "{}", err.message());
        assert!(!err.message().contains("hunter2"), "{}", err.message());
    }

    #[test]
    fn no_debug_rendering_of_a_connector_discloses_the_url() {
        // A Redis DSN carries its password inline, so a configuration dump at
        // boot must not put it in the log of every process that started.
        let connector = RedisConnector::open_with(
            "redis://default:hunter2@cache.internal:6379/0",
            RedisSettings::new().response_timeout(Duration::from_millis(250)),
        )
        .unwrap();

        let rendered = format!("{connector:?}");
        assert!(!rendered.contains("hunter2"), "{rendered}");
        assert!(!rendered.contains("cache.internal"), "{rendered}");
        assert!(rendered.contains("250ms"), "{rendered}");
    }

    /// A server that accepts the connection and then says nothing.
    ///
    /// Which is the case a connect timeout is for, and the reason this is not
    /// tested against a closed port: a closed port refuses immediately, so it
    /// cannot tell a timeout that fired from a timeout that was never set.
    async fn a_silent_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let held = tokio::spawn(async move {
            // Accepted and held open. The client's handshake waits for a reply
            // that never comes.
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                sockets.push(socket);
            }
        });

        (format!("redis://127.0.0.1:{port}/"), held)
    }

    #[tokio::test]
    async fn a_connect_timeout_reaches_the_socket_it_configures() {
        let (url, held) = a_silent_server().await;

        // Reconnection is off for this one so the assertion is about the
        // timeout and nothing else: with the default policy the connector
        // retries, and what this measures becomes the retry schedule rather
        // than the socket timeout it is named for.
        let connector = RedisConnector::open_with(
            &url,
            RedisSettings::new().connect_timeout(Duration::from_millis(100)).without_reconnect(),
        )
        .unwrap();

        let err = tokio::time::timeout(Duration::from_secs(5), connector.connect())
            .await
            .expect("the declared timeout should have fired long before this one")
            .expect_err("a server that never answers cannot be connected to");
        assert_eq!(err.status(), 503, "{}", err.message());

        held.abort();
    }

    // --- losing the socket --------------------------------------------------

    /// A server that speaks just enough RESP to answer, and hangs up once.
    ///
    /// Which is what a proxy reaping a connection that had been idle looks like
    /// from this side: the socket closes with nothing said about it. Returns the
    /// URL and a count of how many times it has been connected to, so a test can
    /// tell "recovered" from "never noticed".
    async fn a_server_that_hangs_up_once(
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>, tokio::task::JoinHandle<()>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let connections = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&connections);

        let serving = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let first = counter.fetch_add(1, Ordering::SeqCst) == 0;
                tokio::spawn(serve_until_bored(socket, first));
            }
        });

        (format!("redis://127.0.0.1:{port}/"), connections, serving)
    }

    /// Answer `+PONG` to every command; on the first connection, hang up after
    /// the handshake and one command.
    async fn serve_until_bored(socket: tokio::net::TcpStream, hang_up: bool) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (reading, mut writing) = socket.into_split();
        let mut reader = BufReader::new(reading);
        let mut line = String::new();
        let mut answered = 0;

        loop {
            line.clear();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }

            // `*n` opens a command of `n` arguments, each a `$len` line and a
            // payload line. Anything else is not a command and is skipped.
            let Some(arguments) =
                line.trim().strip_prefix('*').and_then(|count| count.parse::<usize>().ok())
            else {
                continue;
            };

            for _ in 0..arguments * 2 {
                line.clear();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
            }

            if writing.write_all(b"+PONG\r\n").await.is_err() {
                return;
            }

            // Two handshake commands, then the caller's first. Enough to prove
            // the connection worked before it did not.
            answered += 1;
            if hang_up && answered >= 3 {
                return;
            }
        }
    }

    /// Ping until it answers, or give up. The reconnection happens in the
    /// background, so the recovery is not the very next command.
    async fn ping_until_it_answers(client: &RedisClient) -> bool {
        for _ in 0..40 {
            if client.ping().await.is_ok() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn a_dropped_socket_is_permanent_without_reconnection() {
        // The finding this whole type exists for, asserted rather than
        // asserted-about: there is no pool to recycle from, and a multiplexed
        // connection does not re-open itself, so one dropped socket ends the
        // process's Redis — silently, and usually because something idle was
        // reaped rather than because Redis went anywhere.
        use std::sync::atomic::Ordering;

        let (url, connections, serving) = a_server_that_hangs_up_once().await;
        // Opting out explicitly, because the default is now to reconnect. This
        // asserts what the opt-out costs, which is the reason it is a choice
        // rather than the reason it was the default.
        let client = RedisClient::connect(
            &RedisConnector::open_with(&url, RedisSettings::new().without_reconnect()).unwrap(),
        )
        .await
        .unwrap();

        assert!(client.ping().await.is_ok(), "the connection works before the socket goes");
        assert!(!client.reconnects());

        assert!(
            !ping_until_it_answers(&client).await,
            "a connection with no reconnection should stay down"
        );
        assert_eq!(connections.load(Ordering::SeqCst), 1, "and should never reconnect");

        serving.abort();
    }

    /// An application that declares nothing still survives a dropped socket.
    ///
    /// This is the regression that broke feeds in production: the *default*
    /// connection did not reconnect, so the applications least likely to have
    /// thought about it were exactly the ones that lost realtime until someone
    /// restarted them. Reconnection is not a tuning choice a caller should have
    /// to know to make.
    #[tokio::test]
    async fn the_default_connection_reconnects() {
        use std::sync::atomic::Ordering;

        let (url, connections, serving) = a_server_that_hangs_up_once().await;
        let client = RedisClient::connect(&RedisConnector::open(&url).unwrap()).await.unwrap();

        assert!(client.ping().await.is_ok(), "the connection works before the socket goes");
        assert!(client.reconnects(), "the default declined to reconnect");

        assert!(
            ping_until_it_answers(&client).await,
            "a default connection stayed down after one dropped socket",
        );
        assert!(connections.load(Ordering::SeqCst) > 1, "it never re-opened the socket");

        serving.abort();
    }

    #[tokio::test]
    async fn declaring_reconnection_is_what_gets_it_back() {
        use std::sync::atomic::Ordering;

        let (url, connections, serving) = a_server_that_hangs_up_once().await;
        let client = RedisClient::connect(
            &RedisConnector::open_with(
                &url,
                RedisSettings::new()
                    .reconnect(Reconnect::new().max_backoff(Duration::from_millis(50))),
            )
            .unwrap(),
        )
        .await
        .unwrap();

        assert!(client.ping().await.is_ok(), "the connection works before the socket goes");
        assert!(client.reconnects());

        assert!(ping_until_it_answers(&client).await, "reconnection should get the client back");
        assert!(
            connections.load(Ordering::SeqCst) > 1,
            "which means a second connection, not a first that never noticed"
        );

        serving.abort();
    }

    #[tokio::test]
    async fn without_one_the_same_connect_waits_as_it_always_did() {
        // The other half, and the one that matters for "absent settings are
        // today's behaviour": the connect that used to hang still hangs.
        let (url, held) = a_silent_server().await;

        let connector = RedisConnector::open(&url).unwrap();

        let outcome = tokio::time::timeout(Duration::from_millis(300), connector.connect()).await;
        assert!(outcome.is_err(), "an unset connect timeout should still wait indefinitely");

        held.abort();
    }

    // --- cluster errors -----------------------------------------------------

    fn server_error(kind: redis::ErrorKind, detail: &str) -> Error {
        redis_error(redis::RedisError::from((kind, "cluster", detail.to_string())))
    }

    #[test]
    fn a_redirect_to_an_addressless_node_says_the_shard_lost_its_master() {
        // The production case this arm exists for. A master died, no replica
        // was promoted, and the cluster kept assigning it the slots while
        // forgetting its address — so it answered `MOVED 11221 :0`, which is
        // a redirect nothing can follow.
        let err = server_error(redis::ErrorKind::Server(redis::ServerErrorKind::Moved), "11221 :0");

        let message = err.message();
        assert!(message.contains("slot 11221"), "{message}");
        assert!(message.contains("no reachable node"), "{message}");
        assert!(message.contains("no replica took over"), "{message}");
    }

    #[test]
    fn an_addressless_redirect_is_not_reported_as_an_ordinary_move() {
        // The two are a world apart operationally — one resolves itself in
        // milliseconds, the other never does — so they must not read alike.
        let stranded =
            server_error(redis::ErrorKind::Server(redis::ServerErrorKind::Moved), "11221 :0");
        let ordinary = server_error(
            redis::ErrorKind::Server(redis::ServerErrorKind::Moved),
            "11221 10.42.1.126:6379",
        );

        assert!(
            ordinary.message().contains("has moved to 10.42.1.126:6379"),
            "{}",
            ordinary.message()
        );
        assert!(!ordinary.message().contains("no reachable node"), "{}", ordinary.message());
        assert!(!stranded.message().contains("has moved to"), "{}", stranded.message());
    }

    #[test]
    fn a_bare_slot_and_port_zero_never_reaches_the_log_on_its_own() {
        // What this whole arm replaces: `Redis: 11221 :0` was the entire
        // message, and it named neither Redis Cluster nor a downed shard.
        let err = server_error(redis::ErrorKind::Server(redis::ServerErrorKind::Moved), "11221 :0");

        assert_ne!(err.message(), "Redis: 11221 :0");
        assert!(err.message().len() > "Redis: 11221 :0".len(), "{}", err.message());
    }

    #[test]
    fn the_other_cluster_kinds_are_said_rather_than_echoed() {
        for (kind, expected) in [
            (redis::ErrorKind::Server(redis::ServerErrorKind::ClusterDown), "the cluster is down"),
            (redis::ErrorKind::Server(redis::ServerErrorKind::MasterDown), "master is down"),
            (redis::ErrorKind::Server(redis::ServerErrorKind::TryAgain), "mid-migration"),
            (redis::ErrorKind::Server(redis::ServerErrorKind::CrossSlot), "shared hash tag"),
        ] {
            let message = server_error(kind, "raw server text").message().to_string();
            assert!(message.contains(expected), "{kind:?}: {message}");
            assert!(!message.contains("raw server text"), "{kind:?}: {message}");
        }
    }

    #[test]
    fn a_cluster_failure_is_a_503_like_every_other_dependency_failure() {
        // It is the shard being unavailable, not the request being wrong.
        assert_eq!(
            server_error(redis::ErrorKind::Server(redis::ServerErrorKind::Moved), "11221 :0")
                .status(),
            503
        );
        assert_eq!(
            server_error(redis::ErrorKind::Server(redis::ServerErrorKind::ClusterDown), "")
                .status(),
            503
        );
    }

    #[test]
    fn an_unreadable_redirect_still_says_it_was_a_redirect() {
        // `detail()` is the server's, and a server that sends something else
        // must not produce a message that claims a slot number it never saw.
        let err =
            server_error(redis::ErrorKind::Server(redis::ServerErrorKind::Moved), "not-a-slot");

        assert!(err.message().contains("could not be read"), "{}", err.message());
    }
}

/// Redis key/value operations.
///
/// Service-shaped, not cache-shaped: `set_px`, `set_nx`, `incr_by`, `flushdb`.
/// It has never heard of a cache, a session or a queue — every command here
/// touches exactly **one key**, which is also what makes it safe against a
/// sharded cluster, where a multi-key command needs its keys in the same slot.
#[derive(Clone)]
pub struct RedisClient {
    source: Source,
}

/// Where a [`RedisClient`]'s connection comes from.
#[derive(Clone)]
enum Source {
    /// One handed in by the caller, used as it is for the client's life.
    Fixed(RedisConnection),
    /// Opened through a connector, and replaced after a failure that was the
    /// connection's — see [`SharedRedis`]. Nothing here keeps a connection of
    /// its own: one that has been replaced has to close, and a cluster
    /// connection somebody still holds goes on dialling the nodes it lost.
    Healing(SharedRedis),
}

impl RedisClient {
    /// Open a client through `connector`.
    ///
    /// Connects once, now, so an unreachable server is an error here rather
    /// than on first use. The connection multiplexes, so clone this rather
    /// than connecting per operation — a caller that connects per call
    /// exhausts the server's connection limit under any real load.
    ///
    /// **It heals.** The connection is a [`SharedRedis`]: a call that fails
    /// because of the connection — a dropped or refused socket, a timeout, a
    /// call that outran the connector's
    /// [command deadline](RedisSettings::command_deadline), and on a cluster a
    /// `CLUSTERDOWN` or `MASTERDOWN` — drops it, and the next call opens a
    /// fresh one, which on a cluster reads the slot map afresh from the seeds.
    /// A client that kept its first connection for life was how a hung
    /// Valkey node left every identity replica waiting on a slot refresh that
    /// never finished, until they were restarted by hand (2026-11-30).
    ///
    /// Except under [`without_reconnect`](RedisSettings::without_reconnect):
    /// that opts out of re-opening, and gets the one connection, kept.
    pub async fn connect(connector: &RedisConnector) -> Result<Self> {
        if connector.settings().reconnection().is_none() {
            return Ok(Self::new(connector.connect().await?));
        }
        let shared = SharedRedis::new(connector.clone());
        shared.connection().await?;
        Ok(Self { source: Source::Healing(shared) })
    }

    /// Use a connection you already have — the point of sharing one connector
    /// between the cache and the queue.
    ///
    /// Used as it is: nothing here can re-open a connection it was not given
    /// the connector for. Prefer [`connect`](Self::connect) for anything
    /// long-lived.
    #[must_use]
    pub fn new(connection: RedisConnection) -> Self {
        Self { source: Source::Fixed(connection) }
    }

    /// Whether this client is talking to a cluster.
    #[must_use]
    pub fn is_cluster(&self) -> bool {
        match &self.source {
            Source::Fixed(connection) => connection.is_cluster(),
            Source::Healing(shared) => shared.is_cluster(),
        }
    }

    /// Whether this client's connection re-opens itself after losing its
    /// socket.
    ///
    /// Worth asserting at boot on anything long-lived. `false` means a dropped
    /// socket — a proxy reaping an idle connection is the usual way — takes the
    /// cache, the queue and the broadcaster with it until the process is
    /// restarted. Always `true` for a client from [`connect`](Self::connect),
    /// which replaces a connection that failed.
    #[must_use]
    pub fn reconnects(&self) -> bool {
        match &self.source {
            Source::Fixed(connection) => connection.reconnects(),
            Source::Healing(_) => true,
        }
    }

    /// A label for diagnostics.
    #[must_use]
    pub fn describe(&self) -> &'static str {
        if self.is_cluster() {
            "redis-cluster"
        } else {
            "redis"
        }
    }

    /// Send `command` and decode the reply, through whichever connection is
    /// current.
    pub(crate) async fn send<T: FromRedisValue>(&self, command: &Cmd) -> Result<T> {
        match &self.source {
            Source::Fixed(connection) => connection.clone().query(command).await,
            Source::Healing(shared) => shared.query(command).await,
        }
    }

    /// Send `command`, ignoring its reply.
    pub(crate) async fn send_unit(&self, command: &Cmd) -> Result<()> {
        self.send::<redis::Value>(command).await.map(|_| ())
    }

    /// The connection, for a command this does not wrap.
    ///
    /// A snapshot: the one open now, or, while none is, one that opens on its
    /// first command and that this client then uses too. A command sent on it is
    /// not bounded by the command deadline and does not replace it when it
    /// fails, so prefer this client's own methods where one exists, and do not
    /// keep it: a connection that is held is not closed when it is replaced.
    #[must_use]
    pub fn connection(&self) -> RedisConnection {
        match &self.source {
            Source::Fixed(connection) => connection.clone(),
            Source::Healing(shared) => shared.current_or_pending(),
        }
    }

    /// `GET`.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.send(redis::cmd("GET").arg(key)).await
    }

    /// `SET`, with an optional expiry.
    ///
    /// Milliseconds rather than seconds: `EX 0` from a sub-second duration means
    /// *no expiry* to Redis, which is the opposite of what was asked for.
    pub async fn set(&self, key: &str, value: &[u8], ttl: Option<Duration>) -> Result<()> {
        let mut command = redis::cmd("SET");
        command.arg(key).arg(value);

        if let Some(ttl) = ttl {
            command.arg("PX").arg((ttl.as_millis() as u64).max(1));
        }

        self.send_unit(&command).await
    }

    /// `SET … NX` — store only if the key is absent. `true` if it was stored.
    ///
    /// **Atomic**, which a check-then-write is not. This is the one to build a
    /// lock on.
    pub async fn set_nx(&self, key: &str, value: &[u8], ttl: Option<Duration>) -> Result<bool> {
        let mut command = redis::cmd("SET");
        command.arg(key).arg(value).arg("NX");

        if let Some(ttl) = ttl {
            command.arg("PX").arg((ttl.as_millis() as u64).max(1));
        }

        // `SET NX` replies with `OK` on success and nil on a collision, so an
        // absent reply means somebody else got there first.
        let reply: Option<String> = self.send(&command).await?;
        Ok(reply.is_some())
    }

    /// Delete `key`, but only if it currently holds `expected`.
    ///
    /// The compare and the delete have to happen with nothing in between, so
    /// this is a script rather than a `GET` and a `DEL`: Redis runs a script to
    /// completion without interleaving another client's commands.
    ///
    /// What it prevents is the release half of the classic lock bug. A holder
    /// that stalled past its TTL no longer owns the key — somebody else does —
    /// and an unconditional `DEL` would hand that third party's lock away.
    pub async fn del_if(&self, key: &str, expected: &[u8]) -> Result<bool> {
        const SCRIPT: &str = r"
            if redis.call('GET', KEYS[1]) == ARGV[1] then
                return redis.call('DEL', KEYS[1])
            else
                return 0
            end
        ";

        let mut command = redis::cmd("EVAL");
        command.arg(SCRIPT).arg(1).arg(key).arg(expected);

        let removed: i64 = self.send(&command).await?;
        Ok(removed == 1)
    }

    /// Extend `key`'s expiry, but only if it currently holds `expected`.
    ///
    /// For a lock holder that is still working and wants to keep it. Same
    /// reasoning as [`del_if`](Self::del_if): renewing a lock you no longer own
    /// is worse than losing it, because it takes it from whoever does.
    pub async fn pexpire_if(&self, key: &str, expected: &[u8], ttl: Duration) -> Result<bool> {
        const SCRIPT: &str = r"
            if redis.call('GET', KEYS[1]) == ARGV[1] then
                return redis.call('PEXPIRE', KEYS[1], ARGV[2])
            else
                return 0
            end
        ";

        let mut command = redis::cmd("EVAL");
        command.arg(SCRIPT).arg(1).arg(key).arg(expected).arg((ttl.as_millis() as u64).max(1));

        let extended: i64 = self.send(&command).await?;
        Ok(extended == 1)
    }

    /// `PEXPIRE` — move `key`'s expiry to `ttl` from now. `true` if the key
    /// exists; an absent key is left absent.
    pub async fn pexpire(&self, key: &str, ttl: Duration) -> Result<bool> {
        let extended: i64 =
            self.send(redis::cmd("PEXPIRE").arg(key).arg((ttl.as_millis() as u64).max(1))).await?;
        Ok(extended == 1)
    }

    /// `DEL`. `true` if the key was there.
    pub async fn del(&self, key: &str) -> Result<bool> {
        let removed: i64 = self.send(redis::cmd("DEL").arg(key)).await?;
        Ok(removed > 0)
    }

    /// `PUBLISH` — fan a message out to whoever is subscribed **right now**.
    ///
    /// Returns how many subscribers received it. Zero is not an error: pub/sub
    /// has no queue and no retry, so a message published while the relay is
    /// restarting is simply gone. Anything that must survive that belongs in a
    /// queue, not here.
    pub async fn publish(&self, channel: &str, payload: &[u8]) -> Result<u64> {
        self.send(redis::cmd("PUBLISH").arg(channel).arg(payload)).await
    }

    /// `EXISTS`.
    pub async fn exists(&self, key: &str) -> Result<bool> {
        let count: i64 = self.send(redis::cmd("EXISTS").arg(key)).await?;
        Ok(count > 0)
    }

    /// `INCRBY`, which creates the key at zero and is atomic server-side.
    pub async fn incr_by(&self, key: &str, delta: i64) -> Result<i64> {
        self.send(redis::cmd("INCRBY").arg(key).arg(delta)).await
    }

    /// `FLUSHDB` — empties the **whole database**.
    ///
    /// Including other applications' keys and anybody's sessions, if they share
    /// it. A caller that means "mine" wants a key prefix, not this.
    pub async fn flushdb(&self) -> Result<()> {
        self.send_unit(&redis::cmd("FLUSHDB")).await
    }

    /// `PING`.
    pub async fn ping(&self) -> Result<bool> {
        let reply: String = self.send(&redis::cmd("PING")).await?;
        Ok(reply.eq_ignore_ascii_case("pong"))
    }

    /// `CLUSTER INFO`, as the server prints it.
    ///
    /// Raw text rather than a parsed struct: the fields a caller wants differ
    /// (a health check reads `cluster_state` and `cluster_slots_assigned`, an
    /// operator tool reads the epochs), and parsing all of them here would be
    /// inventing a shape nobody asked for.
    ///
    /// Routed to whichever node answers, which is the right scope: every node
    /// in a cluster reports the same view of state and slot coverage.
    pub async fn cluster_info(&self) -> Result<String> {
        self.send(&redis::cmd("CLUSTER").arg("INFO").clone()).await
    }
}

impl std::fmt::Debug for RedisClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisClient").field("backend", &self.describe()).finish()
    }
}

/// The real servers the live tests run against, each with its name: the one at
/// `REDIS_URL` (`redis://127.0.0.1/` when unset), and a cluster seeded from
/// the comma-separated `REDIS_CLUSTER_URL` when that is set.
///
/// A server that does not answer is left out and the skip is printed, so a
/// contributor without Redis still gets a green suite. `REDIS_REQUIRED` and
/// `REDIS_CLUSTER_REQUIRED` make its absence a failure; CI sets both. The
/// tests share the server with whatever else is on it: use keys of their own,
/// and never flush.
#[cfg(test)]
pub(crate) async fn live_servers(test: &str) -> Vec<(&'static str, RedisConnector)> {
    use std::io::Write as _;

    let url = std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1/".to_string());
    let seeds = std::env::var("REDIS_CLUSTER_URL").unwrap_or_default();
    let mut servers = Vec::new();
    for (name, required, connector) in [
        ("standalone", "REDIS_REQUIRED", RedisConnector::open(&url)),
        (
            "cluster",
            "REDIS_CLUSTER_REQUIRED",
            RedisConnector::open_cluster(seeds.split(',').filter(|s| !s.is_empty())),
        ),
    ] {
        let answered = match connector {
            Ok(connector) => connector.connect().await.map(|_| connector),
            Err(e) => Err(e),
        };
        match answered {
            Ok(connector) => servers.push((name, connector)),
            Err(e) if std::env::var(required).is_ok_and(|v| !v.is_empty()) => {
                panic!("{required} is set and no {name} Redis answered: {}", e.message())
            }
            // Past the test harness's capture, which hides a passing test's
            // `eprintln!` and with it the only sign that nothing ran.
            Err(_) => {
                let _ = writeln!(std::io::stderr(), "SKIPPED `{test}` on {name}: no Redis there");
            }
        }
    }
    servers
}

#[cfg(test)]
mod client_tests {
    use super::*;

    /// A client on each server [`live_servers`] finds.
    async fn live(test: &str) -> Vec<(&'static str, RedisClient)> {
        let mut clients = Vec::new();
        for (name, connector) in live_servers(test).await {
            clients.push((name, RedisClient::connect(&connector).await.unwrap()));
        }
        clients
    }

    #[tokio::test]
    async fn a_value_round_trips() {
        for (server, client) in live("a_value_round_trips").await {
            let key = "rainier-drivers-test:round-trip";
            client.del(key).await.unwrap();

            client.set(key, b"v", None).await.unwrap();
            assert_eq!(client.get(key).await.unwrap(), Some(b"v".to_vec()), "{server}");
            assert!(client.exists(key).await.unwrap());
            assert!(client.del(key).await.unwrap());
            assert!(!client.del(key).await.unwrap());
        }
    }

    #[tokio::test]
    async fn a_sub_second_ttl_expires_rather_than_never() {
        // Seconds-based EX would round 1ms to 0, which Redis reads as no expiry.
        for (server, client) in live("a_sub_second_ttl_expires_rather_than_never").await {
            let key = "rainier-drivers-test:brief";
            client.set(key, b"v", Some(Duration::from_millis(1))).await.unwrap();

            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!client.exists(key).await.unwrap(), "{server}");
        }
    }

    #[tokio::test]
    async fn set_nx_lets_exactly_one_caller_win() {
        for (server, client) in live("set_nx_lets_exactly_one_caller_win").await {
            let key = "rainier-drivers-test:lock";
            let ttl = Some(Duration::from_secs(5));
            client.del(key).await.unwrap();

            assert!(client.set_nx(key, b"mine", ttl).await.unwrap(), "{server}");
            assert!(!client.set_nx(key, b"theirs", ttl).await.unwrap(), "{server}");
            assert_eq!(client.get(key).await.unwrap(), Some(b"mine".to_vec()));
            client.del(key).await.unwrap();
        }
    }

    #[tokio::test]
    async fn incr_by_starts_at_zero_and_accumulates() {
        for (server, client) in live("incr_by_starts_at_zero_and_accumulates").await {
            let key = "rainier-drivers-test:hits";
            client.del(key).await.unwrap();

            assert_eq!(client.incr_by(key, 1).await.unwrap(), 1, "{server}");
            assert_eq!(client.incr_by(key, 4).await.unwrap(), 5, "{server}");
            assert_eq!(client.incr_by(key, -2).await.unwrap(), 3, "{server}");
            client.del(key).await.unwrap();
        }
    }
}

/// A live `PSUBSCRIBE`, as a stream of published messages.
///
/// Holds its own connection for as long as it exists. Dropping it unsubscribes
/// and closes that connection, which is the only way to stop: there is no
/// cancel token, because the useful lifetime of a subscriber is the lifetime of
/// whatever is reading from it.
pub struct RedisSubscription {
    sink: redis::aio::PubSubSink,
    stream: redis::aio::PubSubStream,
    quiet: Duration,
    answer: Duration,
    ended: bool,
}

impl RedisSubscription {
    /// The next message, or `None` when the connection has ended.
    ///
    /// `None` is not "nothing has been published" — this waits for that. It
    /// means the socket is gone or the server behind it no longer answers, and
    /// a long-lived reader should treat it as the signal to resubscribe rather
    /// than as the end of the work.
    pub async fn next_message(&mut self) -> Option<PublishedMessage> {
        use futures_util::StreamExt;

        if self.ended {
            return None;
        }
        let message = loop {
            if let Ok(next) = tokio::time::timeout(self.quiet, self.stream.next()).await {
                break next;
            }
            // Quiet is what an idle channel sounds like, and a dead server.
            let answered =
                tokio::time::timeout(self.answer, self.sink.ping::<redis::Value>()).await;
            if !matches!(answered, Ok(Ok(_))) {
                tracing::warn!("a Redis subscription ended: the server no longer answers");
                break None;
            }
        };
        self.ended = message.is_none();
        let message = message?;
        Some(PublishedMessage {
            channel: message.get_channel_name().to_string(),
            payload: message.get_payload_bytes().to_vec(),
        })
    }
}

impl std::fmt::Debug for RedisSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The stream has no useful rendering and the URL behind it carries a
        // password, so neither appears.
        f.debug_struct("RedisSubscription").finish_non_exhaustive()
    }
}

/// One message off a [`RedisSubscription`].
#[derive(Clone, Debug)]
pub struct PublishedMessage {
    /// The channel it was published to — the concrete one, not the pattern.
    pub channel: String,
    /// The body, exactly as published.
    pub payload: Vec<u8>,
}

impl PublishedMessage {
    /// The body as UTF-8, when it is.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        std::str::from_utf8(&self.payload).ok()
    }
}

#[cfg(test)]
mod subscription_tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// A server that accepts a subscription and answers `PING`, until it is
    /// told to say nothing more. Its sockets stay open either way, as they do
    /// for a client whose server lost its network.
    async fn server() -> (String, Arc<AtomicBool>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}/", listener.local_addr().unwrap());
        let silent = Arc::new(AtomicBool::new(false));
        let says_nothing = Arc::clone(&silent);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let says_nothing = Arc::clone(&says_nothing);
                tokio::spawn(async move {
                    let mut buffer = [0; 1024];
                    while let Ok(read @ 1..) = socket.read(&mut buffer).await {
                        if says_nothing.load(Ordering::SeqCst) {
                            continue;
                        }
                        let sent = String::from_utf8_lossy(&buffer[..read]).to_uppercase();
                        let reply = if sent.contains("PSUBSCRIBE") {
                            "*3\r\n$10\r\npsubscribe\r\n$1\r\n*\r\n:1\r\n".to_string()
                        } else if sent.contains("PING") {
                            "*2\r\n$4\r\npong\r\n$0\r\n\r\n".to_string()
                        } else {
                            // The handshake: one `OK` for each command in it.
                            "+OK\r\n".repeat(sent.matches('*').count())
                        };
                        let _ = socket.write_all(reply.as_bytes()).await;
                    }
                });
            }
        });
        (url, silent)
    }

    #[tokio::test]
    async fn a_subscription_ends_when_its_server_falls_silent() {
        let (url, silent) = server().await;
        let mut subscription = RedisConnector::open(&url).unwrap().subscribe("*").await.unwrap();
        subscription.quiet = Duration::from_millis(100);
        subscription.answer = Duration::from_millis(200);

        // Nothing published is not a reason to end, however long it lasts.
        tokio::time::timeout(Duration::from_millis(700), subscription.next_message())
            .await
            .expect_err("a quiet server that answers keeps its subscribers");

        silent.store(true, Ordering::SeqCst);
        let ended = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
            .await
            .expect("a silent server must not be waited on for ever");
        assert!(ended.is_none());
        assert!(subscription.next_message().await.is_none(), "it stays ended");
    }

    #[tokio::test]
    async fn subscribing_to_a_silent_server_fails() {
        let (url, silent) = server().await;
        silent.store(true, Ordering::SeqCst);
        let settings = RedisSettings::new().connect_timeout(Duration::from_millis(200));
        let connector = RedisConnector::open_with(&url, settings).unwrap();
        let refused = tokio::time::timeout(Duration::from_secs(5), connector.subscribe("*"))
            .await
            .expect("one attempt must end, so that the next can be made")
            .unwrap_err();
        assert_eq!(refused.status(), 503, "{}", refused.message());
    }

    /// A real server, quiet for several pings, then heard.
    #[tokio::test]
    async fn a_quiet_subscription_still_hears_what_is_published() {
        let test = "a_quiet_subscription_still_hears_what_is_published";
        for (server, connector) in live_servers(test).await {
            let channel = "rainier-drivers-test:quiet";
            let mut subscription = connector.subscribe(channel).await.unwrap();
            subscription.quiet = Duration::from_millis(50);
            let publisher = RedisClient::connect(&connector).await.unwrap();
            let publishing = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                publisher.publish(channel, b"hello").await.unwrap();
            });
            let heard = tokio::time::timeout(Duration::from_secs(5), subscription.next_message())
                .await
                .expect("the message arrives")
                .expect("the subscription is open");
            assert_eq!(heard.text(), Some("hello"), "{server}");
            publishing.await.unwrap();
        }
    }
}
