//! Caches: every cache in the service, by name, with its traffic, hit rate,
//! latency, key groups and size — what `/api/caches` serves.
//!
//! A service usually has several caches, each for a purpose of its own: the
//! shared store, a second store for sessions, in-process caches of computed
//! results or hot rows. One hit rate averaged over them describes none, so
//! everything here is **per cache**, by the name it was declared with.
//!
//! # Two sources, both counted whatever was kept
//!
//! - **Every operation on a store** a `CacheManager` holds is heard on the
//!   bus ([`CacheOperation`](rainier_cache::CacheOperation)) and counted by
//!   the [`CacheMeter`] — inside a request or job, sampled out or kept, or in
//!   a background task outside every unit of work. (A batch's waterfall still
//!   shows only the operations of kept batches, as entries.)
//! - **Every cache in the [inventory](rainier_cache::inventory)** — stores,
//!   the framework's in-process caches, an application's own — is sampled
//!   every [`SAMPLE_EVERY`]: the growth of its counters since the last
//!   sample, and how many entries it holds.
//!
//! Both are written as rollup rows, beside the request facets, so every store
//! keeps and prunes them with the rest:
//!
//! | Type | Key | Count | `sum_us` / `max_us` |
//! |---|---|---|---|
//! | `cache_facet` | `{cache} {operation} {outcome} {group}` | operations | durations (none for a sampled counter) |
//! | `cache_gauge` | `entries {cache}` / `capacity {cache}` | samples | the value summed / the largest |
//! | `cache_gauge` | `info\t{cache}\t{kind}\t{driver}\t{shared}\t{purpose}` | samples | — |
//!
//! The outcome is `hit`, `miss`, `ok` (an operation with no hit to speak of —
//! a put, a forget) or `error`. The group is the key's group
//! ([`keyspace`](rainier_cache::inventory::keyspace)), `-` without one, and
//! `(other)` past [`MAX_KEYSPACES`] distinct groups in one cache. A sampled
//! counter `hits` / `misses` counts as a `get` that hit / missed; any other
//! counter (`evictions`, `invalidations`, …) as an operation of its name.
//!
//! A gauge's value is per process: with several replicas writing one store,
//! `entries` reads as the mean over the replicas' samples, and its max as the
//! fullest one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rainier_events::{Activity, Value as FieldValue};
use serde_json::{json, Value};

use crate::aggregate::{self, add_histogram, percentile, Histogram, PERIODS};
use crate::entry::{Aggregate, EntryType};
use crate::facets::round;

/// How often the inventory is sampled.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(10);

/// The most distinct key groups counted per cache; the rest are `(other)`.
pub const MAX_KEYSPACES: usize = 64;

/// A facet key's group when the key had none.
pub const NO_KEYSPACE: &str = "-";

/// A facet key's group past [`MAX_KEYSPACES`].
pub const OTHER_KEYSPACE: &str = "(other)";

/// The operations whose hits and misses make a hit rate: reads.
pub const READS: &[&str] = &["get", "has"];

type BucketKey = (DateTime<Utc>, u32, EntryType, String);

/// Counts cache operations and samples the inventory, until the writer takes
/// the rows. One per Lookout.
#[derive(Default)]
pub struct CacheMeter {
    rows: Mutex<BTreeMap<BucketKey, Aggregate>>,
    /// Groups seen per cache, for [`MAX_KEYSPACES`].
    groups: Mutex<HashMap<String, HashSet<String>>>,
    sampled: Mutex<Sampled>,
}

#[derive(Default)]
struct Sampled {
    at: Option<Instant>,
    /// (cache, counter) → its value at the last sample.
    last: HashMap<(String, String), u64>,
}

/// A cache's name as one word of a facet key.
#[must_use]
pub fn word(name: &str) -> String {
    let word: String = name
        .chars()
        .take(64)
        .map(|c| if c.is_whitespace() || c.is_control() { '_' } else { c })
        .collect();
    if word.is_empty() {
        "(unnamed)".into()
    } else {
        word
    }
}

/// A `cache_facet` key.
#[must_use]
pub fn facet_key(cache: &str, operation: &str, outcome: &str, keyspace: &str) -> String {
    format!("{} {} {outcome} {keyspace}", word(cache), word(operation))
}

