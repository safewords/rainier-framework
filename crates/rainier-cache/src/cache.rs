//! The [`Cache`] port and the conveniences every implementation gets.

use std::time::Duration;

use rainier_events::report::{report, CacheFailed, Exception};
use rainier_support::{BoxFuture, Error, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::OnCacheFailure;

/// A key/value store with expiry.
///
/// Bytes rather than strings, because the interesting things to cache — a
/// serialised session, a rendered page, a protobuf — are not all text, and
/// forcing them through UTF-8 would mean base64 on top of an already-encoded
/// value.
///
/// Every method is fallible and **a miss is not a failure**: `get` returns
/// `Ok(None)` for an absent key and `Err` only when the cache itself could not
/// be reached. Conflating the two is how a cache outage becomes an outage.
pub trait Cache: Send + Sync + 'static {
    /// A label for diagnostics — `"memory"`, `"redis"`, `"memcached"`.
    fn name(&self) -> &str;

    /// The value at `key`, or `None` if it is absent or expired.
    fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>>>;

    /// Whether this store is actually reachable — for a readiness check.
    ///
    /// Defaults to one read, which is the whole story for a store with one
    /// endpoint. A **sharded** store must override it: reading one key there
    /// exercises one shard and proves nothing about the rest, and a store that
    /// answers `ok` while most of it is unreachable is worse than no check at
    /// all. See [`RedisCache::health`](crate::RedisCache::health).
    fn health<'a>(&'a self) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.get("__readiness__").await.map(|_| ()) })
    }

    /// Store `value`, expiring after `ttl`. `None` means no expiry.
    fn put<'a>(
        &'a self,
        key: &'a str,
        value: &'a [u8],
        ttl: Option<Duration>,
    ) -> BoxFuture<'a, Result<()>>;

    /// Remove a key. `true` if it was there.
    fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>>;

    /// Remove everything.
    ///
    /// On a shared server this removes **everything in the database**, not just
    /// this application's keys — which is why [`prefix`](crate::PrefixedCache)
    /// exists and why this is not something to call on a schedule.
    fn flush(&self) -> BoxFuture<'_, Result<()>>;

    /// Whether this store is visible to other processes.
    ///
    /// The question anything cached **for correctness** has to ask: a lock, a
    /// rate limit, a "has this webhook been handled" marker. Over a per-process
    /// store each instance answers from its own copy, which for a lock means
    /// every instance holds it at once.
    ///
    /// Defaults to `true`, because almost every implementation is a server
    /// somewhere. An in-process one **must** override it — silence here is what
    /// makes the failure quiet.
    fn is_shared(&self) -> bool {
        true
    }

    /// Whether [`add`](Self::add) is genuinely atomic here.
    ///
    /// `true` for everything that can compare-and-set — every driver in this
    /// crate except Cloudflare Workers KV, which has no such operation at all.
    ///
    /// It matters because `add` is the primitive a **lock** is built from. A
    /// store where two callers can both "win" an `add` cannot hold a lock, and
    /// the failure is silent: both callers proceed, both believe they are the
    /// only one, and the report goes out twice. So
    /// [`LockManager::is_shared`](crate::LockManager::is_shared) requires this
    /// as well as [`is_shared`](Self::is_shared), which is what makes the
    /// scheduler refuse rather than trusting an operator to have read the
    /// driver's documentation.
    fn supports_atomic_add(&self) -> bool {
        true
    }

    /// Move `key`'s expiry to `ttl` from now without rewriting its value.
    /// `true` if the key was there; an absent key stays absent.
    ///
    /// The default reads the value and writes it back, which is correct
    /// everywhere and costs two round trips, and between the two another
    /// process may have removed the key — the write then puts it back. A
    /// store that can extend an expiry in place overrides it: Redis with
    /// `PEXPIRE`, memory under its lock. That version is one round trip and
    /// cannot resurrect a key, which is what a sliding session wants: a
    /// request finishing after a logout must not restore the session it read.
    fn touch<'a>(&'a self, key: &'a str, ttl: Option<Duration>) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            match self.get(key).await? {
                Some(value) => {
                    self.put(key, &value, ttl).await?;
                    Ok(true)
                }
                None => Ok(false),
            }
        })
    }

    /// Whether [`touch`](Self::touch) extends an expiry in place — one round
    /// trip, and never puts back a key another process removed — rather than
    /// reading and rewriting the value.
    fn touches_in_place(&self) -> bool {
        false
    }

    /// Whether a key is present and unexpired.
    fn has<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move { Ok(self.get(key).await?.is_some()) })
    }

    /// Add `by` to a counter, creating it at zero first. Returns the new value.
    ///
    /// Atomic where the driver can be — which is the point of having it on the
    /// port rather than as a get-then-put in application code, because that
    /// version loses increments under concurrency.
    fn increment<'a>(&'a self, key: &'a str, by: i64) -> BoxFuture<'a, Result<i64>>;

    /// Store `value` **only if** `key` is absent. `true` if it was stored.
    ///
    /// # This must be atomic
    ///
    /// Not "atomic where convenient" — atomic. It is the primitive
    /// [`Lock`](crate::Lock) is built from, and therefore the primitive behind
    /// `without_overlapping` and `on_one_server`. A `has` followed by a `put`
    /// satisfies the signature and satisfies no caller: two processes both see
    /// the key absent, both write, both believe they hold the lock, and the
    /// scheduled task runs twice.
    ///
    /// It is a **required** method with no default for exactly that reason. A
    /// default would be inherited silently by the next driver somebody adds,
    /// and the failure it causes is rare, non-local and expensive.
    ///
    /// | Driver | How |
    /// |---|---|
    /// | memory | inside the same mutex as the map |
    /// | Redis | `SET key value NX PX ttl` |
    /// | Memcached | the `add` command, which is atomic by definition |
    /// | DynamoDB | `PutItem` with a condition on the key not existing |
    fn add<'a>(
        &'a self,
        key: &'a str,
        value: &'a [u8],
        ttl: Option<Duration>,
    ) -> BoxFuture<'a, Result<bool>>;

    /// Remove `key` **only if** it currently holds `expected`. `true` if it was
    /// removed.
    ///
    /// The other half of a lock, and the half people leave out.
    ///
    /// Releasing with a plain [`forget`](Self::forget) is wrong in a way that
    /// only shows up under load. A holder that stalls past its TTL — a long GC
    /// pause, a slow query, a suspended VM — has already lost the lock; another
    /// process has taken it. When the first one finally finishes and deletes
    /// the key, it deletes *someone else's* lock, and now a third process can
    /// take it while the second still thinks it holds it.
    ///
    /// Comparing the value first closes that. The value is the holder's random
    /// token, so "is this still mine" has an answer.
    ///
    /// Also required, and for the same reason as [`add`](Self::add).
    fn forget_if<'a>(&'a self, key: &'a str, expected: &'a [u8]) -> BoxFuture<'a, Result<bool>>;

    /// What a cached read over this store does when the store fails:
    /// [`remember`](CacheExt::remember) and its kind, never the methods of
    /// this trait, which always return their error.
    ///
    /// [`CacheManager::on_failure`](crate::CacheManager::on_failure) sets it.
    /// A wrapper forwards both this and its setter.
    fn on_failure(&self) -> OnCacheFailure {
        OnCacheFailure::Bypass
    }

    /// Change [`on_failure`](Self::on_failure). A store that is not in a
    /// [`CacheManager`](crate::CacheManager) ignores it.
    #[doc(hidden)]
    fn set_on_failure(&self, _: OnCacheFailure) {}

    /// Whether this store is already the observing wrapper
    /// ([`TracedCache`](crate::telemetry::TracedCache)), so wrapping it again
    /// would report everything twice.
    #[doc(hidden)]
    fn is_traced(&self) -> bool {
        false
    }

    /// How many entries the store holds now, when it can say without a round
    /// trip — an in-process map can, a server cannot. For the
    /// [`inventory`](crate::inventory); `None` by default.
    fn entry_count(&self) -> Option<u64> {
        None
    }

    /// The store underneath the observing wrapper, when this is one: for
    /// work that must not be counted as the application's own — a
    /// diagnostics recorder writing what it recorded. `None` for every other
    /// store.
    #[doc(hidden)]
    fn unobserved(&self) -> Option<std::sync::Arc<dyn Cache>> {
        None
    }
}

