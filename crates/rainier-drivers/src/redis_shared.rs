//! A shared, self-healing Redis connection.
//!
//! [`RedisConnection`] is a multiplexed handle: clone it freely and every clone
//! shares one socket (or, on a cluster, one set of node connections). What it
//! does when that socket is gone for good depends on how it was opened, and a
//! cluster whose topology moved or a client that has spent its reconnect
//! attempts can leave a long-lived handle failing every command until the
//! process restarts.
//!
//! [`SharedRedis`] is the handle to keep in a `static` or the container
//! instead. It opens lazily, on first use; it drops its connection when a
//! command fails *because of the connection* — I/O, a refused or dropped
//! socket, a timeout, a cluster node it cannot reach — so the next use opens a
//! fresh one; and when opening fails it backs off rather than dialling on every
//! call. A command the server *refused* (a wrong type, a script error, a
//! cross-slot call) keeps the connection: it is healthy, the command was not.
//!
//! It is not a pool and adds no buffering: a call made while the server is
//! down fails, quickly, with [`ErrorKind::ServiceUnavailable`]. What the caller
//! does about that — retry, drop the work, degrade — is the caller's decision.
//!
//! [`ErrorKind::ServiceUnavailable`]: rainier_support::ErrorKind::ServiceUnavailable

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rainier_support::{Error, ErrorKind, Result};
use redis::{Cmd, FromRedisValue};

use crate::redis::redis_error;
use crate::{RedisConnection, RedisConnector, RedisScript};

/// How long a failed open is trusted before the next use tries again.
pub const DEFAULT_BACKOFF: Duration = Duration::from_secs(5);

/// How young a connection has to be for a failure on it *not* to drop it.
///
/// While a cluster is genuinely down every command fails, and each failure
/// would otherwise open a fresh connection — seeds, handshake, `CLUSTER
/// SLOTS` — at the rate requests arrive. A connection opened less than this
/// ago already holds the newest topology there is to read, so replacing it
/// again buys nothing.
const MIN_CONNECTION_AGE: Duration = Duration::from_secs(1);

/// A lazily opened Redis connection that replaces itself after a connection
/// failure. Cheap to clone; clones share the connection. See the module docs.
#[derive(Clone)]
pub struct SharedRedis {
    inner: Arc<Inner>,
}

struct Inner {
    connector: RedisConnector,
    backoff: Duration,
    deadline: Option<Duration>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    connection: Option<RedisConnection>,
    opened_at: Option<Instant>,
    failed_at: Option<Instant>,
}

impl SharedRedis {
    /// A shared connection to what `connector` names, opened on first use.
    #[must_use]
    pub fn new(connector: RedisConnector) -> Self {
        Self::with_backoff(connector, DEFAULT_BACKOFF)
    }

