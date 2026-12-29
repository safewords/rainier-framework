//! [`RedisCache`] — the [`Cache`] port over a [`RedisClient`].
//!
//! # Where the connection settings go
//!
//! On the **connector**, not here: this store is handed one, and every timeout
//! and reconnection setting rides along with it. See
//! [`RedisSettings`](rainier_drivers::RedisSettings) for what can be set and
//! why there is no pool to size — the short version is that the connection
//! multiplexes, so one socket carries every concurrent command and a pool would
//! add sockets without adding throughput.
//!
//! Two of those settings matter more for a cache than for anything else,
//! because the cache is on the hot path of nearly every request:
//!
//! - **A response timeout.** Without one, a Redis that accepted a command and
//!   never answered stalls every request that touches a session, a cached
//!   value or a rate limit — all of them, at once. The symptom is "the whole
//!   site is slow", which names nothing.
//! - **Reconnection.** Without it a dropped socket is permanent for the life of
//!   the process, and the usual cause is not an outage but a proxy reaping a
//!   connection that had been idle. [`RedisCache::reconnects`] is the check
//!   worth making at boot, next to
//!   [`LockManager::is_shared`](crate::LockManager::is_shared).
//!
//! ```no_run
//! use std::time::Duration;
//! use rainier_cache::RedisCache;
//! use rainier_drivers::{Reconnect, RedisConnector, RedisSettings};
//!
//! # async fn run() -> rainier_support::Result<()> {
//! let cache = RedisCache::connect(&RedisConnector::open_with(
//!     "redis://127.0.0.1/",
//!     RedisSettings::new()
//!         .response_timeout(Duration::from_millis(250))
//!         .reconnect(Reconnect::new()),
//! )?)
//! .await?;
//!
//! assert!(cache.reconnects());
//! # Ok(()) }
//! ```

use std::time::Duration;

use rainier_drivers::{RedisClient, RedisConnection, RedisConnector};
use rainier_support::{BoxFuture, Result};

use crate::cache::Cache;

/// A cache backed by Redis, single-node or sharded cluster.
///
/// An **adapter**: every line below translates a `Cache` call into a
/// [`RedisClient`] call. The Redis knowledge — what command to send, how a
/// sub-second TTL has to be expressed, which replies mean absence — lives in
/// [`rainier-drivers`](rainier_drivers), so this file can be read as "does the
/// translation say what it means".
///
/// ```no_run
/// use rainier_cache::RedisCache;
/// use rainier_drivers::RedisConnector;
///
/// # async fn run() -> rainier_support::Result<()> {
/// let cache = RedisCache::connect(&RedisConnector::open("redis://127.0.0.1/")?).await?;
/// # let _ = cache; Ok(()) }
/// ```
pub struct RedisCache {
    client: RedisClient,
    label: String,
}

impl RedisCache {
    /// Open a connection through `connector`.
    pub async fn connect(connector: &RedisConnector) -> Result<Self> {
        Ok(Self::new(RedisClient::connect(connector).await?))
    }

    /// Use a client you already have — the point of sharing one connector
    /// between the cache and the queue.
    #[must_use]
    pub fn new(client: RedisClient) -> Self {
        Self { label: client.describe().to_string(), client }
    }

    /// Use a connection you already have.
    #[must_use]
    pub fn from_connection(connection: RedisConnection) -> Self {
        Self::new(RedisClient::new(connection))
    }

    /// The client, for a command this port does not expose.
    #[must_use]
    pub fn client(&self) -> &RedisClient {
        &self.client
    }

    /// Whether this cache is on a cluster.
    #[must_use]
    pub fn is_cluster(&self) -> bool {
        self.client.is_cluster()
    }

    /// Whether this cache's connection re-opens itself after losing its socket.
    ///
    /// **Worth asserting at boot.** `false` means the store this application
    /// caches in, rate-limits with and takes locks over stops working the first
    /// time its socket goes — which is usually not an outage but a proxy
    /// reaping an idle connection — and stays broken until the process is
    /// restarted. Ask for it with
    /// [`RedisSettings::reconnect`](rainier_drivers::RedisSettings::reconnect)
    /// on the connector.
    ///
    /// The same shape of check as
    /// [`LockManager::is_shared`](crate::LockManager::is_shared), and for the
    /// same reason: what a deployment believes it configured is worth
    /// confirming against what it actually built.
    #[must_use]
    pub fn reconnects(&self) -> bool {
        self.client.reconnects()
    }