/// The typed conveniences every [`Cache`] gets.
///
/// Kept out of the object-safe trait so `Arc<dyn Cache>` still exists.
#[async_trait::async_trait]
pub trait CacheExt: Cache {
    /// A value, deserialised from JSON.
    ///
    /// A stored value that will not deserialise is treated as a miss, logged,
    /// and reported as a [`CacheFailed`] with the operation `"deserialize"`.
    async fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let Some(bytes) = self.get(key).await? else {
            return Ok(None);
        };
        // Decided before anything is awaited: `T` need not be `Send`.
        let unreadable = match serde_json::from_slice::<T>(&bytes) {
            Ok(value) => return Ok(Some(value)),
            Err(e) => e,
        };

        // A cached value we cannot parse is a value from an older shape of
        // the application. Treating it as a miss lets the caller recompute;
        // failing would make a deploy poison every request until the cache
        // expired.
        tracing::warn!(key, error = %unreadable, "discarding an unreadable cached value");
        let exception = Exception::from_std(&unreadable);
        report(CacheFailed::new(exception, "cache", Some(key.to_string()), "deserialize")).await;
        Ok(None)
    }

    /// Store a value as JSON.
    async fn put_json<T: Serialize + Sync>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<Duration>,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        self.put(key, &bytes, ttl).await
    }

    /// A string value.
    async fn get_string(&self, key: &str) -> Result<Option<String>> {
        match self.get(key).await? {
            Some(bytes) => Ok(String::from_utf8(bytes).ok()),
            None => Ok(None),
        }
    }

    /// Store a string.
    async fn put_string(&self, key: &str, value: &str, ttl: Option<Duration>) -> Result<()> {
        self.put(key, value.as_bytes(), ttl).await
    }

    /// Store a string only if the key is absent.
    ///
    /// [`Cache::add`] with the encoding done for you. Atomic, like the method
    /// it calls.
    async fn add_string(&self, key: &str, value: &str, ttl: Option<Duration>) -> Result<bool> {
        self.add(key, value.as_bytes(), ttl).await
    }

    /// Subtract from a counter.
    async fn decrement(&self, key: &str, by: i64) -> Result<i64> {
        self.increment(key, -by).await
    }

    /// The cached value at `key`, or `compute` it and cache that.
    ///
    /// The pattern nearly every cache use is, written once:
    ///
    /// ```ignore
    /// let settings: Settings = cache
    ///     .remember("settings", Some(Duration::from_secs(300)), || async {
    ///         load_settings(&database).await
    ///     })
    ///     .await?;
    /// ```
    ///
    /// # A failure is never cached
    ///
    /// If `compute` returns an error, the error is returned and **nothing is
    /// stored**. Caching a failure for five minutes turns one bad second into
    /// five bad minutes, and the request that would have succeeded never gets
    /// to try. Cache a *value*; let the next caller retry.
    ///
    /// A cached value that will not deserialise is treated as a miss and
    /// recomputed — see [`get_json`](Self::get_json).
    ///
    /// # When the cache itself fails
    ///
    /// [`OnCacheFailure`] decides, and by default the cache is bypassed: a
    /// store that cannot be read is a miss, so `compute` runs, and a computed
    /// value the store will not take is still returned. Each is logged and
    /// reported as a [`CacheFailed`], with the operation `"get"` or `"put"`.
    ///
    /// Under [`OnCacheFailure::Halt`] either is this call's error, and a
    /// failed read never runs `compute`.
    ///
    /// # It is not a lock
    ///
    /// Ten simultaneous misses run `compute` ten times and the last write
    /// wins. That is the right trade for a cache: serialising them would mean
    /// nine requests waiting on a lock held by a tenth that might fail. When
    /// the computation is expensive enough that a stampede matters, take a
    /// [`Lock`](crate::Lock) around it explicitly.
    async fn remember<T, F, Fut>(&self, key: &str, ttl: Option<Duration>, compute: F) -> Result<T>
    where
        T: Serialize + DeserializeOwned + Sync + Send,
        F: FnOnce() -> Fut + Send,
        Fut: std::future::Future<Output = Result<T>> + Send,
    {
        match self.get_json::<T>(key).await {
            Ok(Some(cached)) => return Ok(cached),
            Ok(None) => {}
            Err(e) if self.on_failure() == OnCacheFailure::Halt => return Err(e),
            Err(e) => {
                tracing::warn!(key, error = %e.message(), "could not read the cache; computing");
                report(CacheFailed::new(e, "cache", Some(key.to_string()), "get")).await;
            }
        }

        let value = compute().await?;

        // A cache that cannot be written to is a slow application, not a
        // broken one — the value in hand is still the right answer, unless
        // the application asked to be told.
        if let Err(e) = self.put_json(key, &value, ttl).await {
            if self.on_failure() == OnCacheFailure::Halt {
                return Err(e);
            }
            tracing::warn!(key, error = %e.message(), "could not cache a computed value");
            report(CacheFailed::new(e, "cache", Some(key.to_string()), "put")).await;
        }

        Ok(value)
    }

    /// [`remember`](Self::remember), with no expiry.
    ///
    /// For something that changes only when the
    /// application says so — and which therefore needs
    /// [`forget`](Cache::forget) somewhere, or it is a leak with a nice name.
    async fn remember_forever<T, F, Fut>(&self, key: &str, compute: F) -> Result<T>
    where
        T: Serialize + DeserializeOwned + Sync + Send,
        F: FnOnce() -> Fut + Send,
        Fut: std::future::Future<Output = Result<T>> + Send,
    {
        self.remember(key, None, compute).await
    }
}