    /// As [`new`](Self::new), waiting `backoff` after a failed open before
    /// trying again.
    #[must_use]
    pub fn with_backoff(connector: RedisConnector, backoff: Duration) -> Self {
        let deadline = connector.settings().command_deadline_period();
        Self {
            inner: Arc::new(Inner {
                connector,
                backoff,
                deadline,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Whether this names a cluster.
    #[must_use]
    pub fn is_cluster(&self) -> bool {
        self.inner.connector.is_cluster()
    }

    /// The connector this opens connections through.
    #[must_use]
    pub fn connector(&self) -> &RedisConnector {
        &self.inner.connector
    }

    /// Whether a connection is open now. `false` before first use and after a
    /// failure dropped it.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.state().connection.is_some()
    }

    /// The connection open now, without opening one.
    #[must_use]
    pub fn current(&self) -> Option<RedisConnection> {
        self.state().connection.clone()
    }

    /// The connection open now, or one that opens on its first command, which is
    /// then the shared one.
    pub(crate) fn current_or_pending(&self) -> RedisConnection {
        let mut state = self.state();
        if let Some(connection) = &state.connection {
            return connection.clone();
        }
        let pending = self.inner.connector.connect_later();
        state.connection = Some(pending.clone());
        state.opened_at = Some(Instant::now());
        pending
    }

    /// The connection, opening one if there is none.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::ServiceUnavailable`] when opening fails or outruns the
    /// connector's [command deadline](crate::RedisSettings::command_deadline),
    /// and without trying when the last attempt failed less than the back-off
    /// ago.
    pub async fn connection(&self) -> Result<RedisConnection> {
        {
            let state = self.state();
            if let Some(connection) = &state.connection {
                return Ok(connection.clone());
            }
            if let Some(at) = state.failed_at {
                let waited = at.elapsed();
                if waited < self.inner.backoff {
                    return Err(Error::new(
                        ErrorKind::ServiceUnavailable,
                        format!(
                            "Redis: the last connection attempt failed; retrying in {}s",
                            self.inner.backoff.checked_sub(waited).unwrap().as_secs().max(1)
                        ),
                    ));
                }
            }
        }

        // Opened outside the lock: a slow connect must not block every other
        // caller's check. Two callers can race to open; the second's
        // connection replaces the first's, and both work.
        let opened = match self.inner.deadline {
            Some(deadline) => tokio::time::timeout(deadline, self.inner.connector.connect())
                .await
                .unwrap_or_else(|_| Err(out_of_time("opening a connection", deadline))),
            None => self.inner.connector.connect().await,
        };
        let mut state = self.state();
        match opened {
            Ok(connection) => {
                state.connection = Some(connection.clone());
                state.opened_at = Some(Instant::now());
                state.failed_at = None;
                Ok(connection)
            }
            Err(error) => {
                state.failed_at = Some(Instant::now());
                Err(error)
            }
        }
    }

    /// Run a command and decode its reply. A connection failure drops the
    /// connection for the next call to replace.
    pub async fn query<T: FromRedisValue>(&self, command: &Cmd) -> Result<T> {
        self.bounded(async {
            let mut connection = self.connection().await?;
            let outcome = connection.query_raw(command).await;
            self.settle(outcome)
        })
        .await
    }

    /// Run a pipeline and decode its replies. A connection failure drops the
    /// connection for the next call to replace.
    ///
    /// The commands have to share a hash slot when this talks to a cluster:
    /// the whole pipeline goes to the node that owns the first key, and a
    /// second slot is an error rather than a split.
    pub async fn query_pipeline<T: FromRedisValue>(&self, pipeline: &redis::Pipeline) -> Result<T> {
        self.bounded(async {
            let mut connection = self.connection().await?;
            let outcome = connection.query_pipeline_raw(pipeline).await;
            self.settle(outcome)
        })
        .await
    }

    /// Run a command, ignoring its reply.
    pub async fn run(&self, command: &Cmd) -> Result<()> {
        self.query::<redis::Value>(command).await.map(|_| ())
    }

    /// Run `script` — see [`RedisConnection::eval`].
    ///
    /// # Errors
    ///
    /// When `keys` span more than one hash slot (before anything is sent, and
    /// without touching the connection), and otherwise as [`query`](Self::query).
    pub async fn eval<T, K, A>(&self, script: &RedisScript, keys: &[K], args: &[A]) -> Result<T>
    where
        T: FromRedisValue,
        K: AsRef<str>,
        A: redis::ToRedisArgs,
    {
        crate::check_one_slot(keys)?;
        self.bounded(async {
            let mut connection = self.connection().await?;
            let outcome = connection.eval_raw(script, keys, args).await?;
            self.settle(outcome)
        })
        .await
    }

    /// Drop the connection, so the next call opens a new one. Not a back-off.
    pub fn forget(&self) {
        let mut state = self.state();
        state.connection = None;
        state.opened_at = None;
    }

    /// Drop the connection after a failure on it, unless it is too new for a
    /// replacement to know anything it does not — see [`MIN_CONNECTION_AGE`].
    fn forget_failed(&self) {
        let mut state = self.state();
        if state.opened_at.is_some_and(|at| at.elapsed() < MIN_CONNECTION_AGE) {
            return;
        }
        state.connection = None;
        state.opened_at = None;
    }

    /// Run `call` under the command deadline, if there is one. Running out of
    /// time drops the connection: whatever it is waiting on, the next call
    /// should not queue behind it.
    async fn bounded<T>(&self, call: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        let Some(deadline) = self.inner.deadline else {
            return call.await;
        };
        if let Ok(outcome) = tokio::time::timeout(deadline, call).await {
            outcome
        } else {
            self.forget_failed();
            Err(out_of_time("the command", deadline))
        }
    }

    fn settle<T>(&self, outcome: redis::RedisResult<T>) -> Result<T> {
        outcome.map_err(|error| {
            if is_connection_failure(&error, self.is_cluster()) {
                self.forget_failed();
            }
            redis_error(error)
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic while holding this lock leaves a connection or a timestamp,
        // either of which is still a sound state to carry on from.
        self.inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The error for a call that ran out of its command deadline.
fn out_of_time(what: &str, deadline: Duration) -> Error {
    Error::new(
        ErrorKind::ServiceUnavailable,
        format!("Redis: {what} did not finish within {}ms", deadline.as_millis()),
    )
}

/// Whether `error` says the connection is the problem, rather than the
/// command.
///
/// On a cluster that includes the topology errors. The cluster client answers
/// `CLUSTERDOWN` and `MASTERDOWN` by waiting and retrying against the **same**
/// slot map, and a node that died by hanging rather than by closing its
/// sockets by reconnecting to the **same** address. Neither re-reads the
/// topology, so after a failover it can keep sending a shard's slots to the
/// master that no longer has them. A fresh connection reads the slot map from
/// the seeds, which is the re-read it was not going to do.
pub(crate) fn is_connection_failure(error: &redis::RedisError, cluster: bool) -> bool {
    let transport = error.is_io_error()
        || error.is_connection_refusal()
        || error.is_connection_dropped()
        || error.is_timeout()
        || error.is_unrecoverable_error()
        || matches!(error.kind(), redis::ErrorKind::ClusterConnectionNotFound);

    transport
        || (cluster
            && matches!(
                error.kind(),
                redis::ErrorKind::Server(
                    redis::ServerErrorKind::ClusterDown | redis::ServerErrorKind::MasterDown
                )
            ))
}

impl std::fmt::Debug for SharedRedis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedRedis")
            .field("connector", &self.inner.connector.description())
            .field("connected", &self.is_connected())
            .field("backoff", &self.inner.backoff)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redis::live_servers;

    /// Nothing listens on port 1.
    fn unreachable() -> SharedRedis {
        let settings = crate::RedisSettings::new().connect_timeout(Duration::from_millis(250));
        SharedRedis::with_backoff(
            RedisConnector::open_with("redis://127.0.0.1:1/", settings).expect("a URL"),
            Duration::from_secs(60),
        )
    }

    #[tokio::test]
    async fn a_failed_open_backs_off_instead_of_dialling_again() {
        let redis = unreachable();
        let first = redis.connection().await.unwrap_err();
        assert_eq!(first.kind(), ErrorKind::ServiceUnavailable);
        assert!(!redis.is_connected());

        let second = redis.connection().await.unwrap_err();
        assert!(second.message().contains("retrying in"), "{}", second.message());
    }

    #[tokio::test]
    async fn a_cross_slot_script_is_refused_without_a_connection() {
        let redis = unreachable();
        let script = RedisScript::new("return 1");
        // Refused by the slot check before any connection is tried: the
        // unreachable server would say "could not be reached".
        let refused =
            redis.eval::<i64, _, &str>(&script, &["{a}:1", "{b}:1"], &[]).await.unwrap_err();
        assert!(refused.message().contains("hash slots"), "{}", refused.message());
        assert!(!redis.is_connected());
    }

    /// `CLIENT KILL` of our own connection. Standalone only: a cluster client
    /// holds one connection per node, and an id names one on one node.
    #[tokio::test]
    async fn a_dropped_connection_is_replaced_on_the_next_call() {
        let servers = live_servers("a_dropped_connection_is_replaced_on_the_next_call").await;
        for (_, connector) in servers.into_iter().filter(|(name, _)| *name == "standalone") {
            let redis = SharedRedis::new(connector);
            let mut set = redis::cmd("SET");
            set.arg("rainier-drivers-test:shared").arg("v");
            redis.run(&set).await.unwrap();
            assert!(redis.is_connected());

            // Kill our own connection, by its id, so a test running alongside
            // keeps its own.
            let id: i64 = redis.query(&redis::cmd("CLIENT").arg("ID").clone()).await.unwrap();
            let mut kill = redis::cmd("CLIENT");
            kill.arg("KILL").arg("ID").arg(id).arg("SKIPME").arg("no");
            let _ = redis.run(&kill).await;

            // The first call after may fail on the dead socket; it must not
            // take the handle with it.
            let mut get = redis::cmd("GET");
            get.arg("rainier-drivers-test:shared");
            let mut answered = None;
            for _ in 0..3 {
                if let Ok(value) = redis.query::<Option<String>>(&get).await {
                    answered = Some(value);
                    break;
                }
            }
            assert_eq!(answered, Some(Some("v".to_string())));
        }
    }

    #[tokio::test]
    async fn a_script_runs_by_hash_and_a_refused_command_keeps_the_connection() {
        let test = "a_script_runs_by_hash_and_a_refused_command_keeps_the_connection";
        for (server, connector) in live_servers(test).await {
            let redis = SharedRedis::new(connector);
            let script = RedisScript::new("return redis.call('INCRBY', KEYS[1], ARGV[1])");
            let key = "{rainier-drivers-test:script}:n";
            let mut del = redis::cmd("DEL");
            del.arg(key);
            redis.run(&del).await.unwrap();

            // Twice: the first loads it, the second runs by hash.
            let _: i64 = redis.eval(&script, &[key], &[2]).await.unwrap();
            let total: i64 = redis.eval(&script, &[key], &[3]).await.unwrap();
            assert_eq!(total, 5, "{server}");

            // A wrong-type error is the command's, not the connection's.
            let mut hget = redis::cmd("HGET");
            hget.arg(key).arg("f");
            assert!(redis.query::<Option<String>>(&hget).await.is_err());
            assert!(redis.is_connected(), "{server}");
            redis.run(&del).await.unwrap();
        }
    }
}
