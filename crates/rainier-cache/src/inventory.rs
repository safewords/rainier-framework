//! Every cache in the process, by name: what each is, how full it is, and its
//! counters — for a dashboard that shows them side by side.
//!
//! An application rarely has one cache. It has the shared store behind its
//! [`CacheManager`](crate::CacheManager) (and perhaps a second store for
//! sessions), and often caches of its own inside the process: computed
//! results, embeddings, hot rows. Each serves a different purpose, and "the
//! cache hit rate" averaged over all of them describes none of them.
//!
//! So each cache **registers** here under a name, with a [`CacheGauge`] that
//! reports a [`CacheSnapshot`] when asked: its kind, its driver, whether it is
//! shared between processes, a sentence on what it is for, how many entries
//! it holds against its capacity, and cumulative counters (`hits`, `misses`,
//! `evictions`, …). A reader — Lookout samples it every few seconds — calls
//! [`snapshot`] and gets every live cache in a stable order.
//!
//! - Every store a [`CacheManager`](crate::CacheManager) holds registers
//!   itself, under the name it was declared with (`kind` `store`).
//! - The framework's in-process caches register themselves when built.
//! - An application's own cache registers with [`register`].
//!
//! The registry holds a [`Weak`] reference: a cache that is dropped leaves it
//! on its own, and registering never keeps one alive.
//!
//! # Key groups
//!
//! Operations on a store are also counted by **key group** — the part of the
//! key before its first `:` (`session` in `session:abc`, `post` in
//! `post:42`), which is how applications already namespace what they keep
//! in one store. [`keyspace`] derives it, and refuses anything that looks
//! like an identifier rather than a name, so a group never carries a user's
//! id or a token.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde::Serialize;

/// What one cache reports about itself. Every field but `name` and `kind` is
/// optional: a cache says what it knows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CacheSnapshot {
    /// The name it is registered under: unique in the process.
    pub name: String,
    /// What sort of cache: `store` (a [`CacheManager`](crate::CacheManager)
    /// store), `query_cache`, `model_cache`, or an application's own word.
    pub kind: String,
    /// The backend: `memory`, `redis`, `memcached`, `in-process`, …
    pub driver: Option<String>,
    /// Whether every process sees the same entries (Valkey), or each holds
    /// its own (an in-process map).
    pub shared: bool,
    /// One sentence on what it holds and why.
    pub purpose: Option<String>,
    /// How many entries it holds now, when it can say cheaply.
    pub entries: Option<u64>,
    /// The most entries it will hold, when it has a bound.
    pub capacity: Option<u64>,
    /// Cumulative counts since the process started: `hits`, `misses`,
    /// `evictions`, `invalidations`, or a cache's own. Never reset; a reader
    /// takes differences.
    pub counters: BTreeMap<String, u64>,
}

impl CacheSnapshot {
    /// A snapshot of the cache `name`, of `kind`, reporting nothing else yet.
    pub fn new(name: impl Into<String>, kind: impl Into<String>) -> Self {
        Self { name: name.into(), kind: kind.into(), ..Self::default() }
    }

    /// With its driver.
    #[must_use]
    pub fn driver(mut self, driver: impl Into<String>) -> Self {
        self.driver = Some(driver.into());
        self
    }

    /// Shared between processes, or not.
    #[must_use]
    pub fn shared(mut self, shared: bool) -> Self {
        self.shared = shared;
        self
    }

    /// With a sentence on what it is for.
    #[must_use]
    pub fn purpose(mut self, purpose: Option<impl Into<String>>) -> Self {
        self.purpose = purpose.map(Into::into);
        self
    }

    /// Holding `entries` of at most `capacity`.
    #[must_use]
    pub fn size(mut self, entries: Option<u64>, capacity: Option<u64>) -> Self {
        self.entries = entries;
        self.capacity = capacity;
        self
    }

    /// With the cumulative counter `name` at `value`.
    #[must_use]
    pub fn counter(mut self, name: impl Into<String>, value: u64) -> Self {
        self.counters.insert(name.into(), value);
        self
    }
}

/// Something that can describe a cache now. Called from a reader's task,
/// every few seconds: keep it to a few atomic loads and a lock.
pub trait CacheGauge: Send + Sync + 'static {
    /// The cache as it is now. `name` is replaced by the name it was
    /// registered under.
    fn snapshot(&self) -> CacheSnapshot;
}

impl<F> CacheGauge for F
where
    F: Fn() -> CacheSnapshot + Send + Sync + 'static,
{
    fn snapshot(&self) -> CacheSnapshot {
        self()
    }
}

/// One registration.
struct Registered {
    gauge: Weak<dyn CacheGauge>,
}