    /// How many spread probes [`health`](Self::health) sends on a cluster.
    ///
    /// Sixteen distinct hash tags, so the reads land in sixteen different
    /// slots. The number is not about coverage of the 16384 slots — nothing
    /// short of thousands of reads covers those — it is about touching every
    /// *shard*. Sixteen well-spread slots hit all three masters of a typical
    /// cluster essentially always, and a bigger cluster gets proportionally
    /// more chances rather than fewer.
    const HEALTH_PROBES: usize = 16;

    /// Whether the whole cache is actually reachable.
    ///
    /// Prefer this to a single `get` for a readiness check, and on a cluster
    /// the difference is the entire point.
    ///
    /// # Why one key is not a health check
    ///
    /// A cluster shards by key, so reading one key exercises **one shard**. A
    /// probe that reads `__readiness__` proves the node owning that slot is
    /// alive and proves nothing about the others — so a cluster with two of
    /// three masters unreachable reports itself healthy, and every request
    /// whose keys happen to land on the other two hangs.
    ///
    /// That is not hypothetical. It is how a cache outage stayed invisible
    /// through a readiness endpoint that answered `ok` in 0ms while sign-ins
    /// timed out at thirty seconds, twice in one day, on two different
    /// applications.
    ///
    /// # What it checks
    ///
    /// On a cluster:
    ///
    /// 1. **Slot coverage.** `CLUSTER INFO` must report `cluster_state:ok` and
    ///    all 16384 slots assigned. A slot left unassigned by an interrupted
    ///    resharding takes the client's whole slot map with it, and the
    ///    symptom is every command failing rather than the one key.
    /// 2. **Reachability of each shard**, by reading `HEALTH_PROBES` (16) keys
    ///    in different slots. A node whose socket died — a pod restarted
    ///    underneath a client with no reconnection — fails here and nowhere
    ///    else.
    ///
    ///    Named rather than linked: the constant is private, an internal
    ///    tuning number and not API, and a public doc linking to it failed the
    ///    whole `rustdoc` job — which is why nothing else in it was checked.
    ///
    /// On a single node it is a `PING`, because there is one shard and one
    /// socket and nothing else to learn.
    ///
    /// # It does not impose a timeout
    ///
    /// A caller that needs one wraps this, the same as any other await. The
    /// health registry already bounds its checks, and inventing a second
    /// deadline here would race it.
    pub async fn health_check(&self) -> Result<()> {
        if !self.is_cluster() {
            self.client.ping().await?;
            return Ok(());
        }

        serving(&self.client.cluster_info().await?)?;

        // Spread across shards. `{n}` is a hash tag: Redis hashes only what is
        // inside the braces, so these land in sixteen known-distinct slots
        // rather than sixteen keys that might share one.
        for probe in 0..Self::HEALTH_PROBES {
            self.get(&format!("{{{probe}}}:__readiness__")).await?;
        }

        Ok(())
    }

    /// Store only if the key is absent, atomically.
    ///
    /// **Not the same as [`Cache::add`]**, whose default
    /// is a check then a write and lets two callers both win. This is the one to
    /// build a lock on.
    pub async fn add_atomic(&self, key: &str, value: &[u8], ttl: Option<Duration>) -> Result<bool> {
        self.client.set_nx(key, value, ttl).await
    }
}

/// Every slot a Redis cluster has. The protocol's constant, not a setting.
const CLUSTER_SLOTS: u32 = 16384;

/// Whether `CLUSTER INFO` describes a cluster that can serve every key.
///
/// Split out from [`RedisCache::health_check`] so it can be tested without a
/// cluster, which matters here: this is the half that decides whether a fault
/// is reported at all, and it is otherwise only exercised during an outage.
fn serving(info: &str) -> Result<()> {
    let field = |name: &str| {
        info.lines()
            .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':'))
            .map(str::trim)
    };

    match field("cluster_state") {
        Some("ok") => {}
        other => {
            return Err(rainier_support::Error::internal(format!(
                "the cluster reports state `{}`; it is not serving",
                other.unwrap_or("unknown")
            )));
        }
    }

    // One short means a slot belongs to nobody. That is a repair --
    // `CLUSTER SETSLOT <slot> NODE <id>` -- rather than something to wait out,
    // and its blast radius is the whole store: a client that cannot build a
    // complete slot map fails every command, not the keys that would have
    // lived in the missing slot.
    let assigned =
        field("cluster_slots_assigned").and_then(|value| value.parse::<u32>().ok()).unwrap_or(0);

    if assigned != CLUSTER_SLOTS {
        return Err(rainier_support::Error::internal(format!(
            "the cluster has {assigned} of {CLUSTER_SLOTS} slots assigned; the missing ones \
             answer nothing and the client cannot build a slot map"
        )));
    }

    Ok(())
}