/// A `cache_facet` key, read back: (cache, operation, outcome, group).
#[must_use]
pub fn parse_facet_key(key: &str) -> Option<(&str, &str, &str, &str)> {
    let mut parts = key.splitn(4, ' ');
    Some((parts.next()?, parts.next()?, parts.next()?, parts.next()?))
}

/// What a cache's `info` gauge row says about it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    /// `store`, `query_cache`, `model_cache`, …
    pub kind: String,
    /// `memory`, `redis`, `in-process`, …
    pub driver: Option<String>,
    /// Whether every process sees the same entries.
    pub shared: bool,
    /// What it is for.
    pub purpose: Option<String>,
}

fn info_key(snapshot: &rainier_cache::inventory::CacheSnapshot) -> String {
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ").chars().take(300).collect::<String>();
    format!(
        "info\t{}\t{}\t{}\t{}\t{}",
        word(&snapshot.name),
        clean(&snapshot.kind),
        clean(snapshot.driver.as_deref().unwrap_or("")),
        snapshot.shared,
        clean(snapshot.purpose.as_deref().unwrap_or("")),
    )
}

/// An `info` gauge key, read back: (cache, what it says).
pub fn parse_info_key(key: &str) -> Option<(&str, Info)> {
    let mut parts = key.split('\t');
    if parts.next()? != "info" {
        return None;
    }
    let name = parts.next()?;
    let kind = parts.next()?.to_string();
    let driver = parts.next().filter(|d| !d.is_empty()).map(str::to_string);
    let shared = parts.next() == Some("true");
    let purpose = parts.next().filter(|p| !p.is_empty()).map(str::to_string);
    Some((name, Info { kind, driver, shared, purpose }))
}

