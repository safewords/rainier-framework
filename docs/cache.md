# Cache

A cache port with the shape and the drivers you would expect.

In the examples on this page, `cache` is a store: the application's default one
is `Cache::instance().store()` (the [facade](facades.md)), or
`app.resolve::<CacheManager>()?.store()` from the container. Which backend it
is comes from [Configuring it](#configuring-it), below.

```rust
use rainier_framework::cache::{Cache, CacheExt};
use std::time::Duration;

cache.put_string("greeting", "hello", Some(Duration::from_secs(60))).await?;
cache.get_string("greeting").await?;              // Option<String>
cache.increment("hits", 1).await?;                // atomic, starts at zero
```

## A miss is not a failure

The rule the whole port is built around:

> `get` returns `Ok(None)` for an absent key, and `Err` **only** when the cache
> could not be reached.

Conflating the two is how a cache outage becomes an application outage — and a
cache is the one dependency an application should be able to lose. Driver errors
are `503`, so they land in the right bucket on a dashboard rather than looking
like bugs in the request that hit them.

## The API

```rust
cache.get("k").await?;                            // Option<Vec<u8>>
cache.put("k", b"v", Some(ttl)).await?;           // None ttl = no expiry
cache.forget("k").await?;                         // bool — was it there
cache.has("k").await?;
cache.flush().await?;                             // everything
cache.increment("hits", 1).await?;
cache.decrement("hits", 1).await?;
cache.touch("k", Some(ttl)).await?;               // move the expiry; never creates the key

// Typed, from CacheExt
cache.get_json::<Post>("post").await?;
cache.put_json("post", &post, Some(ttl)).await?;
cache.get_string("name").await?;
cache.put_string("name", "Ada", None).await?;
cache.add("k", b"v", None).await?;                // only if absent

// The pattern nearly every cache use actually is
cache.remember("settings", Some(ttl), || async { load(&database).await }).await?;
cache.remember_forever("countries", || async { load_countries().await }).await?;
```

Bytes rather than strings, because the interesting things to cache — a
serialised session, a rendered page — are not all text, and forcing them through
UTF-8 would mean base64 on top of an already-encoded value.

`touch` extends a key's expiry without rewriting its value. Redis does it with
one `PEXPIRE` and memory in place (`touches_in_place()` is `true`); a store that
cannot falls back to reading the value and writing it back, which is two round
trips and can restore a key another process deleted in between.

An **unparseable** cached value reads as a miss rather than an error. A deploy
that changes a cached shape should make the caller recompute, not poison every
request until the key expires.

### `remember`

```rust
let settings: Settings = cache
    .remember("settings", Some(Duration::from_secs(300)), || async {
        load_settings(&database).await
    })
    .await?;
```

Three properties worth stating:

**A failure is never cached.** If the closure returns an error, the error is
returned and nothing is stored. Caching a failure for five minutes turns one
bad second into five bad minutes, and the request that would have succeeded
never gets to try.

**An unreachable cache is bypassed**, unless you say otherwise: see
[When the cache fails](#when-the-cache-fails).

**It is not a lock.** Ten simultaneous misses run the closure ten times and the
last write wins. That is the right trade for a cache: serialising them would
mean nine requests waiting on a tenth that might fail. When the computation is
expensive enough that a stampede matters, take a [lock](#atomic-locks) around
it explicitly.

`remember_forever` is the same thing with no expiry — for something that
changes only when the application says so, and which therefore needs a
`forget` somewhere or it is a leak with a nice name.

### When the cache fails

A cached read has somewhere else to get its answer, so what an outage does to it
is a choice. One setting makes it, for `remember`, `remember_forever`,
[`ModelCache`](#hot-rows-modelcache) and `QueryCache`:

```sh
CACHE_FAILURE_MODE=bypass   # the default
CACHE_FAILURE_MODE=halt
```

| | the store cannot be read | the store will not take the value |
|---|---|---|
| `bypass` | reported, and the closure runs | reported, and the value is returned |
| `halt` | the error is returned, and the closure does not run | the error is returned |

`bypass` makes an outage slow rather than broken. Choose `halt` when the source
could not take the traffic the cache absorbs. In code it is
`config.set(keys::CACHE_FAILURE_MODE, OnCacheFailure::Halt)`, or
`CacheManager::on_failure` on a manager you build yourself; the configuration,
when set, wins.

**It covers cached reads and nothing else.** `get`, `put`, `add` and the rest
return their error under either setting, so a lock, a session or a one-time code
kept in the cache fails as it always did. Redis used as something other than a
cache — [queues](queues.md), [broadcasting](broadcasting.md), the
[WebSocket](websockets.md) relay — never reads it: a failure there is something
not delivered, and it is an error.

An invalidation that fails is reported under both, because the write it follows
has already been made.

## Atomic locks

The cache is where Rainier puts distributed locks, because a lock is a key that
exactly one caller may create.

```rust
use rainier_framework::cache::LockManager;

let locks = app.resolve::<LockManager>()?;   // `app`: the Application

let outcome = locks
    .lock("reports:nightly", Duration::from_secs(600))
    .run(async {
        build_the_report().await
    })
    .await?;

match outcome {
    Some(report) => { /* we ran it */ }
    None => { /* somebody else is */ }
}
```

`Rainier::boot` binds one over whatever cache the application uses, so it is
already there.

### What makes it a lock

Three things, and leaving out any one produces something that looks like a lock
and is not.

**An atomic acquire.** `Cache::add` is "store only if absent", decided by the
store. A `has` then a `put` lets two processes both see the key absent and both
write. It is a **required** method on the port with no default, precisely so a
new driver cannot inherit a broken one:

| Driver | How |
|---|---|
| memory | inside the same mutex as the map |
| Redis | `SET key value NX PX ttl` |
| Memcached | the `add` command, atomic by definition |
| DynamoDB | `PutItem` with a condition on the key not existing |

**An owner token.** Every acquire mints a random one and stores it as the value.

**A TTL.** The holder can die. A lock with no expiry, taken by a process that is
then killed, is a task that never runs again until somebody deletes a key by
hand.

### Why release compares the token

`Cache::forget_if`, not `forget`. The bug it avoids is invisible until it is an
incident:

```text
t=0    A acquires `nightly`, ttl 60s          A holds it
t=61   A is still stalled — GC, a slow query, a suspended VM
t=61   the key expires                        nobody holds it
t=62   B acquires `nightly`                   B holds it
t=63   A finishes and releases
         with `forget`     A deletes B's lock. C can acquire while B still
                           runs. Two copies, then three.
         with `forget_if`  A's token no longer matches. Nothing happens.
```

It cannot make A's overrun safe — B is already running — but it stops one
overrun becoming an unbounded number.

Redis needs a Lua script for this; Memcached has no conditional delete at all,
so it is `gets` for the CAS token then a `cas` that expires the item
immediately; DynamoDB uses a condition expression.

### The guarantee, stated honestly

A **lease**, not a mutex. If a holder overruns its TTL, another process takes
the lock and both run. No TTL-based lock prevents that, including Redlock.

- Set the TTL comfortably longer than the work takes.
- `guard.extend(ttl)` from long work, so the TTL tracks progress rather than a
  guess made at the start. It returns `false` if the lock already moved on —
  early enough to abandon the work rather than finish it alongside a second
  copy.
- Where two runs would be genuinely wrong, make the work idempotent or fence it
  with a token the downstream system checks.

### The API

```rust
let lock = locks.lock("import", Duration::from_secs(300));

lock.run(work).await?;                       // Option<T> — None if contended
lock.acquire().await?;                       // Option<LockGuard>
lock.wait_for(Duration::from_secs(10))       // block rather than give up
    .acquire().await?;
lock.is_held().await?;                       // for a status page, not a decision
lock.force_release().await?;                 // an operator's escape hatch

guard.release().await?;                      // false = it had already moved on
guard.extend(Duration::from_secs(300)).await?;
guard.keep();                                // abandon without releasing
```

**The guard does not release on drop.** `Drop` cannot await, and the
alternatives are a blocking call that deadlocks a current-thread runtime or a
spawn needing a handle that may be shutting down. Prefer `run`, which cannot
forget; a dropped guard holds its lock until the TTL, which is late rather than
forever.

`wait_for` polls. That is deliberate: a pub/sub channel per lock name is a lot
of moving parts to shave a hundred milliseconds off a path that is contended by
definition and rare by definition.

### In a memory cache it is not a shared lock

```rust
locks.is_shared();                    // false over a MemoryCache
```

The framework asserts this for you where it matters: a schedule declaring
`on_one_server` over a per-process lock is logged at boot and refused by
`schedule:run` in production. See
[Scheduling](scheduling.md#the-framework-checks-this-for-you).

`is_shared()` asks the store rather than guessing from its name — [`Cache`]
answers for itself, defaulting to `true` because almost every implementation is
a server somewhere, and `MemoryCache` overrides it. A store implemented outside
this workspace that has not overridden it can be taken at its word with
`LockManager::declared_shared()`; nothing verifies the claim, so declaring it
about a per-process store disables the one check that would have caught it.

[`Cache`]: https://docs.rs/rainier-cache/latest/rainier_cache/cache/trait.Cache.html

### What uses them

| | |
|---|---|
| [`without_overlapping`](scheduling.md#without_overlapping) | one run of a scheduled task at a time |
| [`on_one_server`](scheduling.md#on_one_server) | one machine per occurrence |
| [`unique_id`](queues.md#unique-jobs) | one copy of a job pending at a time |

## Drivers

Selected by `CACHE_DRIVER`, which is a
[`CacheDriver`](configuration.md#settings-closed-sets-of-values) and not a
string — `CACHE_DRIVER=redys` fails the boot rather than caching in-process
until somebody notices.

| `CacheDriver` | Feature | Shared | Can lock | Notes |
|---|---|---|---|---|
| `Memory` | — | no | no | development, and anything genuinely per-process |
| `Redis` | `redis` | yes | yes | |
| `RedisCluster` | `redis-cluster` | yes, sharded | yes | |
| `Memcached` | `memcached` | yes | yes | get, set, counters; not much else |
| `DynamoDb` | `dynamodb` | yes | yes | TTL does the expiry; no server to run |
| `Kv` | `cloudflare-kv` | yes | **no** | [Workers KV](#cloudflare-workers-kv) — eventually consistent |

`is_shared()` is the question a production checklist is usually asking. A rate
limiter, a lock, or a cached authorisation decision needs it to be true; a
memoised computation does not.

### Shared and lock-capable are different questions

`Kv` is the row that makes the distinction necessary. Workers KV is visible to
every replica on earth — as shared as a store gets — and has **no
compare-and-set at all**. So two callers both "win" the `add` a lock is built
from, and both believe they hold it.

`supports_atomic_add()` is the second question, and
[`LockManager::is_shared`](#atomic-locks) requires both. That is what makes the
scheduler's boot check refuse a KV-backed lock rather than trusting an operator
to have read the driver's documentation.

```rust
let driver = config.setting(keys::CACHE_DRIVER)?;
if !driver.is_shared() {
    tracing::warn!("rate limits are per-process on the {driver} cache");
}
```

`driver.feature()` names the cargo feature each one needs, which is what lets
the "not built with that" error say which line to add to `Cargo.toml`.

```toml
# Cargo.toml, [dependencies]
rainier-framework = { git = "…", features = ["sea-orm-executor", "redis"] }
```

All off by default, so an application compiles only the clients it uses.

```mermaid
flowchart TD
    subgraph app [Your application]
        C["Cache port"]
    end

    subgraph adapters [rainier-cache]
        M[MemoryCache]
        R[RedisCache]
        MC[MemcachedCache]
        P[PrefixedCache]
    end

    subgraph transport [rainier-drivers]
        RC[RedisConnector]
        MCC[MemcachedConnector]
    end

    C --> M
    C --> R
    C --> MC
    C --> P
    R --> RC
    MC --> MCC
    RC --> RS[(Redis)]
    RC --> CL[(Redis Cluster)]
    MCC --> MS[(Memcached)]

    Q["rainier-queue"] -.->|the same connector| RC

    style RC fill:#535,stroke:#a8a,color:#fff
```

The **transports live in `rainier-drivers`**, not in the cache crate. Redis is
wanted by the queue and the broadcaster too, so the client, the URL parsing and
the timeout handling are written once and each of them builds on it.

What is deliberately *not* shared is the connection. A cache store and a queue
connection each declare their own URL, their own timeouts and their own
reconnection, even on the same server — and a `redis` queue connection naming
the cache's store is refused rather than resolved. Sharing is what makes one of
them quietly inherit the other's settings, and in this particular pair it is
worse than that: they would share a database index, so flushing the cache would
empty the whole index and take every job waiting in it. Give the queue its own
index in its own URL.

```rust
use rainier_framework::drivers::{RedisConnector, RedisSettings};

// The settings a store or a connection declares end up here.
let connector = RedisConnector::open_with(
    "redis://127.0.0.1:6379/0",
    RedisSettings::new()
        .connect_timeout(Duration::from_millis(2000))
        .response_timeout(Duration::from_millis(250))
        .command_deadline(Duration::from_millis(1000)),
)?;
```

**Set a command deadline on a cluster.** `response_timeout` is the client's,
per reply on one socket. `command_deadline` is Rainier's, around a whole call:
the open, the client's own retries, and the time a command waits behind the
cluster client's slot refresh. That refresh holds a lock every command queues
on, and it asks a node it already knows for the topology. A node that hung
without closing its sockets never answers, so without a deadline the refresh
and everything behind it wait as long as the socket does. A call that outruns
the deadline drops its connection, and so does a connection error or, on a
cluster, `CLUSTERDOWN` or `MASTERDOWN`. The next call opens a fresh connection,
with a slot map read fresh from the seeds. That is what a restart used to do,
and how identity stayed wedged on 2026-11-30 until somebody restarted it.
`RedisClient::connect`, and so `RedisCache::connect`, do this unless the
connector opted out with `without_reconnect()`.

## Cloudflare Workers KV

In `.env`, for an application built for a Cloudflare Worker:

```env
CACHE_DRIVER=kv
```

The edge key-value store, behind the `cloudflare-kv` feature. It compiles for
`wasm32`, which is the target it exists for.

**Read-heavy and eventually consistent.** Those two words are the design, not a
caveat: a write is visible at the edge that made it almost immediately and
everywhere else within roughly a minute.

| Not this | Because |
|---|---|
| [locks](#atomic-locks) | no compare-and-set, so two callers both win |
| `on_one_server` / `without_overlapping` | the same, one layer up |
| a credential rate limiter | a counter that propagates in a minute counts nothing useful in a minute |
| a sliding-expiry session | every read would rewrite, and rewriting is what KV is worst at |

What it is good at: a configuration blob, a feature-flag set, a rendered
fragment, a public key set — read constantly, written rarely, and harmless to
serve one version late.

Three things it does differently, all of them documented rather than hidden:

- **`add` is not atomic.** It is a read-then-write. Left in because `add` is
  also how a cache says "only if absent" for entirely benign things, and
  refusing those would make the driver unusable for what it *is* right for.
  `supports_atomic_add()` reports `false`, which is what stops it backing a
  lock.
- **`flush` reports that it cannot.** KV has no flush; a cache that said it
  cleared itself and did not would be worse than one that says no.
- **A TTL under 60 seconds is raised to it**, because that is Cloudflare's
  floor and a caller could not have known.

The transport is a trait — `KvTransport` — so the binding inside a Worker and
the REST API outside one are the same driver.

## Redis

```rust
use rainier_framework::cache::RedisCache;
use rainier_framework::drivers::RedisConnector;

// One server.
let cache = RedisCache::connect(RedisConnector::open("redis://127.0.0.1/")?).await?;

// A sharded cluster: every seed, and the client discovers the rest.
let cache = RedisCache::connect(RedisConnector::open_cluster([
    "redis://10.0.0.1:6379",
    "redis://10.0.0.2:6379",
    "redis://10.0.0.3:6379",
])?).await?;
```

Nothing downstream changes between those. Every command the cache issues touches
**exactly one key**, which is what makes it cluster-safe — a multi-key command
would need its keys in the same slot.

Give a cluster more than one seed, or a single dead node makes the whole cluster
unreachable.

Connect **once** and share the result. The connection multiplexes, so concurrent
commands share one socket per node; connecting per operation will exhaust the
server's connection limit under load.

### Your Redis, for commands the cache does not wrap

Counters, HyperLogLogs, sets, Lua — an application that wants them should use
the Redis its cache already names rather than composing a second URL that can
drift from it. `StoreConfig::shared_redis()` (or `RedisStore::shared()` /
`RedisClusterStore::shared()`) gives a `SharedRedis` to that server or cluster:

Where `store_config` is the `StoreConfig` of the store you declared under
[More than one store](#more-than-one-store):

```rust
use rainier_framework::drivers::{redis_client as redis, RedisScript, SharedRedis};

let redis: SharedRedis = store_config.shared_redis().expect("a Redis store")?;
let mut incr = redis::cmd("HINCRBY");
incr.arg("{stats:7}:today").arg("views").arg(1);
redis.run(&incr).await?;
```

`SharedRedis` opens lazily and is cheap to clone. A command that fails
**because of the connection** — I/O, a refused or dropped socket, a timeout, an
unreachable cluster node — drops it, and the next call opens a fresh one; a
failed open backs off (five seconds by default) instead of dialling on every
call. A command the server merely refused keeps the connection. It does not
apply the cache's key prefix: name your keys so they cannot collide.

On a cluster a Lua script runs on one node, so every key it touches must be
declared in `KEYS` and share a hash slot — and neither mistake shows on the
single server tests run against. `RedisScript` computes each key's slot on the
client (`hash_slot`, the cluster's own CRC16 with `{hash tags}`) and refuses a
call whose keys disagree, on any server; it then runs by `EVALSHA`, sending the
source only when the server has not seen it:

```rust
static BUMP: LazyLock<RedisScript> = LazyLock::new(|| RedisScript::new(
    "redis.call('HINCRBY', KEYS[1], ARGV[1], 1) return redis.call('EXPIRE', KEYS[1], ARGV[2])",
));
let _: i64 = redis.eval(&BUMP, &["{stats:7}:today"], &["views", "3600"]).await?;
```

## Hot rows: `ModelCache`

`ModelCache<M>` keeps the rows of one model that are being read often, and only
those, in the application's cache, and drops each the moment it is written. Here `db`
is the `Database`, `repo` a [repository](repositories.md) of `Post`, `users` a
second `ModelCache<User>` built the same way, and `load` your own function that
fetches a user by name:

```rust
use rainier_framework::model_cache::ModelCache;

let posts: ModelCache<Post> = ModelCache::new(Cache::instance().store(), &db);
let post = posts.get(&id.to_string(), || async { repo.find(id.into()).await }).await?;
// by another column, through a checked index:
let user = users
    .get_by("username", &name, |u| u.id.to_string(), |u| u.username == name, || load(&name))
    .await?;
```

- **Hot only.** Each process counts reads per key over a window (default: 3
  reads in 10 s, this window or the last). A cold key costs nothing beyond its
  database read; a hot one is one cache `GET`.
- **Invalidated by the write.** It subscribes through `Database::on_change`, so
  every builder and `repo` write — including bulk updates and counter
  increments — reaches it, before the write returns. A write that names its rows
  tombstones them for a few seconds, so a reader that loaded the old row just
  before cannot put it back (repopulation is an atomic set-if-absent). A write
  that does not name them advances the table's generation, retiring every
  cached row; other replicas see it within a second.
- **A TTL as the backstop** (five minutes) for SQL written as a string, which
  nothing hears.
- **Never fails a read**, by default. An unreachable cache, or an entry that
  does not decode, is a miss. [`CACHE_FAILURE_MODE=halt`](#when-the-cache-fails)
  makes the unreachable one an error.

Use a shared store (Redis) in production: the tombstones and generation are
what every replica agrees on. `ModelCacheConfig` sets the threshold, window and
lifetimes; `stats()` counts hits, misses and invalidations.

## Computed results: `QueryCache`

`ModelCache` caches rows in the shared store. `QueryCache` caches what a request
**computes from** rows — a lookup table a form needs, an aggregate a dashboard
shows, the few ids currently in some state — and keeps the value itself **in
this process**. A hit is a hash lookup and an `Arc` clone: no network round
trip and nothing to decode, which is what makes it worth having when a single
query costs more than the rest of the request.

```rust
use rainier_framework::query_cache::QueryCache;

// Once, at boot, in every process that writes these tables — web, worker,
// scheduler.
let results = QueryCache::new(&db, Some(Cache::instance().store().clone()))
    .watching(&["genders", "reports"]);

let genders: Arc<Vec<Gender>> = results
    .remember("genders:all", &["genders"], Duration::from_secs(3600), || async {
        genders_repo.all().await
    })
    .await?;
```

- **Invalidated by the write, on every replica.** Each entry is stamped with the
  generation of every table it names, taken *before* the load reads anything. A
  builder or `repo` write to one of those tables advances its generation through
  `Database::on_change` before the write returns, so the writing process's next
  read misses; it also advances a counter in the shared store, which every other
  process reads back at most `generation_refresh` later (one second by default),
  in the background. A load that races a write is stamped behind it and never
  served again.
- **Name the tables at boot with `watching`.** A process only announces writes to
  tables it knows are read. A fresh replica, or a queue worker that never serves
  the cached read, would otherwise write without telling anyone.
- **The TTL is a backstop**, for SQL written as a string (call
  `results.invalidate("table")` after one) and for results that change with the
  clock rather than with a write.
- **Bounded.** At most `capacity` entries (10,000 by default) per process; the
  oldest go first. Concurrent misses of one key load once.
- **What belongs in it:** results that are the same for every viewer and stay
  small however large the tables grow. Never a whole growing table, and never
  something filtered by who is asking. A table written on every request (a view
  counter) is a poor dependency: each write retires everything read from it and
  costs a round trip to the shared store.
- **Never fails a read.** A shared store that cannot be reached is reported as a
  `CacheFailed` with store `query_cache`; the writing process stays correct and
  the others fall back to the TTL until it answers.

### Atomic add, for locks

```rust
cache.add_atomic("lock", b"mine", Some(Duration::from_secs(5))).await?;
```

`SET NX`, so exactly one caller wins. **`CacheExt::add`'s default is not
atomic** — it is a `has` then a `put`, and two callers can both succeed. Do not
build a lock on it. `MemcachedCache::add_atomic` is the equivalent there.

## Memcached

```rust
use rainier_framework::cache::MemcachedCache;
use rainier_framework::drivers::MemcachedConnector;

let cache = MemcachedCache::new(MemcachedConnector::open("127.0.0.1:11211"));
```

Simpler than Redis and correspondingly more limited: keys capped at 250 bytes,
values at 1 MiB by default, **unsigned counters that saturate at zero**, and no
way to enumerate or delete by prefix.

Three behaviours Rainier surfaces rather than hides:

- A key with a space or control character is **refused before it is sent**. In
  the text protocol it would terminate the command and corrupt the connection,
  so the next borrower would read one key's value for another.
- A TTL over 30 days is **clamped**. Past that, Memcached reads the field as an
  absolute Unix timestamp, so an unclamped 40-day TTL means "expired in 1970".
- A sub-second TTL becomes **one second**, not zero — zero means "never expire",
  which is the opposite of what was asked.

The client is Rainier's own rather than a dependency: the obvious crate does not
compile on Windows, and six commands of a text protocol is cheaper to carry than
a portability problem.

## Rate-limit counters

The [throttle](middleware.md#throttlerequests) keeps its windows here, the same
way locks do:

```rust
// `cache` here is the CacheManager, not a single store.
let limits = CacheRateLimiter::new(Arc::clone(cache.store()));
```

Bound at boot as `RateLimits`, so `limits::shared(..)` on a route reaches it
and a deployment moves every limiter at once by changing `CACHE_DRIVER`.

It is a **port** rather than a direct dependency: `RateLimitStore` lives in
`rainier-middleware`, and this implements it. A throttle needs *a shared
counter*, not *the cache* — which lets a deployment put its limits in a
dedicated rate-limit service or a table with a unique index, and keeps
`rainier-middleware` depending on `rainier-http` and nothing else, which is
what lets it compile for a Worker.

Two keys per limiter: the counter, and when its window ends. The second exists
so `Retry-After` can say something true — the cache port cannot report a key's
remaining TTL, and telling somebody one second from the reset to come back in
a minute is a real cost paid by the person who mistyped their password.

The window is anchored to its **first** hit: `add` opens it, `increment`
counts, and neither extends it. A caller cannot hold the door open by
continuing to knock.

## Namespacing a shared cache

Two applications caching `user:1` on one Redis database read each other's
values, and the symptom is a user seeing another application's data.

With `redis` a `RedisCache` connected as under [Redis](#redis):

```rust
use rainier_framework::cache::PrefixedCache;

let shared: Arc<dyn Cache> = Arc::new(redis);
let billing = PrefixedCache::new(Arc::clone(&shared), "billing");
let catalogue = PrefixedCache::new(shared, "catalogue");
```

**`flush` on a prefixed cache refuses** rather than delegating. No backend can
delete by prefix portably — Redis needs a `SCAN` loop, Memcached cannot do it at
all — and delegating would empty the whole server, including the other
application's keys and anybody's sessions. Which is exactly what wrapping it was
meant to prevent.

## What not to cache in memory

`MemoryCache` is per-process, so anything cached **for correctness** rather than
for speed is wrong in it:

| | In a memory cache |
|---|---|
| a rendered page | fine — just a slower miss elsewhere |
| a rate-limit counter | **broken** — the limit is `N × limit` across `N` instances |
| a lock | **not a lock** |
| a session | see [Sessions](sessions.md#drivers) |

## Configuring it

In `.env` or the process environment — one `CACHE_DRIVER` line, and the URL
its driver needs. The Redis and Memcached drivers each need their cargo
feature, as [above](#drivers):

```env
CACHE_DRIVER=memory
CACHE_DRIVER=redis
CACHE_DRIVER=redis-cluster
CACHE_DRIVER=memcached

REDIS_URL=redis://127.0.0.1:6379/
MEMCACHED_URL=127.0.0.1:11211
```

That declares **one** store, named after its driver, and the framework builds it
at boot. Leave `CACHE_DRIVER` unset and the in-process store is what you get,
which is right for a test and for single-process development.

A driver whose cargo feature is not enabled **fails the boot**, naming the
feature to add. It used to warn and use memory anyway, and that was the failure
it was warning about: `CACHE_DRIVER=redis` produced an unshared cache, so locks
were not locks and a rate limit counted to `N ×` its limit across `N` replicas —
with one line in a log nobody reads at boot. A cache is the one dependency an
application should be able to *lose*; silently getting a different one is not
the same thing.

### More than one store

One `CACHE_DRIVER` is one backend. Two — a shared Redis and a per-process
scratch store — are a **section**: a `default` naming one entry, and each entry
naming its own driver and settings. Declared in boot code:

```rust
use rainier_framework::cache::{StoreConfig, Stores};

let stores = Stores::new("shared")
    .with("shared", StoreConfig::redis("redis://cache.internal:6379/1"))
    .with("scratch", StoreConfig::memory());
```

which is the same shape from the [configuration tree](configuration.md#the-config-repository),
under `cache.stores`:

```json
{
  "cache": {
    "stores": {
      "default": "shared",
      "stores": {
        "shared":  { "driver": "redis", "url": "redis://cache.internal:6379/1",
                     "response_timeout_ms": 250, "reconnect": true },
        "scratch": { "driver": "memory" }
      }
    }
  }
}
```

Each store is built from **its own** declaration. There is no shared connector
to inherit: the version of this that built them from one produced a second store
with the right *name* pointed at the wrong server, and that failure is quiet in
the way a cache's failures always are. Everything downstream of a cache treats
absence as normal — a miss is not an error — so a store on the wrong server is
not an outage, it is a permanent miss that reads as a slow application. When
what was cached was a rate-limit counter or a lock, it is not slow, it is wrong.

`CACHE_DRIVER` and a `cache.stores` section each name the default store, so
setting both fails the boot rather than resolving by precedence — the same rule
as [`DATABASE_URL` and a `databases` section](database.md#never-both).

### What a `redis` store waits for, and why it has no pool

**The Redis connection multiplexes.** One socket carries every concurrent
command and the client matches each reply to the request that asked for it, so a
pool on top would open more sockets without moving more commands. There is
nothing to size, and `max_connections` on a `redis` store is refused by name
rather than accepted and ignored.

What that shape of connection honours instead is three settings, and on a cache
they matter more than anywhere else, because the cache is on the hot path of
nearly every request:

| Setting | What it bounds | What goes wrong without it |
|---|---|---|
| `connect_timeout_ms` | opening the socket, handshake included | a process booting against a route that goes nowhere waits minutes before saying anything |
| `response_timeout_ms` | one command waiting for its reply | a server that accepted the command and went quiet stalls every request that touches a session, a cached value or a rate limit — all at once, and the symptom names nothing |
| `reconnect` | nothing — it *recovers* | **the important one**: a multiplexed connection does not re-open itself, so one socket dropped by an idle proxy breaks the cache for the life of the process |

Milliseconds, and named so: a command's budget on the hot path cannot be written
in whole seconds, where the only values available are `0` — which would fail
everything — and `1`, already longer than a request can afford to wait for a
cache read.

All three are **off unless declared**, so a section that says nothing behaves as
it did before they existed, including the store that does not reconnect. That is
why `reconnect` is the one to reach for first.

**Memcached does pool, and says so.** The contrast is what makes the Redis
answer a design rather than a gap: a Memcached connection has no request ids, so
replies are matched to requests by order and one connection serves one command
at a time. A `memcached` store therefore takes a `pool_size` and a `redis` store
does not — the difference is in the protocols, not in how finished the two are.

### What a declaration refuses

Each of these would give a working-looking store reading or writing somewhere
other than the one intended, so each is a boot failure:

| Declaration | Why |
|---|---|
| no `driver` | an assumed driver is a store pointed at whatever the default happens to be |
| `url` on a `memory` store | somebody believes this cache is shared between processes; it is not |
| `max_connections` and the rest of the pool fields | no store here has a pool of that shape — see above |
| `pool_size` on anything but `memcached` | only Memcached has a pool to size |
| `key` without `secret` | falls back to the ambient chain, and reads a **different account's** table |
| `key` and `secret` with no `region` | a signed request has to name one, and a guess is a wrong one |
| `reconnect_attempts` without `reconnect` | reads as reconnection being on and behaves as it being off |
| `default` naming an undeclared store | the fallback would be silent, and the wrong store |

One driver is built from something no configuration file can hold: `kv` needs a
`KvTransport`, which is a binding inside a Worker and an API client outside one.
It arrives through `CacheResources` rather than through the config tree.

## Events

Every call on a store the `CacheManager` holds publishes a `CacheOperation`
on the [event bus](events.md), whether or not the `telemetry` feature is on.
Its kind is the span name — `cache.get`, `cache.put`, `cache.forget`,
`cache.flush`, `cache.has`, `cache.increment`, `cache.touch`, `cache.add`,
`cache.forget_if` — and it carries the span's fields under the same names:
`otel.name` (`cache get`), `cache.operation`, `cache.store` (the driver),
`cache.name` (the store's declared name — `default` for a manager built
without `Stores`), `cache.keyspace` (the key's group, below), `cache.hit`
where the call has one, and `otel.status_code`/`error.type` on a
failure; plus its duration.

Unlike the span it also carries `cache.key`, for a subscriber in the process
to show. A key is often an identifier (`session:{id}`), so a subscriber that
ships activities elsewhere should drop it; [Lookout](lookout.md) shows it only
with `capture.cache_keys` on. The value is never carried. The health probe
publishes nothing.

The manager applies one wrapper to every store, and that wrapper is both the
span and the event. Without the `telemetry` feature and with nothing
subscribed, a call asks the bus once and runs the store's own future — no
clock read, no allocation.

## Every cache, by name: the inventory

An application usually has more than one cache, each for a purpose of its
own — the shared store, a store for sessions, in-process caches of computed
results or hot rows. `rainier_cache::inventory` lists every one that is alive
in the process, by name, so a dashboard ([Lookout](lookout.md#caches)) can
show them apart:

- every store a `CacheManager` holds registers itself under its declared
  name (`Stores::build` names the default after its declaration;
  `CacheManager::named(name, store)` does it by hand);
- a `QueryCache` registers as `query_cache` until named —
  `QueryCache::new(&db, shared).named("results", "Lists every viewer shares")`;
- a `ModelCache` registers as `model:{table}`;
- a cache of the application's own registers a `CacheGauge` — any
  `Fn() -> CacheSnapshot` will do:

```rust
use std::sync::Arc;
use rainier_cache::inventory::{self, CacheGauge, CacheSnapshot};

let gauge: Arc<dyn CacheGauge> = Arc::new(move || {
    CacheSnapshot::new("thumbnails", "lru")
        .driver("in-process")
        .purpose(Some("Decoded thumbnails, newest first"))
        .size(Some(lru.len() as u64), Some(lru.cap() as u64))
        .counter("hits", lru.hits())
        .counter("misses", lru.misses())
        .counter("evictions", lru.evictions())
});
inventory::register("thumbnails", &gauge); // held weakly: keep `gauge` alive
```

A snapshot says what the cache knows: its kind and driver, whether it is
shared between processes, a sentence on its purpose, its entries against its
capacity (`Cache::entry_count` — the memory store answers it, a server does
not), and **cumulative** counters a reader takes differences of. It is asked
every few seconds, from a reader's task: keep it to a few atomic loads.

### Key groups

What one store holds for different purposes is told apart by the key's
group: `inventory::keyspace` is the part before the key's first `:` (or `/`),
when that part is a name — `session` in `session:Zx81`, `post` in `post:42` —
and `None` when it looks like an identifier (it starts with a digit, holds
more than three, or anything but letters, digits, `_`, `-`, `.`), so a group
can be shipped where a key may not. Namespace keys by purpose
(`{purpose}:{id}`) and the groups follow.

## Testing

```rust
use rainier_framework::cache::MemoryCache;

let cache = MemoryCache::new();
```

No server and no configuration. `MemoryCache` also has `purge()` and `len()` for
asserting on expiry, which the network drivers cannot offer.

The Redis and Memcached tests in the framework are `#[ignore]`d and need a live
server; from a checkout of this repository, with the server listening on its default port on `127.0.0.1`:

```sh
cargo test -p rainier-cache --features redis -- --ignored
```

The Memcached **protocol** is tested against a stub server rather than a live
one, including the case that matters — a value containing `CRLF`, which a
line-based reader would truncate.