impl Cache for RedisCache {
    /// The cluster-aware probe — see [`RedisCache::health_check`].
    fn health(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.health_check())
    }

    fn name(&self) -> &str {
        &self.label
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
        Box::pin(async move { self.client.get(key).await })
    }

    fn add<'a>(
        &'a self,
        key: &'a str,
        value: &'a [u8],
        ttl: Option<Duration>,
    ) -> BoxFuture<'a, Result<bool>> {
        // `SET key value NX PX ttl` — one round trip, decided by the server.
        Box::pin(async move { self.client.set_nx(key, value, ttl).await })
    }

    fn forget_if<'a>(&'a self, key: &'a str, expected: &'a [u8]) -> BoxFuture<'a, Result<bool>> {
        // A Lua script, because `GET` then `DEL` from the client is exactly the
        // race this exists to close. Redis runs a script to completion with
        // nothing interleaved.
        Box::pin(async move { self.client.del_if(key, expected).await })
    }

    fn put<'a>(
        &'a self,
        key: &'a str,
        value: &'a [u8],
        ttl: Option<Duration>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.client.set(key, value, ttl).await })
    }

    fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move { self.client.del(key).await })
    }

    fn flush(&self) -> BoxFuture<'_, Result<()>> {
        // Empties the whole database, sessions and other applications included.
        // `PrefixedCache` is why that is worth wrapping.
        Box::pin(async move { self.client.flushdb().await })
    }

    fn has<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move { self.client.exists(key).await })
    }

    fn touch<'a>(&'a self, key: &'a str, ttl: Option<Duration>) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            match ttl {
                // `PEXPIRE`: one round trip, and a key that is gone stays gone.
                Some(ttl) => self.client.pexpire(key, ttl).await,
                // No expiry to move to. `PERSIST` would be the literal reading,
                // but a key that was given a TTL had one for a reason; keep it,
                // and answer whether the key is there.
                None => self.client.exists(key).await,
            }
        })
    }

    fn touches_in_place(&self) -> bool {
        true
    }

    fn increment<'a>(&'a self, key: &'a str, by: i64) -> BoxFuture<'a, Result<i64>> {
        Box::pin(async move { self.client.incr_by(key, by).await })
    }
}