impl CacheMeter {
    /// A meter with nothing counted.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// One `cache.*` activity heard on the bus.
    pub fn hear(&self, activity: &dyn Activity, at: DateTime<Utc>) {
        let fields = activity.collect_fields();
        let text = |name: &str| fields.get(name).and_then(FieldValue::as_str);
        let operation = text("cache.operation").map_or_else(
            || activity.kind().trim_start_matches("cache.").to_string(),
            str::to_string,
        );
        // Named stores say their name; a store from before names, its driver.
        let cache = text("cache.name").or_else(|| text("cache.store")).unwrap_or("(unnamed)");
        let outcome = if activity.failed() {
            "error"
        } else {
            match fields.get("cache.hit") {
                Some(FieldValue::Bool(true)) => "hit",
                Some(FieldValue::Bool(false)) => "miss",
                _ => "ok",
            }
        };
        let group = self.group(cache, text("cache.keyspace"));
        let us = activity.duration().map(|d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
        self.add(at, EntryType::CacheFacet, facet_key(cache, &operation, outcome, &group), 1, us);
    }

    /// The group a facet is filed under: the key's, until the cache has
    /// [`MAX_KEYSPACES`] of them.
    fn group(&self, cache: &str, keyspace: Option<&str>) -> String {
        let Some(keyspace) = keyspace.filter(|k| !k.is_empty()) else {
            return NO_KEYSPACE.to_string();
        };
        let mut groups = self.groups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let seen = groups.entry(cache.to_string()).or_default();
        if seen.contains(keyspace) {
            return word(keyspace);
        }
        if seen.len() >= MAX_KEYSPACES {
            return OTHER_KEYSPACE.to_string();
        }
        seen.insert(keyspace.to_string());
        word(keyspace)
    }

    /// Add `count` to the row `key` of every period's bucket holding `at`:
    /// with a duration, `count` operations that took `us` each; without,
    /// `count` counted, untimed.
    fn add(
        &self,
        at: DateTime<Utc>,
        entry_type: EntryType,
        key: String,
        count: u64,
        us: Option<u64>,
    ) {
        self.add_value(at, entry_type, key, count, us.map(|us| (us, true)));
    }

    /// As [`add`](Self::add), with `value`: `(amount, timed)` — a timed
    /// amount goes in the histogram, an untimed one (a gauge) only in the
    /// sum and max.
    fn add_value(
        &self,
        at: DateTime<Utc>,
        entry_type: EntryType,
        key: String,
        count: u64,
        value: Option<(u64, bool)>,
    ) {
        let mut rows = self.rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for &period_s in PERIODS {
            let bucket_start = aggregate::bucket_start(at, period_s);
            let row = rows.entry((bucket_start, period_s, entry_type, key.clone())).or_insert_with(
                || Aggregate {
                    bucket_start,
                    period_s,
                    entry_type,
                    key: key.clone(),
                    count: 0,
                    sum_us: 0,
                    max_us: 0,
                    histogram: Histogram::new(),
                },
            );
            row.count += count;
            if let Some((amount, timed)) = value {
                row.sum_us =
                    row.sum_us.saturating_add(amount.saturating_mul(if timed { count } else { 1 }));
                row.max_us = row.max_us.max(amount);
                if timed {
                    *row.histogram.entry(aggregate::slot(amount)).or_insert(0) += count;
                }
            }
        }
    }

    /// Sample the inventory now: each cache's counters' growth since the
    /// last sample, its size, and what it is.
    pub fn sample(&self, at: DateTime<Utc>) {
        let snapshots = rainier_cache::inventory::snapshot();
        let mut deltas = Vec::new();
        {
            let mut sampled =
                self.sampled.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sampled.at = Some(Instant::now());
            for snapshot in &snapshots {
                for (counter, &value) in &snapshot.counters {
                    let slot = (snapshot.name.clone(), counter.clone());
                    let before = sampled.last.insert(slot, value).unwrap_or(0);
                    // A counter that went down is a cache built again under
                    // the same name: everything it holds is new.
                    let grew = if value >= before { value - before } else { value };
                    if grew > 0 {
                        deltas.push((snapshot.name.clone(), counter.clone(), grew));
                    }
                }
            }
        }
        for (cache, counter, grew) in deltas {
            let (operation, outcome) = match counter.as_str() {
                "hits" => ("get", "hit"),
                "misses" => ("get", "miss"),
                other => (other, "ok"),
            };
            self.add(
                at,
                EntryType::CacheFacet,
                facet_key(&cache, operation, outcome, NO_KEYSPACE),
                grew,
                None,
            );
        }
        for snapshot in &snapshots {
            let name = word(&snapshot.name);
            self.add_value(at, EntryType::CacheGauge, info_key(snapshot), 1, None);
            if let Some(entries) = snapshot.entries {
                self.add_value(
                    at,
                    EntryType::CacheGauge,
                    format!("entries {name}"),
                    1,
                    Some((entries, false)),
                );
            }
            if let Some(capacity) = snapshot.capacity {
                self.add_value(
                    at,
                    EntryType::CacheGauge,
                    format!("capacity {name}"),
                    1,
                    Some((capacity, false)),
                );
            }
        }
    }

    /// Everything counted since the last call, as rows — sampling the
    /// inventory first when [`SAMPLE_EVERY`] has passed, or when `force`.
    pub fn take(&self, now: DateTime<Utc>, force: bool) -> Vec<Aggregate> {
        let due = {
            let sampled = self.sampled.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sampled.at.is_none_or(|at| at.elapsed() >= SAMPLE_EVERY)
        };
        if due || force {
            self.sample(now);
        }
        let rows = std::mem::take(
            &mut *self.rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        rows.into_values().collect()
    }
}

/// Operations added up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheTotals {
    /// Operations.
    pub count: u64,
    /// Reads that found the key.
    pub hits: u64,
    /// Reads that did not.
    pub misses: u64,
    /// Operations that failed.
    pub errors: u64,
    /// The slowest timed one, in microseconds.
    pub max_us: u64,
    /// The timed ones' durations.
    pub histogram: Histogram,
}

impl CacheTotals {
    /// Add one facet row.
    pub fn add(&mut self, row: &Aggregate, operation: &str, outcome: &str) {
        self.count += row.count;
        let read = READS.contains(&operation);
        match outcome {
            "hit" if read => self.hits += row.count,
            "miss" if read => self.misses += row.count,
            "error" => self.errors += row.count,
            _ => {}
        }
        self.max_us = self.max_us.max(row.max_us);
        add_histogram(&mut self.histogram, &row.histogram);
    }

    /// Hits over reads, `None` without reads.
    #[must_use]
    pub fn hit_rate(&self) -> Option<f64> {
        let reads = self.hits + self.misses;
        (reads > 0).then_some(self.hits as f64 / reads as f64)
    }