impl<C: Cache + ?Sized> CacheExt for C {}

/// Encode a counter for storage.
///
/// Decimal text rather than little-endian bytes, so a counter set by Rainier
/// reads the same as one set by `redis-cli INCR` — and so `INCR` works on it at
/// all, since Redis parses the stored string.
pub(crate) fn encode_counter(value: i64) -> Vec<u8> {
    value.to_string().into_bytes()
}

/// Decode a counter, treating anything unparseable as zero.
pub(crate) fn decode_counter(bytes: &[u8]) -> Result<i64> {
    if bytes.is_empty() {
        return Ok(0);
    }
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .ok_or_else(|| Error::internal("the cached value is not a counter"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_round_trip_as_decimal_text() {
        for value in [0i64, 1, -1, i64::MAX, i64::MIN] {
            assert_eq!(decode_counter(&encode_counter(value)).unwrap(), value);
        }
        assert_eq!(encode_counter(42), b"42".to_vec(), "readable by redis-cli");
    }

    #[test]
    fn an_empty_value_counts_as_zero() {
        assert_eq!(decode_counter(b"").unwrap(), 0);
    }

    #[test]
    fn a_non_counter_is_an_error_rather_than_zero() {
        // Silently treating "hello" as 0 would let an increment overwrite an
        // unrelated value.
        assert!(decode_counter(b"hello").is_err());
    }

    #[tokio::test]
    async fn remember_computes_once_and_then_reads_the_cache() {
        use crate::MemoryCache;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let cache = MemoryCache::new();
        let calls = Arc::new(AtomicUsize::new(0));

        for _ in 0..3 {
            let calls = Arc::clone(&calls);
            let value: String = cache
                .remember("settings", None, || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok("computed".to_string())
                })
                .await
                .unwrap();

            assert_eq!(value, "computed");
        }

        assert_eq!(calls.load(Ordering::SeqCst), 1, "it recomputed a value it already had");
    }

    #[tokio::test]
    async fn remember_does_not_cache_a_failure() {
        // The whole point. Caching an error for five minutes turns one bad
        // second into five bad minutes, and the request that would have
        // succeeded never gets to try.
        use crate::MemoryCache;

        let cache = MemoryCache::new();

        let failed: Result<String> = cache
            .remember("thing", None, || async { Err(Error::internal("upstream is down")) })
            .await;
        assert!(failed.is_err());

        assert!(cache.get("thing").await.unwrap().is_none(), "the failure was cached");

        // And the next caller gets to succeed.
        let recovered: String = cache
            .remember("thing", None, || async { Ok("it works now".to_string()) })
            .await
            .unwrap();
        assert_eq!(recovered, "it works now");
    }

    #[tokio::test]
    async fn remember_recomputes_a_value_it_can_no_longer_read() {
        // A deploy changed the shape of the cached type. Treating that as a
        // miss is what stops one deploy poisoning every request until the TTL.
        use crate::MemoryCache;

        let cache = MemoryCache::new();
        cache.put("count", b"\"not a number\"", None).await.unwrap();

        let count: u32 = cache.remember("count", None, || async { Ok(7) }).await.unwrap();
        assert_eq!(count, 7);
    }

    /// A memory cache that will not take a write.
    struct Full(crate::MemoryCache);

    impl Cache for Full {
        fn name(&self) -> &str {
            "full"
        }
        fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
            self.0.get(key)
        }
        fn put<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: Option<Duration>,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Err(Error::internal("cache-test: out of memory")) })
        }
        fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>> {
            self.0.forget(key)
        }
        fn flush(&self) -> BoxFuture<'_, Result<()>> {
            self.0.flush()
        }
        fn increment<'a>(&'a self, key: &'a str, by: i64) -> BoxFuture<'a, Result<i64>> {
            self.0.increment(key, by)
        }
        fn add<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: Option<Duration>,
        ) -> BoxFuture<'a, Result<bool>> {
            Box::pin(async { Err(Error::internal("cache-test: out of memory")) })
        }
        fn forget_if<'a>(
            &'a self,
            key: &'a str,
            expected: &'a [u8],
        ) -> BoxFuture<'a, Result<bool>> {
            self.0.forget_if(key, expected)
        }
    }

    /// A cache whose server is gone: nothing answers.
    struct Gone;

    impl Gone {
        fn error<T: Send + 'static>() -> BoxFuture<'static, Result<T>> {
            Box::pin(async { Err(Error::internal("cache-test: unreachable")) })
        }
    }

    impl Cache for Gone {
        fn name(&self) -> &str {
            "gone"
        }
        fn get<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
            Self::error()
        }
        fn put<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: Option<Duration>,
        ) -> BoxFuture<'a, Result<()>> {
            Self::error()
        }
        fn forget<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
            Self::error()
        }
        fn flush(&self) -> BoxFuture<'_, Result<()>> {
            Self::error()
        }
        fn increment<'a>(&'a self, _: &'a str, _: i64) -> BoxFuture<'a, Result<i64>> {
            Self::error()
        }
        fn add<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: Option<Duration>,
        ) -> BoxFuture<'a, Result<bool>> {
            Self::error()
        }
        fn forget_if<'a>(&'a self, _: &'a str, _: &'a [u8]) -> BoxFuture<'a, Result<bool>> {
            Self::error()
        }
    }

    fn cache_failures(
        capture: &rainier_events::report::Capture,
        key: &str,
    ) -> Vec<rainier_events::report::CacheFailed> {
        use rainier_events::report::{Failure, FailureKind};
        capture
            .of_kind(FailureKind::Cache)
            .into_iter()
            .filter_map(|f| match f {
                Failure::Cache(c) if c.key.as_deref() == Some(key) => Some(c),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn an_unreadable_value_is_reported_and_read_as_a_miss() {
        use crate::MemoryCache;

        let capture = rainier_events::report::capture();
        let cache = MemoryCache::new();
        let key = "cache-test:unreadable";
        cache.put(key, b"not json", None).await.unwrap();

        let value: Option<u32> = cache.get_json(key).await.unwrap();
        assert_eq!(value, None);

        let failures = cache_failures(&capture, key);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].store, "cache");
        assert_eq!(failures[0].operation, "deserialize");
    }

    #[tokio::test]
    async fn a_computed_value_the_cache_will_not_take_is_returned_and_reported() {
        let capture = rainier_events::report::capture();
        let cache = Full(crate::MemoryCache::new());
        let key = "cache-test:full";

        let value: u32 = cache.remember(key, None, || async { Ok(7) }).await.unwrap();
        assert_eq!(value, 7);

        let failures = cache_failures(&capture, key);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].operation, "put");
        assert_eq!(failures[0].exception.message, "cache-test: out of memory");
    }

    #[tokio::test]
    async fn an_unreachable_cache_is_a_miss_and_the_value_is_computed() {
        let capture = rainier_events::report::capture();
        let key = "cache-test:gone";

        let value: u32 = Gone.remember(key, None, || async { Ok(7) }).await.unwrap();
        assert_eq!(value, 7);
        let value: u32 = Gone.remember_forever(key, || async { Ok(8) }).await.unwrap();
        assert_eq!(value, 8);

        let operations: Vec<_> =
            cache_failures(&capture, key).into_iter().map(|f| f.operation.to_string()).collect();
        assert_eq!(operations, ["get", "put", "get", "put"]);
    }

    #[tokio::test]
    async fn an_application_can_choose_to_halt_instead() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let ran = Arc::new(AtomicBool::new(false));
        let compute = || {
            let ran = Arc::clone(&ran);
            || async move {
                ran.store(true, Ordering::SeqCst);
                Ok(7u32)
            }
        };

        let gone = crate::CacheManager::new(Arc::new(Gone));
        // A handle taken before the setting still follows it, prefixed or not.
        let store = Arc::clone(gone.store());
        let prefixed = crate::PrefixedCache::new(Arc::clone(&store), "app");
        let _gone = gone.on_failure(OnCacheFailure::Halt);

        for error in [
            store.remember("k", None, compute()).await.unwrap_err(),
            prefixed.remember("k", None, compute()).await.unwrap_err(),
        ] {
            assert_eq!(error.message(), "cache-test: unreachable");
        }
        assert!(!ran.load(Ordering::SeqCst), "the source is not asked");

        // Readable but not writable: also the caller's error.
        let full = crate::CacheManager::new(Arc::new(Full(crate::MemoryCache::new())))
            .on_failure(OnCacheFailure::Halt);
        let error = full.store().remember("k", None, compute()).await.unwrap_err();
        assert_eq!(error.message(), "cache-test: out of memory");
    }

    #[tokio::test]
    async fn the_setting_never_hides_a_plain_operation_s_error() {
        // A lock, a session or a limiter reads these, and has no source to
        // fall back to: bypassing would be a lock everybody holds.
        use std::sync::Arc;

        for setting in [OnCacheFailure::Bypass, OnCacheFailure::Halt] {
            let gone = crate::CacheManager::new(Arc::new(Gone)).on_failure(setting);
            assert!(gone.get("k").await.is_err());
            assert!(gone.put("k", b"v", None).await.is_err());
            assert!(gone.add("k", b"v", None).await.is_err());
            assert!(gone.increment("k", 1).await.is_err());
            assert!(gone.get_json::<u32>("k").await.is_err());
        }
    }

    #[tokio::test]
    async fn an_unreachable_cache_does_not_hide_that_computing_failed() {
        let failed: Result<u32> = Gone
            .remember("gone", None, || async { Err(Error::internal("upstream is down")) })
            .await;
        assert_eq!(failed.unwrap_err().message(), "upstream is down");
    }
}