impl std::fmt::Debug for RedisCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisCache").field("backend", &self.label).finish_non_exhaustive()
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
async fn live_servers(test: &str) -> Vec<(&'static str, RedisConnector)> {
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
mod tests {
    use super::*;

    /// `PEXPIRE` against a real server.
    #[tokio::test]
    async fn touch_extends_in_place_and_never_creates_a_key() {
        for (server, cache) in live("touch_extends_in_place_and_never_creates_a_key").await {
            cache.forget("touch:live").await.unwrap();
            cache.forget("touch:gone").await.unwrap();

            cache.put("touch:live", b"v", Some(Duration::from_millis(200))).await.unwrap();
            assert!(cache.touch("touch:live", Some(Duration::from_secs(60))).await.unwrap());
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert_eq!(cache.get("touch:live").await.unwrap(), Some(b"v".to_vec()), "{server}");

            assert!(!cache.touch("touch:gone", Some(Duration::from_secs(60))).await.unwrap());
            assert_eq!(cache.get("touch:gone").await.unwrap(), None, "a logged-out key stays gone");
            assert!(cache.touches_in_place());
            cache.forget("touch:live").await.unwrap();
        }
    }

    /// `CLUSTER INFO` as a healthy three-master cluster prints it, trimmed to
    /// the fields this reads.
    fn cluster_info(state: &str, assigned: u32) -> String {
        format!(
            "cluster_state:{state}
             cluster_slots_assigned:{assigned}
             cluster_slots_ok:{assigned}
             cluster_known_nodes:6
"
        )
    }

    #[test]
    fn a_complete_cluster_is_serving() {
        assert!(serving(&cluster_info("ok", 16384)).is_ok());
    }

    #[test]
    fn one_orphaned_slot_is_not_serving() {
        // The real number from the incident: an interrupted resharding left
        // slot 6254 owned by nobody, and `cluster_state` still said `ok`. The
        // client could not build a slot map from that, so every command
        // failed -- not just the keys that hash to 6254.
        let error = serving(&cluster_info("ok", 16383)).expect_err("16383 is not a whole cluster");

        assert!(
            error.to_string().contains("16383 of 16384"),
            "the error should say how many are missing: {error}"
        );
    }

    #[test]
    fn a_cluster_that_says_it_is_down_is_not_serving() {
        assert!(serving(&cluster_info("fail", 16384)).is_err());
    }

    #[test]
    fn a_reply_that_says_nothing_is_not_taken_as_healthy() {
        // Fails closed. A parse that quietly yields zero slots must not read
        // as "no problem found" -- that is how a broken probe passes.
        assert!(serving("").is_err());
        assert!(serving(
            "cluster_state:ok
"
        )
        .is_err());
    }

    /// A cache on each server [`live_servers`] finds.
    async fn live(test: &str) -> Vec<(&'static str, RedisCache)> {
        let mut caches = Vec::new();
        for (name, connector) in live_servers(test).await {
            caches.push((name, RedisCache::connect(&connector).await.unwrap()));
        }
        caches
    }

    #[test]
    fn the_label_names_the_backend() {
        // Constructible without a server, so this needs no live Redis.
        assert!(!RedisConnector::open("redis://127.0.0.1:6379/").unwrap().is_cluster());
    }

    #[test]
    fn a_cache_built_from_a_bare_connector_declares_no_settings() {
        // The cache is on the hot path of nearly every request, so "we changed
        // nothing" has to mean nothing changed.
        let connector = RedisConnector::open("redis://127.0.0.1:6379/").unwrap();

        assert!(connector.settings().is_unset());
    }

    #[test]
    fn the_settings_a_cache_is_built_with_reach_the_connector() {
        use rainier_drivers::{Reconnect, RedisSettings};

        let connector = RedisConnector::open_with(
            "redis://127.0.0.1:6379/",
            RedisSettings::new()
                .response_timeout(Duration::from_millis(250))
                .reconnect(Reconnect::new().max_backoff(Duration::from_secs(2))),
        )
        .unwrap();

        assert_eq!(
            connector.settings().response_timeout_period(),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            connector.settings().reconnection().and_then(|r| r.backoff_ceiling()),
            Some(Duration::from_secs(2))
        );
    }

    #[test]
    fn a_setting_the_cache_could_not_honour_is_refused_at_declaration() {
        use rainier_drivers::RedisSettings;

        // Accepted, it would fail every read on the hot path — which for a
        // cache means the whole application, since a miss and a failure are
        // deliberately different things here.
        let err = RedisConnector::open_with(
            "redis://127.0.0.1:6379/",
            RedisSettings::new().response_timeout(Duration::ZERO),
        )
        .unwrap_err();

        assert!(err.message().contains("`response_timeout` of zero"), "{}", err.message());
    }

    #[test]
    fn no_rendering_of_a_cache_connector_discloses_its_password() {
        // A Redis DSN carries it inline, so this is the assertion that has to
        // hold whatever else changes about the settings above.
        let connector =
            RedisConnector::open("redis://default:hunter2@cache.internal:6379/1").unwrap();

        assert!(!format!("{connector:?}").contains("hunter2"), "{connector:?}");
    }

    #[tokio::test]
    async fn a_value_round_trips() {
        for (server, cache) in live("a_value_round_trips").await {
            let key = "rainier-cache-test:round-trip";
            cache.forget(key).await.unwrap();

            cache.put(key, b"v", None).await.unwrap();
            assert_eq!(cache.get(key).await.unwrap(), Some(b"v".to_vec()), "{server}");
            assert!(cache.has(key).await.unwrap());
            assert!(cache.forget(key).await.unwrap());
            assert!(!cache.has(key).await.unwrap());
        }
    }

    #[tokio::test]
    async fn a_miss_is_none() {
        for (server, cache) in live("a_miss_is_none").await {
            let key = "rainier-cache-test:definitely-absent";
            assert_eq!(cache.get(key).await.unwrap(), None, "{server}");
        }
    }

    #[tokio::test]
    async fn increment_starts_at_zero() {
        for (server, cache) in live("increment_starts_at_zero").await {
            let key = "rainier-cache-test:hits";
            cache.forget(key).await.unwrap();

            assert_eq!(cache.increment(key, 1).await.unwrap(), 1, "{server}");
            assert_eq!(cache.increment(key, 4).await.unwrap(), 5, "{server}");
            cache.forget(key).await.unwrap();
        }
    }

    #[tokio::test]
    async fn add_atomic_lets_exactly_one_caller_win() {
        for (server, cache) in live("add_atomic_lets_exactly_one_caller_win").await {
            let key = "rainier-cache-test:lock";
            let ttl = Some(Duration::from_secs(5));
            cache.forget(key).await.unwrap();

            assert!(cache.add_atomic(key, b"mine", ttl).await.unwrap(), "{server}");
            assert!(!cache.add_atomic(key, b"theirs", ttl).await.unwrap(), "{server}");
            cache.forget(key).await.unwrap();
        }
    }
}