    /// As JSON.
    #[must_use]
    pub fn json(&self, minutes: f64) -> Value {
        json!({
            "count": self.count,
            "per_minute": round(self.count as f64 / minutes.max(1.0 / 60.0), 2),
            "hits": self.hits,
            "misses": self.misses,
            "errors": self.errors,
            "hit_rate": self.hit_rate().map(|r| round(r, 4)),
            "p50_us": percentile(&self.histogram, 50.0, self.max_us),
            "p95_us": percentile(&self.histogram, 95.0, self.max_us),
            "p99_us": percentile(&self.histogram, 99.0, self.max_us),
            "max_us": (self.max_us > 0).then_some(self.max_us),
        })
    }
}

/// One cache's rows, added up.
#[derive(Default)]
struct OneCache {
    info: Option<Info>,
    totals: CacheTotals,
    operations: BTreeMap<String, CacheTotals>,
    keyspaces: BTreeMap<String, CacheTotals>,
    series: BTreeMap<DateTime<Utc>, CacheTotals>,
    entries: Option<(u64, u64, u64)>,
    capacity: Option<u64>,
}

/// What `/api/caches` answers, from the rows of the window: every cache
/// with its totals, operations, key groups and size, busiest first.
///
/// `live` is this process's [inventory](rainier_cache::inventory), for the
/// entries each cache holds right now; `only` narrows to one cache;
/// `with_series` adds a point per bucket.
#[allow(clippy::too_many_arguments, reason = "the query's parts, each read once")]
#[must_use]
pub fn summarize(
    facets: &[Aggregate],
    gauges: &[Aggregate],
    period_s: u32,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    live: &[rainier_cache::inventory::CacheSnapshot],
    only: Option<&str>,
    with_series: bool,
) -> Vec<Value> {
    let first = aggregate::bucket_start(since, period_s);
    let last = aggregate::bucket_start(until, period_s);
    let in_window = |r: &&Aggregate| {
        r.period_s == period_s && r.bucket_start >= first && r.bucket_start <= last
    };
    let wanted = |name: &str| only.is_none_or(|o| o == name);
    let mut caches: BTreeMap<String, OneCache> = BTreeMap::new();

    for row in facets.iter().filter(|r| r.entry_type == EntryType::CacheFacet).filter(in_window) {
        let Some((cache, operation, outcome, group)) = parse_facet_key(&row.key) else { continue };
        if !wanted(cache) {
            continue;
        }
        let one = caches.entry(cache.to_string()).or_default();
        one.totals.add(row, operation, outcome);
        one.operations.entry(operation.to_string()).or_default().add(row, operation, outcome);
        if group != NO_KEYSPACE {
            one.keyspaces.entry(group.to_string()).or_default().add(row, operation, outcome);
        }
        if with_series {
            one.series.entry(row.bucket_start).or_default().add(row, operation, outcome);
        }
    }
    for row in gauges.iter().filter(|r| r.entry_type == EntryType::CacheGauge).filter(in_window) {
        if let Some((cache, info)) = parse_info_key(&row.key) {
            if wanted(cache) {
                caches.entry(cache.to_string()).or_default().info = Some(info);
            }
            continue;
        }
        let Some((metric, cache)) = row.key.split_once(' ') else { continue };
        if !wanted(cache) {
            continue;
        }
        let one = caches.entry(cache.to_string()).or_default();
        match metric {
            "entries" => {
                let (samples, sum, max) = one.entries.unwrap_or((0, 0, 0));
                one.entries = Some((
                    samples + row.count,
                    sum.saturating_add(row.sum_us),
                    max.max(row.max_us),
                ));
            }
            "capacity" => one.capacity = Some(one.capacity.unwrap_or(0).max(row.max_us)),
            _ => {}
        }
    }
    for snapshot in live {
        let name = word(&snapshot.name);
        if wanted(&name) {
            let one = caches.entry(name).or_default();
            one.info.get_or_insert_with(|| Info {
                kind: snapshot.kind.clone(),
                driver: snapshot.driver.clone(),
                shared: snapshot.shared,
                purpose: snapshot.purpose.clone(),
            });
        }
    }

    let minutes = ((until - since).num_seconds() as f64 / 60.0).max(1.0 / 60.0);
    let step = chrono::Duration::seconds(i64::from(period_s.max(1)));
    let mut out: Vec<Value> = caches
        .into_iter()
        .map(|(name, one)| {
            let info = one.info.unwrap_or_default();
            let now = live.iter().find(|s| word(&s.name) == name);
            let ops = |map: &BTreeMap<String, CacheTotals>, label: &str| -> Vec<Value> {
                let mut rows: Vec<(&String, &CacheTotals)> = map.iter().collect();
                rows.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(b.0)));
                rows.into_iter()
                    .map(|(k, t)| {
                        let mut v = t.json(minutes);
                        v[label] = json!(k);
                        v
                    })
                    .collect()
            };
            let mut value = json!({
                "name": name,
                "kind": if info.kind.is_empty() { None } else { Some(info.kind) },
                "driver": info.driver,
                "shared": info.shared,
                "purpose": info.purpose,
                "totals": one.totals.json(minutes),
                "operations": ops(&one.operations, "operation"),
                "keyspaces": ops(&one.keyspaces, "keyspace"),
                "entries": {
                    "now": now.and_then(|s| s.entries),
                    "average": one.entries.map(|(n, sum, _)| if n == 0 { 0.0 } else { round(sum as f64 / n as f64, 1) }),
                    "max": one.entries.map(|(_, _, max)| max),
                    "capacity": one.capacity.or(now.and_then(|s| s.capacity)),
                },
                "counters": now.map_or(Value::Null, |s| json!(s.counters)),
                "in_this_process": now.is_some(),
            });
            if with_series {
                let empty = CacheTotals::default();
                let mut points = Vec::new();
                let mut at = first;
                while at <= last {
                    let t = one.series.get(&at).unwrap_or(&empty);
                    points.push(json!({
                        "at": at.to_rfc3339(),
                        "count": t.count,
                        "hits": t.hits,
                        "misses": t.misses,
                        "errors": t.errors,
                        "p95_us": percentile(&t.histogram, 95.0, t.max_us),
                    }));
                    at += step;
                }
                value["series"] = json!(points);
            }
            value
        })
        .collect();
    out.sort_by(|a, b| {
        let count = |v: &Value| v["totals"]["count"].as_u64().unwrap_or(0);
        count(b).cmp(&count(a)).then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::TimeZone;
    use rainier_cache::inventory::{self, CacheGauge, CacheSnapshot};
    use rainier_cache::CacheOperation;
    use rainier_support::ErrorKind;

    use super::*;

    fn op(
        name: &str,
        operation: &'static str,
        hit: Option<bool>,
        key: Option<&str>,
        us: u64,
    ) -> CacheOperation {
        CacheOperation {
            kind: "cache.op",
            operation,
            otel_name: "cache op",
            store: "redis".into(),
            name: name.into(),
            keyspace: key.and_then(inventory::keyspace).map(str::to_string),
            key: key.map(str::to_string),
            hit,
            duration: Duration::from_micros(us),
            error: None,
        }
    }

    fn t0() -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }

    #[test]
    fn operations_are_counted_per_cache_operation_outcome_and_group() {
        let meter = CacheMeter::new();
        meter.hear(&op("default", "get", Some(true), Some("post:1"), 100), t0());
        meter.hear(&op("default", "get", Some(false), Some("post:2"), 300), t0());
        meter.hear(&op("default", "put", None, Some("post:2"), 200), t0());
        meter.hear(&op("sessions", "get", Some(true), Some("session:Zx81"), 50), t0());
        let mut failed = op("sessions", "put", None, Some("lonely"), 900);
        failed.error = Some(ErrorKind::ServiceUnavailable);
        meter.hear(&failed, t0());

        let rows: Vec<Aggregate> = meter.rows.lock().unwrap().values().cloned().collect();
        let minute: Vec<(&str, u64)> =
            rows.iter().filter(|r| r.period_s == 60).map(|r| (r.key.as_str(), r.count)).collect();
        assert_eq!(
            minute,
            [
                ("default get hit post", 1),
                ("default get miss post", 1),
                ("default put ok post", 1),
                ("sessions get hit session", 1),
                ("sessions put error -", 1),
            ]
        );

        let caches = summarize(&rows, &[], 60, t0(), t0(), &[], None, true);
        assert_eq!(caches[0]["name"], "default", "busiest first");
        assert_eq!(caches[0]["totals"]["count"], 3);
        assert_eq!(caches[0]["totals"]["hit_rate"], json!(0.5), "a put is not a read");
        assert_eq!(caches[0]["keyspaces"][0]["keyspace"], "post");
        assert_eq!(caches[1]["totals"]["errors"], 1);
        assert_eq!(caches[1]["keyspaces"].as_array().unwrap().len(), 1, "no group, no row");
        assert_eq!(caches[0]["series"].as_array().unwrap().len(), 1);

        let one = summarize(&rows, &[], 60, t0(), t0(), &[], Some("sessions"), false);
        assert_eq!(one.len(), 1);
        assert!(one[0].get("series").is_none());
    }

    #[test]
    fn groups_past_the_cap_are_other() {
        let meter = CacheMeter::new();
        for i in 0..MAX_KEYSPACES {
            assert_eq!(meter.group("c", Some(&format!("g{i}"))), format!("g{i}"));
        }
        assert_eq!(meter.group("c", Some("late")), OTHER_KEYSPACE);
        assert_eq!(meter.group("c", Some("g3")), "g3", "a group already seen stays itself");
        assert_eq!(meter.group("d", Some("late")), "late", "per cache");
        assert_eq!(meter.group("c", None), NO_KEYSPACE);
    }

    #[test]
    fn the_inventory_is_sampled_as_counter_growth_and_size() {
        let hits = Arc::new(std::sync::atomic::AtomicU64::new(10));
        let seen = Arc::clone(&hits);
        let gauge: Arc<dyn CacheGauge> = Arc::new(move || {
            CacheSnapshot::new("", "query_cache")
                .driver("in-process")
                .purpose(Some("Results\tevery viewer shares."))
                .size(Some(40), Some(100))
                .counter("hits", seen.load(std::sync::atomic::Ordering::Relaxed))
                .counter("misses", 2)
                .counter("evictions", 0)
        });
        inventory::register("lookout test results", &gauge);
        let meter = CacheMeter::new();
        let rows = meter.take(t0(), true);
        hits.store(15, std::sync::atomic::Ordering::Relaxed);
        let later = t0() + chrono::Duration::seconds(20);
        let more = meter.take(later, true);
        let mine = |rows: &[Aggregate], ty: EntryType| -> Vec<(String, u64, u64)> {
            rows.iter()
                .filter(|r| {
                    r.period_s == 3600
                        && r.entry_type == ty
                        && r.key.contains("lookout_test_results")
                })
                .map(|r| (r.key.clone(), r.count, r.max_us))
                .collect()
        };
        assert_eq!(
            mine(&rows, EntryType::CacheFacet),
            [
                ("lookout_test_results get hit -".to_string(), 10, 0),
                ("lookout_test_results get miss -".to_string(), 2, 0),
            ],
            "from zero; a counter that did not grow is no row"
        );
        assert_eq!(
            mine(&more, EntryType::CacheFacet),
            [("lookout_test_results get hit -".to_string(), 5, 0)],
            "only the growth"
        );

        let all: Vec<Aggregate> = rows.into_iter().chain(more).collect();
        let caches = summarize(
            &all,
            &all,
            3600,
            t0(),
            later,
            &inventory::snapshot(),
            Some("lookout_test_results"),
            false,
        );
        let c = &caches[0];
        assert_eq!(c["kind"], "query_cache");
        assert_eq!(c["purpose"], "Results every viewer shares.", "a tab cannot break the key");
        assert_eq!(c["totals"]["hits"], 15);
        assert_eq!(c["totals"]["hit_rate"], json!(0.8824));
        assert_eq!(c["totals"]["p95_us"], Value::Null, "a sampled counter has no duration");
        assert_eq!(c["entries"]["average"], json!(40.0));
        assert_eq!(c["entries"]["max"], 40);
        assert_eq!(c["entries"]["capacity"], 100);
        assert_eq!(c["entries"]["now"], 40);
        assert_eq!(c["in_this_process"], true);
        drop(gauge);
    }

    #[test]
    fn keys_read_back() {
        assert_eq!(facet_key("my cache", "get", "hit", "post"), "my_cache get hit post");
        assert_eq!(parse_facet_key("a get hit -"), Some(("a", "get", "hit", "-")));
        let (name, info) =
            parse_info_key("info\tresults\tquery_cache\tin-process\tfalse\tWhat.").unwrap();
        assert_eq!(name, "results");
        assert_eq!(info.driver.as_deref(), Some("in-process"));
        assert!(!info.shared);
        assert_eq!(parse_info_key("entries results"), None);
    }
}