#[derive(Default)]
struct Registry {
    by_name: BTreeMap<String, Registered>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

fn lock() -> std::sync::MutexGuard<'static, Registry> {
    registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Register `gauge` under `name`, replacing whatever was registered under it.
///
/// Held weakly: keep the `Arc` alive for as long as the cache is. Two caches
/// registered under one name are one cache to a reader — the later one — so
/// give each its own name.
pub fn register(name: impl Into<String>, gauge: &Arc<dyn CacheGauge>) {
    lock().by_name.insert(name.into(), Registered { gauge: Arc::downgrade(gauge) });
}

/// Register `gauge` under `name` — or, when a live cache already has that
/// name, under `name#2`, `name#3`, …. Returns the name it got.
///
/// For a cache built more than once in a process (in tests, or a second
/// instance with the same settings), where replacing the first would hide it.
pub fn register_unique(name: &str, gauge: &Arc<dyn CacheGauge>) -> String {
    let mut registry = lock();
    let mut chosen = name.to_string();
    let mut n = 1;
    while registry.by_name.get(&chosen).is_some_and(|r| r.gauge.strong_count() > 0) {
        n += 1;
        chosen = format!("{name}#{n}");
    }
    registry.by_name.insert(chosen.clone(), Registered { gauge: Arc::downgrade(gauge) });
    chosen
}

/// Forget the registration under `name`, if `gauge` is what holds it — for
/// a cache taking a new name. A name since taken by another cache is left
/// alone.
pub fn deregister(name: &str, gauge: &Arc<dyn CacheGauge>) {
    let mut registry = lock();
    let held = registry
        .by_name
        .get(name)
        .and_then(|r| r.gauge.upgrade())
        .is_some_and(|held| std::ptr::addr_eq(Arc::as_ptr(&held), Arc::as_ptr(gauge)));
    if held {
        registry.by_name.remove(name);
    }
}

/// Every live cache, in name order. Registrations whose cache has been
/// dropped are forgotten.
#[must_use]
pub fn snapshot() -> Vec<CacheSnapshot> {
    let live: Vec<(String, Arc<dyn CacheGauge>)> = {
        let mut registry = lock();
        registry.by_name.retain(|_, r| r.gauge.strong_count() > 0);
        registry
            .by_name
            .iter()
            .filter_map(|(name, r)| Some((name.clone(), r.gauge.upgrade()?)))
            .collect()
    };
    // Outside the lock: a gauge may take a lock of its own.
    live.into_iter()
        .map(|(name, gauge)| {
            let mut snapshot = gauge.snapshot();
            snapshot.name = name;
            snapshot
        })
        .collect()
}

/// The most characters a key group may have.
pub const MAX_KEYSPACE: usize = 40;

/// The group `key` belongs to: the part before its first `:` (or `/`), when
/// that part is a name rather than an identifier — it starts with a letter,
/// is at most [`MAX_KEYSPACE`] characters of letters, digits, `_`, `-` and
/// `.`, and has at most three digits. `None` otherwise, and for a key with no
/// separator: a whole key is not a group.
///
/// ```
/// use rainier_cache::inventory::keyspace;
///
/// assert_eq!(keyspace("session:Zx81kQ"), Some("session"));
/// assert_eq!(keyspace("query-cache:generation:posts"), Some("query-cache"));
/// assert_eq!(keyspace("v2:posts"), Some("v2"));
/// assert_eq!(keyspace("4f1c9e22:x"), None, "an identifier is not a group");
/// assert_eq!(keyspace("ada@example.com:x"), None);
/// assert_eq!(keyspace("lonely"), None);
/// ```
pub fn keyspace(key: &str) -> Option<&str> {
    let end = key.find([':', '/'])?;
    let group = &key[..end];
    let mut chars = group.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) || group.len() > MAX_KEYSPACE {
        return None;
    }
    if !group.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')) {
        return None;
    }
    if group.chars().filter(char::is_ascii_digit).count() > 3 {
        return None;
    }
    Some(group)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drop_everywhere(gauge: Arc<dyn CacheGauge>) {
        let held_by_a_snapshot_in_another_test = Arc::downgrade(&gauge);
        drop(gauge);
        while held_by_a_snapshot_in_another_test.strong_count() > 0 {
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_cache_is_listed_while_it_lives() {
        let gauge: Arc<dyn CacheGauge> = Arc::new(|| {
            CacheSnapshot::new("ignored", "query_cache")
                .driver("in-process")
                .size(Some(3), Some(10))
                .counter("hits", 7)
        });
        register("inventory-test-live", &gauge);
        let found = snapshot().into_iter().find(|s| s.name == "inventory-test-live").unwrap();
        assert_eq!(found.kind, "query_cache");
        assert_eq!((found.entries, found.capacity), (Some(3), Some(10)));
        assert_eq!(found.counters["hits"], 7);

        drop_everywhere(gauge);
        assert!(snapshot().iter().all(|s| s.name != "inventory-test-live"), "dropped, forgotten");
    }

    #[test]
    fn a_taken_name_gets_a_suffix_only_while_its_owner_lives() {
        let first: Arc<dyn CacheGauge> = Arc::new(|| CacheSnapshot::new("", "x"));
        let second: Arc<dyn CacheGauge> = Arc::new(|| CacheSnapshot::new("", "x"));
        assert_eq!(register_unique("inventory-test-unique", &first), "inventory-test-unique");
        assert_eq!(register_unique("inventory-test-unique", &second), "inventory-test-unique#2");
        drop_everywhere(first);
        let third: Arc<dyn CacheGauge> = Arc::new(|| CacheSnapshot::new("", "x"));
        assert_eq!(register_unique("inventory-test-unique", &third), "inventory-test-unique");
    }

    #[test]
    fn key_groups_are_names_never_identifiers() {
        assert_eq!(keyspace("post:42"), Some("post"));
        assert_eq!(keyspace("rate_limit:login:1.2.3.4"), Some("rate_limit"));
        assert_eq!(keyspace("lookout/batches"), Some("lookout"));
        assert_eq!(keyspace("12:x"), None);
        assert_eq!(keyspace("user12345:x"), None);
        assert_eq!(keyspace(":x"), None);
        assert_eq!(keyspace(&format!("{}:x", "a".repeat(41))), None);
        assert_eq!(keyspace("password reset:x"), None);
    }
}
