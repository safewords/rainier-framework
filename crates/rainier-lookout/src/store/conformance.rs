//! The behaviour every [`Store`] must have, as runnable checks — and the
//! reference semantics they check.
//!
//! **A test helper.** Nothing here runs in production; it is public so that a
//! store outside this crate can prove itself against the same suite:
//!
//! ```ignore
//! #[tokio::test]
//! async fn my_store_conforms() {
//!     let store = MyStore::new(/* … */);
//!     rainier_lookout::store::conformance::run(&store).await;
//! }
//! ```
//!
//! Every check starts with [`Store::clear`], seeds fixed data (timestamps are
//! fixed, from [`T0`], with microsecond parts so a store that truncates to
//! seconds is caught) and panics with the store's name on the first
//! difference. They are independent: run [`run`] for all of them, or one by
//! name while working on a store.
//!
//! ## Reference semantics
//!
//! The parts of the [`Store`] contract that are a choice rather than obvious,
//! fixed here so that every store makes the same one. The pure helpers below
//! ([`effective_limit`], [`matches()`], [`select_aggregates`]) are those choices
//! as code, and the in-process stores use them directly.
//!
//! - **Listing** ([`Store::batches`]) is newest `started_at` first, ties broken
//!   by id descending. `before` is strict. `limit` defaults to
//!   [`DEFAULT_LIMIT`] and is capped at [`MAX_LIMIT`].
//! - **`entry_type`** matches a batch holding at least one entry of the type;
//!   **`tag`** matches a batch-level tag exactly.
//! - **Storing an id that is already stored replaces the batch** (raw rows
//!   only: its entries are rolled into aggregates again, so a replayed write
//!   counts twice in aggregates).
//! - **[`Store::batch`]** returns the entries in the order they were given.
//! - **[`Store::entries`]** is newest `occurred_at` first, `before` strict.
//! - **[`Store::aggregates`]** returns one row per key: every bucket of
//!   `period_s` and `entry_type` whose start is at or after the start of the
//!   bucket holding `since`, merged with [`aggregate::merge`]. The row's
//!   `bucket_start` is the earliest bucket merged. Ordered by the query's
//!   [`AggregateOrder`] descending, ties by key ascending, then cut to `limit`.
//! - **[`Store::prune`]** removes batches with `started_at < batches_before`
//!   and aggregates with `bucket_start < aggregates_before`, independently,
//!   and returns the number of batches removed.
//! - Timestamps keep **microsecond** precision.

use std::cmp::{Ordering, Reverse};
use std::collections::BTreeMap;

use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::json;

use super::{AggregateOrder, AggregateQuery, BatchQuery, Store};
use crate::aggregate::{self, bucket_start};
use crate::entry::{Aggregate, Batch, BatchKind, BatchSummary, Entry, EntryType};

/// How many batches a listing returns when the query does not say.
pub const DEFAULT_LIMIT: usize = 50;

/// The most batches a listing returns, whatever the query asks for.
pub const MAX_LIMIT: usize = 200;

/// The listing limit a [`BatchQuery`] resolves to.
#[must_use]
pub fn effective_limit(limit: Option<usize>) -> usize {
    limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT)
}

/// Whether `batch` passes every filter of `query` except `limit`.
#[must_use]
pub fn matches(query: &BatchQuery, batch: &BatchSummary) -> bool {
    if query.kind.is_some_and(|kind| kind != batch.kind) {
        return false;
    }
    if let Some(entry_type) = query.entry_type {
        if batch.counts.get(&entry_type).copied().unwrap_or(0) == 0 {
            return false;
        }
    }
    if query.trace_id.as_ref().is_some_and(|t| &batch.trace_id != t) {
        return false;
    }
    if query.route_name.as_ref().is_some_and(|r| batch.route_name.as_ref() != Some(r)) {
        return false;
    }
    if query.user_id.as_ref().is_some_and(|u| batch.user_id.as_ref() != Some(u)) {
        return false;
    }
    if query.tag.as_ref().is_some_and(|t| !batch.tags.contains(t)) {
        return false;
    }
    if query.has_exception.is_some_and(|v| v != batch.has_exception) {
        return false;
    }
    if query.has_slow.is_some_and(|v| v != batch.has_slow) {
        return false;
    }
    if query.before.is_some_and(|before| batch.started_at >= before) {
        return false;
    }
    if let Some(search) = &query.search {
        let needle = search.to_lowercase();
        let found = [
            Some(batch.summary.as_str()),
            batch.route_name.as_deref(),
            batch.user_id.as_deref(),
            Some(batch.id.as_str()),
            Some(batch.trace_id.as_str()),
        ]
        .into_iter()
        .flatten()
        .any(|field| field.to_lowercase().contains(&needle));
        if !found {
            return false;
        }
    }
    true
}

/// The listing order: newest first, ties by id descending.
#[must_use]
pub fn newest_first(a: &BatchSummary, b: &BatchSummary) -> Ordering {
    b.started_at.cmp(&a.started_at).then_with(|| b.id.cmp(&a.id))
}

/// Answer `query` from stored aggregate rows (any mix of periods, types and
/// buckets): filter, merge per key, order and cut. See the module docs.
pub fn select_aggregates(
    rows: impl IntoIterator<Item = Aggregate>,
    query: &AggregateQuery,
) -> Vec<Aggregate> {
    let from = bucket_start(query.since, query.period_s);
    let end = query.until.map(|until| bucket_start(until, query.period_s));
    let mut per_key: BTreeMap<String, Aggregate> = BTreeMap::new();
    for row in rows {
        if row.period_s != query.period_s
            || row.entry_type != query.entry_type
            || row.bucket_start < from
            || end.is_some_and(|end| row.bucket_start > end)
        {
            continue;
        }
        match per_key.get_mut(&row.key) {
            Some(existing) => {
                aggregate::merge(existing, &row);
                existing.bucket_start = existing.bucket_start.min(row.bucket_start);
            }
            None => {
                per_key.insert(row.key.clone(), row);
            }
        }
    }
    let mut keys: Vec<Aggregate> = per_key.into_values().collect();
    // `per_key` iterated in key order and the sort is stable, so equal values
    // stay in key order.
    match query.order {
        AggregateOrder::Count => keys.sort_by_key(|a| Reverse(a.count)),
        AggregateOrder::Max => keys.sort_by_key(|a| Reverse(a.max_us)),
        AggregateOrder::Average => keys.sort_by(|a, b| {
            // sum_a / count_a vs sum_b / count_b, without floats or division.
            let left = u128::from(b.sum_us) * u128::from(a.count.max(1));
            let right = u128::from(a.sum_us) * u128::from(b.count.max(1));
            left.cmp(&right)
        }),
    }
    keys.truncate(query.limit);
    keys
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// The instant every fixture is relative to: 2026-01-01T00:00:00Z.
pub const T0: i64 = 1_767_225_600;

/// `T0 + seconds`, plus `micros` — fixtures carry a sub-second part so a store
/// that drops it is caught.
#[must_use]
pub fn at(seconds: i64, micros: u32) -> DateTime<Utc> {
    Utc.timestamp_opt(T0 + seconds, micros * 1_000).single().expect("a valid fixture instant")
}

/// An entry of `entry_type` in `batch_id`, keyed `key`, at `occurred_at`.
#[must_use]
pub fn entry(
    batch_id: &str,
    n: usize,
    entry_type: EntryType,
    key: &str,
    occurred_at: DateTime<Utc>,
    duration_us: Option<u64>,
) -> Entry {
    Entry {
        id: format!("{batch_id}-e{n}"),
        batch_id: batch_id.to_string(),
        entry_type,
        span_id: Some(format!("{batch_id}-s{n}")),
        parent_span_id: (n > 0).then(|| format!("{batch_id}-s0")),
        family_hash: Some(key.to_string()),
        summary: format!("{key} #{n}"),
        occurred_at,
        duration_us,
        tags: if n.is_multiple_of(2) { vec![] } else { vec![format!("n:{n}")] },
        content: json!({ "key": key, "n": n, "nested": { "list": [1, 2, 3], "null": null } }),
    }
}

/// A request batch with no entries yet.
#[must_use]
pub fn batch(id: &str, kind: BatchKind, started_at: DateTime<Utc>) -> Batch {
    Batch {
        id: id.to_string(),
        trace_id: format!("trace-{id}"),
        kind,
        summary: format!("{id} summary"),
        route_name: None,
        route_pattern: None,
        method: None,
        status: None,
        guard: None,
        user_id: None,
        duration_us: 1_500,
        has_exception: false,
        has_slow: false,
        host: Some("web-1".into()),
        started_at,
        tags: vec![],
        entries: vec![],
    }
}

/// The five batches most checks share, oldest first:
///
/// | id | kind | at | route | user | flags | tags | entries |
/// |---|---|---|---|---|---|---|---|
/// | b1 | request | +10s | posts.index | 1 | | route:posts.index | request, query |
/// | b2 | request | +20s | posts.show | 2 | exception | failed | request, query×2, exception |
/// | b3 | job (queued by b2: same trace) | +30s | | | slow | slow | job |
/// | b4 | command | +40s | | | | user:1 | command |
/// | b5 | request | +50s | posts.index | 1 | | vip, route:posts.index | request, cache |
#[must_use]
pub fn sample() -> Vec<Batch> {
    let mut b1 = batch("b1", BatchKind::Request, at(10, 1));
    b1.route_name = Some("posts.index".into());
    b1.route_pattern = Some("/posts".into());
    b1.method = Some("GET".into());
    b1.status = Some(200);
    b1.guard = Some("session".into());
    b1.user_id = Some("1".into());
    b1.tags = vec!["route:posts.index".into()];
    b1.entries = vec![
        entry("b1", 0, EntryType::Request, "posts.index", at(10, 1), Some(1_000)),
        entry("b1", 1, EntryType::Query, "select * from posts", at(10, 200), Some(100)),
    ];

    let mut b2 = batch("b2", BatchKind::Request, at(20, 2));
    b2.route_name = Some("posts.show".into());
    b2.route_pattern = Some("/posts/{post}".into());
    b2.method = Some("GET".into());
    b2.status = Some(500);
    b2.user_id = Some("2".into());
    b2.has_exception = true;
    b2.tags = vec!["failed".into()];
    b2.entries = vec![
        entry("b2", 0, EntryType::Request, "posts.show", at(20, 2), Some(9_000)),
        entry(
            "b2",
            1,
            EntryType::Query,
            "select * from posts where id = ?",
            at(20, 300),
            Some(400),
        ),
        entry("b2", 2, EntryType::Query, "select * from comments", at(20, 900), Some(50)),
        entry("b2", 3, EntryType::Exception, "boom", at(21, 0), None),
    ];

    let mut b3 = batch("b3", BatchKind::Job, at(30, 3));
    // Queued by b2: the same trace, a batch of its own.
    b3.trace_id.clone_from(&b2.trace_id);
    b3.summary = "job SendInvoice".into();
    b3.has_slow = true;
    b3.duration_us = 5_000_000;
    b3.tags = vec!["slow".into()];
    b3.entries = vec![entry("b3", 0, EntryType::Job, "SendInvoice", at(30, 3), Some(5_000_000))];

    let mut b4 = batch("b4", BatchKind::Command, at(40, 4));
    b4.host = None;
    b4.tags = vec!["user:1".into()];
    b4.entries = vec![entry("b4", 0, EntryType::Command, "migrate", at(40, 4), Some(70))];

    let mut b5 = batch("b5", BatchKind::Request, at(50, 5));
    b5.route_name = Some("posts.index".into());
    b5.method = Some("GET".into());
    b5.status = Some(200);
    b5.user_id = Some("1".into());
    b5.tags = vec!["vip".into(), "route:posts.index".into()];
    b5.entries = vec![
        entry("b5", 0, EntryType::Request, "posts.index", at(50, 5), Some(3_000)),
        entry("b5", 1, EntryType::Cache, "posts:1", at(50, 10), Some(5)),
    ];

    vec![b1, b2, b3, b4, b5]
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// Every check, in order. Panics on the first failure.
pub async fn run(store: &dyn Store) {
    lists_newest_first_with_full_summaries(store).await;
    filters_narrow_the_listing(store).await;
    before_is_a_strict_cursor(store).await;
    limit_defaults_to_50_and_caps_at_200(store).await;
    a_batch_round_trips_with_its_entries_in_order(store).await;
    storing_an_id_again_replaces_it(store).await;
    entries_by_type_are_newest_first_with_a_cursor(store).await;
    family_entries_are_one_keys_occurrences(store).await;
    model_changes_are_one_models_entries_across_actions(store).await;
    search_matches_summary_route_user_and_ids(store).await;
    aggregate_rows_are_unmerged_buckets(store).await;
    exceptions_become_cases_that_can_be_closed(store).await;
    aggregates_roll_up_and_order(store).await;
    aggregates_merge_across_writes_into_one_bucket(store).await;
    counted_aggregates_add_without_storing_batches(store).await;
    rollups_are_kept_merged_and_pruned_like_any_aggregate(store).await;
    prune_cuts_batches_and_aggregates_independently(store).await;
    clear_removes_everything(store).await;
}

async fn seed(store: &dyn Store, batches: Vec<Batch>) {
    store.clear().await.unwrap_or_else(|e| panic!("[{}] clear: {e}", store.name()));
    store.store(batches).await.unwrap_or_else(|e| panic!("[{}] store: {e}", store.name()));
}

async fn list(store: &dyn Store, query: BatchQuery) -> Vec<BatchSummary> {
    store
        .batches(query.clone())
        .await
        .unwrap_or_else(|e| panic!("[{}] batches({query:?}): {e}", store.name()))
}

async fn ids(store: &dyn Store, query: BatchQuery) -> Vec<String> {
    list(store, query).await.into_iter().map(|b| b.id).collect()
}

/// Stored batches list newest first, and each summary is exactly
/// [`Batch::summarize`] of what went in — every field, counts and tags
/// included.
pub async fn lists_newest_first_with_full_summaries(store: &dyn Store) {
    let batches = sample();
    // Stored out of order, in two writes: the order is the store's job.
    seed(store, vec![batches[2].clone(), batches[0].clone(), batches[4].clone()]).await;
    store.store(vec![batches[3].clone(), batches[1].clone()]).await.expect("second write");

    let listed = list(store, BatchQuery::default()).await;
    let expected: Vec<BatchSummary> = batches.iter().rev().map(Batch::summarize).collect();
    assert_eq!(listed, expected, "[{}] listing", store.name());
}

/// Each [`BatchQuery`] filter narrows on its own, and they combine.
pub async fn filters_narrow_the_listing(store: &dyn Store) {
    seed(store, sample()).await;
    let name = store.name();
    let q = BatchQuery::default;

    let cases: Vec<(&str, BatchQuery, Vec<&str>)> = vec![
        ("kind", BatchQuery { kind: Some(BatchKind::Job), ..q() }, vec!["b3"]),
        (
            "kind request",
            BatchQuery { kind: Some(BatchKind::Request), ..q() },
            vec!["b5", "b2", "b1"],
        ),
        ("entry_type", BatchQuery { entry_type: Some(EntryType::Query), ..q() }, vec!["b2", "b1"]),
        ("entry_type none", BatchQuery { entry_type: Some(EntryType::Mail), ..q() }, vec![]),
        (
            "route_name",
            BatchQuery { route_name: Some("posts.index".into()), ..q() },
            vec!["b5", "b1"],
        ),
        ("trace_id", BatchQuery { trace_id: Some("trace-b2".into()), ..q() }, vec!["b3", "b2"]),
        ("user_id", BatchQuery { user_id: Some("1".into()), ..q() }, vec!["b5", "b1"]),
        ("tag", BatchQuery { tag: Some("route:posts.index".into()), ..q() }, vec!["b5", "b1"]),
        ("tag exact", BatchQuery { tag: Some("route".into()), ..q() }, vec![]),
        ("tag user", BatchQuery { tag: Some("user:1".into()), ..q() }, vec!["b4"]),
        ("has_exception", BatchQuery { has_exception: Some(true), ..q() }, vec!["b2"]),
        (
            "has_exception false",
            BatchQuery { has_exception: Some(false), ..q() },
            vec!["b5", "b4", "b3", "b1"],
        ),
        ("has_slow", BatchQuery { has_slow: Some(true), ..q() }, vec!["b3"]),
        (
            "combined",
            BatchQuery {
                kind: Some(BatchKind::Request),
                user_id: Some("1".into()),
                tag: Some("vip".into()),
                entry_type: Some(EntryType::Cache),
                ..q()
            },
            vec!["b5"],
        ),
        (
            "combined, contradictory",
            BatchQuery { route_name: Some("posts.index".into()), has_exception: Some(true), ..q() },
            vec![],
        ),
    ];
    for (label, query, expected) in cases {
        assert_eq!(ids(store, query).await, expected, "[{name}] filter: {label}");
    }
}

/// `before` pages: strictly earlier batches only, and it composes with
/// filters and `limit`.
pub async fn before_is_a_strict_cursor(store: &dyn Store) {
    seed(store, sample()).await;
    let name = store.name();
    let b3 = at(30, 3);

    let page = ids(store, BatchQuery { before: Some(b3), ..Default::default() }).await;
    assert_eq!(page, vec!["b2", "b1"], "[{name}] before is strict");

    let page = ids(
        store,
        BatchQuery {
            before: Some(b3 + Duration::microseconds(1)),
            limit: Some(2),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(page, vec!["b3", "b2"], "[{name}] before + limit");

    let page = ids(
        store,
        BatchQuery {
            before: Some(at(50, 5)),
            route_name: Some("posts.index".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(page, vec!["b1"], "[{name}] before + filter");
}

/// No `limit` lists 50; a larger one is capped at 200; a smaller one is kept.
pub async fn limit_defaults_to_50_and_caps_at_200(store: &dyn Store) {
    let many: Vec<Batch> =
        (0..210).map(|i| batch(&format!("m{i:03}"), BatchKind::Other, at(i, 7))).collect();
    seed(store, many).await;
    let name = store.name();

    let all = ids(store, BatchQuery::default()).await;
    assert_eq!(all.len(), DEFAULT_LIMIT, "[{name}] default limit");
    assert_eq!(all.first().map(String::as_str), Some("m209"), "[{name}] newest first");
    assert_eq!(all.last().map(String::as_str), Some("m160"), "[{name}] newest 50");

    let capped = ids(store, BatchQuery { limit: Some(1_000), ..Default::default() }).await;
    assert_eq!(capped.len(), MAX_LIMIT, "[{name}] capped limit");

    let three = ids(store, BatchQuery { limit: Some(3), ..Default::default() }).await;
    assert_eq!(three, vec!["m209", "m208", "m207"], "[{name}] small limit");
}

/// [`Store::batch`] returns exactly what was stored — entries in their
/// original order, content, tags and span ids intact — and `None` for an
/// unknown id.
pub async fn a_batch_round_trips_with_its_entries_in_order(store: &dyn Store) {
    let mut batches = sample();
    // Entries deliberately not in id order, and two at the same instant: the
    // given order is what comes back.
    let b2 = &mut batches[1];
    b2.entries.swap(1, 2);
    b2.entries[1].occurred_at = b2.entries[2].occurred_at;
    let expected = batches.clone();
    seed(store, batches).await;
    let name = store.name();

    for batch in &expected {
        let found = store.batch(&batch.id).await.unwrap_or_else(|e| panic!("[{name}] batch: {e}"));
        assert_eq!(found.as_ref(), Some(batch), "[{name}] batch {}", batch.id);
    }
    assert_eq!(store.batch("nope").await.expect("batch"), None, "[{name}] unknown id");
}

/// Storing a batch whose id is already stored replaces it rather than
/// duplicating it or failing.
pub async fn storing_an_id_again_replaces_it(store: &dyn Store) {
    let batches = sample();
    seed(store, batches.clone()).await;
    let name = store.name();

    let mut again = batches[0].clone();
    again.summary = "replaced".into();
    again.tags = vec!["second".into()];
    again.entries.truncate(1);
    store.store(vec![again.clone()]).await.unwrap_or_else(|e| panic!("[{name}] restore: {e}"));

    let listed = list(store, BatchQuery::default()).await;
    assert_eq!(listed.len(), 5, "[{name}] no duplicate");
    assert_eq!(store.batch("b1").await.expect("batch"), Some(again.clone()), "[{name}] replaced");
    assert_eq!(
        ids(store, BatchQuery { tag: Some("route:posts.index".into()), ..Default::default() })
            .await,
        vec!["b5"],
        "[{name}] old tags gone"
    );
    assert_eq!(
        ids(store, BatchQuery { entry_type: Some(EntryType::Query), ..Default::default() }).await,
        vec!["b2"],
        "[{name}] old entries gone"
    );
}

/// [`Store::entries`] lists one type across batches, newest first, with a
/// strict cursor and a limit.
pub async fn entries_by_type_are_newest_first_with_a_cursor(store: &dyn Store) {
    let batches = sample();
    seed(store, batches.clone()).await;
    let name = store.name();
    let all_queries: Vec<Entry> = {
        let mut q: Vec<Entry> = batches
            .iter()
            .flat_map(|b| b.entries.iter())
            .filter(|e| e.entry_type == EntryType::Query)
            .cloned()
            .collect();
        q.sort_by_key(|e| Reverse(e.occurred_at));
        q
    };
    assert_eq!(all_queries.len(), 3);

    let got = store.entries(EntryType::Query, None, 10).await.expect("entries");
    assert_eq!(got, all_queries, "[{name}] all queries");

    let got = store.entries(EntryType::Query, None, 2).await.expect("entries");
    assert_eq!(got, all_queries[..2].to_vec(), "[{name}] limit");

    let cursor = all_queries[1].occurred_at;
    let got = store.entries(EntryType::Query, Some(cursor), 10).await.expect("entries");
    assert_eq!(got, all_queries[2..].to_vec(), "[{name}] strict cursor");

    let got = store.entries(EntryType::Exception, None, 10).await.expect("entries");
    assert_eq!(
        got.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["b2-e3"],
        "[{name}] exceptions"
    );

    assert!(store.entries(EntryType::Mail, None, 10).await.expect("entries").is_empty());
}

/// [`Store::family_entries`] returns one family's entries, newest first,
/// with the same strict cursor — including entries keyed by their summary.
pub async fn family_entries_are_one_keys_occurrences(store: &dyn Store) {
    let name = store.name();
    let mut a = batch("fa", BatchKind::Job, at(10, 0));
    a.entries = vec![
        entry("fa", 0, EntryType::Query, "select ?", at(10, 1), Some(5)),
        entry("fa", 1, EntryType::Query, "update ?", at(10, 2), Some(5)),
        entry("fa", 2, EntryType::Query, "select ?", at(10, 3), Some(5)),
    ];
    let mut bare = entry("fa", 3, EntryType::Query, "ignored", at(10, 4), Some(5));
    bare.family_hash = None;
    bare.summary = "select ?".into();
    a.entries.push(bare);
    let mut b = batch("fb", BatchKind::Job, at(20, 0));
    b.entries = vec![entry("fb", 0, EntryType::Query, "select ?", at(20, 1), Some(5))];
    seed(store, vec![a, b]).await;

    let ids = |entries: Vec<Entry>| entries.into_iter().map(|e| e.id).collect::<Vec<_>>();
    let got = store.family_entries(EntryType::Query, "select ?", None, 10).await.expect("family");
    assert_eq!(ids(got), ["fb-e0", "fa-e3", "fa-e2", "fa-e0"], "[{name}] family");
    let got = store
        .family_entries(EntryType::Query, "select ?", Some(at(10, 3)), 1)
        .await
        .expect("cursor");
    assert_eq!(ids(got), ["fa-e0"], "[{name}] family cursor");
    let got = store.family_entries(EntryType::Exception, "select ?", None, 10).await.expect("type");
    assert!(got.is_empty(), "[{name}] family of another type");
}

/// [`Store::model_changes`] returns every action's entries for one model,
/// newest first, with the strict cursor — and no other model's.
pub async fn model_changes_are_one_models_entries_across_actions(store: &dyn Store) {
    let name = store.name();
    let mut a = batch("ma", BatchKind::Request, at(10, 0));
    a.entries = vec![
        entry("ma", 0, EntryType::Model, "Post created", at(10, 1), None),
        entry("ma", 1, EntryType::Model, "Comment created", at(10, 2), None),
        entry("ma", 2, EntryType::Model, "Post updated", at(10, 3), None),
    ];
    let mut b = batch("mb", BatchKind::Job, at(20, 0));
    b.entries = vec![
        entry("mb", 0, EntryType::Model, "Post deleted", at(20, 1), None),
        // A query whose family looks like a model change is not one.
        entry("mb", 1, EntryType::Query, "Post updated", at(20, 2), Some(5)),
    ];
    seed(store, vec![a, b]).await;

    let ids = |entries: Vec<Entry>| entries.into_iter().map(|e| e.id).collect::<Vec<_>>();
    let got = store.model_changes("Post", None, 10).await.expect("model");
    assert_eq!(ids(got), ["mb-e0", "ma-e2", "ma-e0"], "[{name}] model");
    let got = store.model_changes("Post", Some(at(20, 1)), 1).await.expect("cursor");
    assert_eq!(ids(got), ["ma-e2"], "[{name}] model cursor");
    let got = store.model_changes("Comment", None, 10).await.expect("other");
    assert_eq!(ids(got), ["ma-e1"], "[{name}] another model");
    assert!(store.model_changes("Tag", None, 10).await.expect("none").is_empty());
}

/// `search` matches text in the summary, route name, user, id or trace id.
/// Lower-case text, so a case-sensitive `LIKE` agrees.
pub async fn search_matches_summary_route_user_and_ids(store: &dyn Store) {
    let name = store.name();
    let mut a = batch("sa", BatchKind::Request, at(10, 0));
    a.summary = "GET /posts/1 200".into();
    let mut b = batch("sb", BatchKind::Request, at(20, 0));
    b.route_name = Some("users.show".into());
    let mut c = batch("sc", BatchKind::Request, at(30, 0));
    c.user_id = Some("alice".into());
    seed(store, vec![a, b, c]).await;
    let search = |text: &str| BatchQuery { search: Some(text.into()), ..BatchQuery::default() };
    assert_eq!(ids(store, search("posts")).await, ["sa"], "[{name}] summary");
    assert_eq!(ids(store, search("users.sh")).await, ["sb"], "[{name}] route");
    assert_eq!(ids(store, search("alic")).await, ["sc"], "[{name}] user");
    assert_eq!(ids(store, search("trace-sb")).await, ["sb"], "[{name}] trace");
    assert!(ids(store, search("nowhere")).await.is_empty(), "[{name}] no match");
}

/// [`Store::aggregate_rows`] returns one row per bucket and key, unmerged.
pub async fn aggregate_rows_are_unmerged_buckets(store: &dyn Store) {
    let name = store.name();
    let mut a = batch("ra", BatchKind::Job, at(0, 0));
    a.entries = vec![
        entry("ra", 0, EntryType::Job, "send", at(0, 0), Some(10)),
        entry("ra", 1, EntryType::Job, "send", at(120, 0), Some(30)),
        entry("ra", 2, EntryType::Job, "other", at(120, 0), Some(5)),
    ];
    seed(store, vec![a]).await;
    let mut rows = store.aggregate_rows(EntryType::Job, 60, at(0, 0)).await.expect("rows");
    rows.sort_by(|x, y| x.bucket_start.cmp(&y.bucket_start).then_with(|| x.key.cmp(&y.key)));
    let shape: Vec<(String, u64, u64)> =
        rows.iter().map(|r| (r.key.clone(), r.count, r.sum_us)).collect();
    assert_eq!(
        shape,
        [("send".into(), 1, 10), ("other".into(), 1, 5), ("send".into(), 1, 30)],
        "[{name}] rows"
    );
    let later = store.aggregate_rows(EntryType::Job, 60, at(61, 0)).await.expect("rows");
    assert_eq!(later.len(), 2, "[{name}] since");
}

/// Stored exceptions open a case per fingerprint; later ones add to it; a
/// saved change sticks; clear removes cases.
pub async fn exceptions_become_cases_that_can_be_closed(store: &dyn Store) {
    use crate::cases::{act, case_id, CaseAction, CaseQuery, CaseStatus};
    let name = store.name();
    let mut a = batch("ca", BatchKind::Request, at(10, 0));
    a.user_id = Some("7".into());
    a.entries = vec![entry("ca", 0, EntryType::Exception, "Boom|x", at(10, 1), None)];
    let mut b = batch("cb", BatchKind::Job, at(20, 0));
    b.entries = vec![
        entry("cb", 0, EntryType::Exception, "Boom|x", at(20, 1), None),
        entry("cb", 1, EntryType::Exception, "Other|y", at(20, 2), None),
    ];
    seed(store, vec![a]).await;
    store.store(vec![b]).await.expect("store");

    let all = store.cases(CaseQuery::default()).await.expect("cases");
    assert_eq!(all.len(), 2, "[{name}] one case per fingerprint");
    let id = case_id("Boom|x");
    let boom = store.case(&id).await.expect("case").expect("[boom] exists");
    assert_eq!(boom.occurrences, 2, "[{name}] counted");
    assert_eq!(boom.first_batch_id, "ca", "[{name}] first batch");
    assert_eq!(boom.recent_batches, ["cb", "ca"], "[{name}] recent batches");
    assert_eq!(boom.users, ["7"], "[{name}] users");

    let resolved = act(boom, &CaseAction::Resolve, None, at(30, 0));
    store.save_case(resolved).await.expect("save");
    let open = store
        .cases(CaseQuery { status: Some(CaseStatus::Open), ..CaseQuery::default() })
        .await
        .expect("cases");
    assert_eq!(open.len(), 1, "[{name}] the resolved one left the open list");

    let mut c = batch("cc", BatchKind::Job, at(40, 0));
    c.entries = vec![entry("cc", 0, EntryType::Exception, "Boom|x", at(40, 1), None)];
    store.store(vec![c]).await.expect("store");
    let back = store.case(&id).await.expect("case").expect("exists");
    assert_eq!(back.status, CaseStatus::Open, "[{name}] regressed");
    assert_eq!(back.regressions, 1, "[{name}] regressions");

    store.clear().await.expect("clear");
    assert!(store.cases(CaseQuery::default()).await.expect("cases").is_empty(), "[{name}]");
}

fn agg_query(
    entry_type: EntryType,
    period_s: u32,
    since: DateTime<Utc>,
    order: AggregateOrder,
    limit: usize,
) -> AggregateQuery {
    AggregateQuery { entry_type, period_s, since, until: None, order, limit }
}

/// Aggregates match [`aggregate::rollup`] of what was stored, per period, and
/// order by count, average and max.
pub async fn aggregates_roll_up_and_order(store: &dyn Store) {
    // Three query families in the first minute, one in the third, designed
    // so each order puts a different key first:
    //   a: 3 × 10µs          → most frequent
    //   b: 1 × 500µs         → slowest on average and worst case… until c
    //   c: 2 × (100, 900)µs  → worst single (900), average 500 = b's; tie by key: b
    //   d: 1 × 1µs at +130s  → only in the third minute
    let mut x = batch("agg", BatchKind::Request, at(0, 0));
    let e = |n, key: &str, s, us| entry("agg", n, EntryType::Query, key, at(s, 0), Some(us));
    x.entries = vec![
        e(0, "a", 1, 10),
        e(1, "a", 2, 10),
        e(2, "a", 3, 10),
        e(3, "b", 4, 500),
        e(4, "c", 5, 100),
        e(5, "c", 6, 900),
        e(6, "d", 130, 1),
        // Not aggregated: a log line, and a cache hit without a duration.
        entry("agg", 7, EntryType::Log, "log", at(7, 0), Some(1)),
        entry("agg", 8, EntryType::Cache, "nodur", at(8, 0), None),
    ];
    seed(store, vec![x.clone()]).await;
    let name = store.name();
    let fetch = |q: AggregateQuery| async move {
        store
            .aggregates(q.clone())
            .await
            .unwrap_or_else(|e| panic!("[{name}] aggregates({q:?}): {e}"))
    };
    let keys = |rows: &[Aggregate]| rows.iter().map(|a| a.key.clone()).collect::<Vec<_>>();

    // The oracle: the shared rollup, selected the shared way.
    for &period in aggregate::PERIODS {
        for order in [AggregateOrder::Count, AggregateOrder::Average, AggregateOrder::Max] {
            let q = agg_query(EntryType::Query, period, at(0, 0), order, 10);
            let expected = select_aggregates(aggregate::rollup(std::slice::from_ref(&x)), &q);
            assert_eq!(fetch(q.clone()).await, expected, "[{name}] {q:?}");
        }
    }

    let since = at(0, 0);
    let by_count = fetch(agg_query(EntryType::Query, 60, since, AggregateOrder::Count, 10)).await;
    assert_eq!(keys(&by_count), vec!["a", "c", "b", "d"], "[{name}] by count");
    let a = &by_count[0];
    assert_eq!((a.count, a.sum_us, a.max_us, a.period_s), (3, 30, 10, 60), "[{name}] a totals");
    assert_eq!(a.bucket_start, at(0, 0), "[{name}] a bucket");
    assert_eq!(a.entry_type, EntryType::Query);

    let by_avg = fetch(agg_query(EntryType::Query, 60, since, AggregateOrder::Average, 10)).await;
    assert_eq!(keys(&by_avg), vec!["b", "c", "a", "d"], "[{name}] by average");

    let by_max = fetch(agg_query(EntryType::Query, 60, since, AggregateOrder::Max, 2)).await;
    assert_eq!(keys(&by_max), vec!["c", "b"], "[{name}] by max, limited");

    // `since` inside the second minute starts at that minute's bucket.
    let late = fetch(agg_query(EntryType::Query, 60, at(90, 0), AggregateOrder::Count, 10)).await;
    assert_eq!(keys(&late), vec!["d"], "[{name}] since");
    assert_eq!(late[0].bucket_start, at(120, 0));

    // `since` inside the first minute includes it.
    let early = fetch(agg_query(EntryType::Query, 60, at(30, 0), AggregateOrder::Count, 10)).await;
    assert_eq!(early.len(), 4, "[{name}] since rounds down to its bucket");

    // On the hour, everything is one bucket.
    let hour = fetch(agg_query(EntryType::Query, 3600, since, AggregateOrder::Count, 10)).await;
    assert!(hour.iter().all(|a| a.bucket_start == at(0, 0) && a.period_s == 3600));

    assert!(fetch(agg_query(EntryType::Log, 60, since, AggregateOrder::Count, 10))
        .await
        .is_empty());
    assert!(fetch(agg_query(EntryType::Cache, 60, since, AggregateOrder::Count, 10))
        .await
        .is_empty());
    assert!(fetch(agg_query(EntryType::Job, 60, since, AggregateOrder::Count, 10))
        .await
        .is_empty());
}

/// Two writes landing in the same bucket merge: counts and sums add, the max
/// is the larger. Different periods stay apart.
pub async fn aggregates_merge_across_writes_into_one_bucket(store: &dyn Store) {
    let one = |id: &str, s, us| {
        let mut b = batch(id, BatchKind::Request, at(s, 0));
        b.entries = vec![entry(id, 0, EntryType::Request, "posts.index", at(s, 0), Some(us))];
        b
    };
    seed(store, vec![one("w1", 5, 300)]).await;
    store.store(vec![one("w2", 15, 100)]).await.expect("second write");
    store.store(vec![one("w3", 25, 700), one("w4", 65, 50)]).await.expect("third write");
    let name = store.name();

    let minute = store
        .aggregates(agg_query(EntryType::Request, 60, at(0, 0), AggregateOrder::Count, 10))
        .await
        .expect("aggregates");
    assert_eq!(minute.len(), 1, "[{name}] one key: {minute:?}");
    let m = &minute[0];
    assert_eq!((m.count, m.sum_us, m.max_us), (4, 1_150, 700), "[{name}] merged across buckets");
    let expected: crate::aggregate::Histogram =
        [300u64, 100, 700, 50].into_iter().fold(Default::default(), |mut h, us| {
            *h.entry(crate::aggregate::slot(us)).or_insert(0) += 1;
            h
        });
    assert_eq!(m.histogram, expected, "[{name}] histograms merge across writes and buckets");

    let first_minute = store
        .aggregates(agg_query(EntryType::Request, 60, at(0, 0), AggregateOrder::Count, 10))
        .await
        .expect("aggregates");
    assert_eq!(first_minute[0].bucket_start, at(0, 0));

    let second_minute = store
        .aggregates(agg_query(EntryType::Request, 60, at(60, 0), AggregateOrder::Count, 10))
        .await
        .expect("aggregates");
    assert_eq!(
        second_minute.iter().map(|a| (a.count, a.sum_us, a.max_us)).collect::<Vec<_>>(),
        vec![(1, 50, 50)],
        "[{name}] the second minute is its own bucket"
    );

    let ten = store
        .aggregates(agg_query(EntryType::Request, 600, at(0, 0), AggregateOrder::Count, 10))
        .await
        .expect("aggregates");
    assert_eq!(
        ten.iter().map(|a| (a.count, a.sum_us, a.max_us)).collect::<Vec<_>>(),
        vec![(4, 1_150, 700)],
        "[{name}] the ten-minute bucket holds all four"
    );
}

/// `store_counting` adds the counted aggregates — with no batch to store, and
/// alongside batches that are — and stores none of the counted batches.
pub async fn counted_aggregates_add_without_storing_batches(store: &dyn Store) {
    let name = store.name();
    seed(store, Vec::new()).await;
    let request =
        |id: &str, s, us| entry(id, 0, EntryType::Request, "posts.index", at(s, 0), Some(us));

    let counted = crate::aggregate::rollup_entries(&[request("c1", 5, 200)]);
    store.store_counting(Vec::new(), counted).await.expect("count only");
    assert!(ids(store, BatchQuery::default()).await.is_empty(), "[{name}] counted, not stored");

    let mut kept = batch("k1", BatchKind::Request, at(15, 0));
    kept.entries = vec![request("k1", 15, 400)];
    let counted = crate::aggregate::rollup_entries(&[request("c2", 25, 600)]);
    store.store_counting(vec![kept], counted).await.expect("store and count");
    assert_eq!(ids(store, BatchQuery::default()).await, vec!["k1"], "[{name}] only the kept one");

    let minute = store
        .aggregates(agg_query(EntryType::Request, 60, at(0, 0), AggregateOrder::Count, 10))
        .await
        .expect("aggregates");
    assert_eq!(
        minute.iter().map(|a| (a.count, a.sum_us, a.max_us)).collect::<Vec<_>>(),
        vec![(3, 1_200, 600)],
        "[{name}] kept and counted together"
    );
    assert_eq!(minute[0].histogram.values().sum::<u64>(), 3, "[{name}] all three timed");
}

/// The health API's rollups — [`RequestFacet`](EntryType::RequestFacet),
/// [`JobFacet`](EntryType::JobFacet), [`RumView`](EntryType::RumView) and
/// [`RumError`](EntryType::RumError) — are aggregate rows like any other:
/// rolled up from a stored batch's request, and from counted ones; written as
/// given, with their JSON keys, counter slots past the durations' and a
/// Unix second in `max_us`; merged across writes; pruned and cleared with
/// the rest.
pub async fn rollups_are_kept_merged_and_pruned_like_any_aggregate(store: &dyn Store) {
    let name = store.name();
    seed(store, Vec::new()).await;
    let served = |id: &str, s, status: u16, us| {
        let mut e = entry(id, 0, EntryType::Request, "posts.index", at(s, 0), Some(us));
        e.content = json!({
            "http.request.method": "GET",
            "http.response.status_code": status,
            "rainier.route.name": "posts.index",
        });
        e
    };
    // A kept batch rolls its request into a facet; a counted one adds to it.
    let mut kept = batch("f1", BatchKind::Request, at(5, 0));
    kept.entries = vec![served("f1", 5, 200, 100)];
    let counted =
        aggregate::rollup_entries(&[served("f2", 15, 200, 300), served("f3", 25, 503, 900)]);
    store.store_counting(vec![kept], counted).await.expect("store and count");
    let mut facets =
        store.aggregate_rows(EntryType::RequestFacet, 60, at(0, 0)).await.expect("rows");
    facets.sort_by(|a, b| a.key.cmp(&b.key));
    assert_eq!(
        facets.iter().map(|r| (r.key.as_str(), r.count, r.sum_us, r.max_us)).collect::<Vec<_>>(),
        vec![("GET 2xx posts.index", 2, 400, 300), ("GET 5xx posts.index", 1, 900, 900)],
        "[{name}] request facets, kept and counted"
    );
    assert_eq!(facets[0].histogram.values().sum::<u64>(), 2, "[{name}] facets are timed");

    // Rows written as the RUM ingest writes them, twice into one bucket.
    let view_key = r#"["/posts/{id}","Safari","iOS","mobile","4g","NZ"]"#;
    let error_key = json!([
        "x is \"undefined\" — ünïcode",
        "https://app/app.js",
        7,
        "/posts/{id}",
        "Safari",
        "iOS",
        "mobile",
        "4g",
        "NZ"
    ])
    .to_string();
    let rum = |views, last_seen, errors| {
        vec![
            Aggregate {
                bucket_start: at(60, 0),
                period_s: 60,
                entry_type: EntryType::RumView,
                key: view_key.to_string(),
                count: views,
                sum_us: 0,
                max_us: 0,
                histogram: [(aggregate::slot(1_800_000), views), (6144, errors), (6145, 3)]
                    .into_iter()
                    .collect(),
            },
            Aggregate {
                bucket_start: at(60, 0),
                period_s: 60,
                entry_type: EntryType::RumError,
                key: error_key.clone(),
                count: errors,
                sum_us: 0,
                max_us: last_seen,
                histogram: Default::default(),
            },
        ]
    };
    let second = u64::try_from(T0).expect("a positive instant");
    store.store_counting(Vec::new(), rum(1, second + 61, 2)).await.expect("first report");
    store.store_counting(Vec::new(), rum(2, second + 75, 1)).await.expect("second report");
    let views = store.aggregate_rows(EntryType::RumView, 60, at(0, 0)).await.expect("rows");
    assert_eq!(views.len(), 1, "[{name}] one view row: {views:?}");
    assert_eq!((views[0].key.as_str(), views[0].count), (view_key, 3), "[{name}] views add");
    assert_eq!(
        views[0].histogram,
        [(aggregate::slot(1_800_000), 3), (6144, 3), (6145, 6)].into_iter().collect(),
        "[{name}] metrics and counters add, slot for slot"
    );
    let errors = store.aggregate_rows(EntryType::RumError, 60, at(0, 0)).await.expect("rows");
    assert_eq!(errors.len(), 1, "[{name}] one error row");
    assert_eq!(
        (errors[0].key.as_str(), errors[0].count, errors[0].max_us),
        (error_key.as_str(), 3, second + 75),
        "[{name}] counts add, the last sighting is the latest"
    );
    assert!(
        store.aggregate_rows(EntryType::Request, 60, at(0, 0)).await.expect("rows").len() == 1,
        "[{name}] the route's own row is still one"
    );

    // Pruned with every other aggregate.
    store.prune(at(-3_600, 0), at(120, 0)).await.expect("prune");
    for t in EntryType::ROLLUPS {
        assert!(
            store.aggregate_rows(*t, 60, at(-3_600, 0)).await.expect("rows").is_empty(),
            "[{name}] {t} pruned"
        );
    }
    let counted = aggregate::rollup_entries(&[served("f4", 200, 200, 1)]);
    store.store_counting(Vec::new(), counted).await.expect("count");
    store.clear().await.expect("clear");
    assert!(
        store
            .aggregate_rows(EntryType::RequestFacet, 60, at(-3_600, 0))
            .await
            .expect("rows")
            .is_empty(),
        "[{name}] cleared"
    );
}

/// Prune removes old batches (their entries and tags too) and old aggregate
/// buckets, each by its own cutoff, and counts only batches.
pub async fn prune_cuts_batches_and_aggregates_independently(store: &dyn Store) {
    let mut batches = sample();
    // One more request, in the third minute, so a 60s bucket survives a prune
    // of the first.
    let mut late = batch("late", BatchKind::Request, at(130, 0));
    late.entries = vec![entry("late", 0, EntryType::Request, "posts.index", at(130, 0), Some(42))];
    batches.push(late);
    seed(store, batches).await;
    let name = store.name();

    // Batches before b3; aggregates untouched (cutoff before everything).
    let pruned = store.prune(at(30, 3), at(-3_600, 0)).await.expect("prune");
    assert_eq!(pruned, 2, "[{name}] two batches pruned");
    assert_eq!(ids(store, BatchQuery::default()).await, vec!["late", "b5", "b4", "b3"]);
    assert_eq!(store.batch("b1").await.expect("batch"), None, "[{name}] b1 gone");
    assert!(
        ids(store, BatchQuery { tag: Some("failed".into()), ..Default::default() })
            .await
            .is_empty(),
        "[{name}] pruned tags gone"
    );
    assert!(
        store.entries(EntryType::Query, None, 10).await.expect("entries").is_empty(),
        "[{name}] pruned entries gone"
    );
    let q = agg_query(EntryType::Query, 60, at(-3_600, 0), AggregateOrder::Count, 10);
    assert_eq!(
        store.aggregates(q.clone()).await.expect("agg").len(),
        3,
        "[{name}] aggregates kept"
    );

    // Aggregates before the second minute; no batches (cutoff before all).
    let pruned = store.prune(at(-3_600, 0), at(60, 0)).await.expect("prune");
    assert_eq!(pruned, 0, "[{name}] no batches pruned");
    assert_eq!(ids(store, BatchQuery::default()).await.len(), 4, "[{name}] batches kept");
    assert!(store.aggregates(q).await.expect("agg").is_empty(), "[{name}] old buckets gone");
    let requests = store
        .aggregates(agg_query(EntryType::Request, 60, at(-3_600, 0), AggregateOrder::Count, 10))
        .await
        .expect("agg");
    assert_eq!(
        requests.iter().map(|a| (a.key.as_str(), a.count, a.bucket_start)).collect::<Vec<_>>(),
        vec![("posts.index", 1, at(120, 0))],
        "[{name}] the third minute survives"
    );
    // Hour and ten-minute buckets start at T0, before the cutoff: gone.
    assert!(store
        .aggregates(agg_query(EntryType::Request, 3600, at(-3_600, 0), AggregateOrder::Count, 10))
        .await
        .expect("agg")
        .is_empty());

    // Pruning everything.
    let pruned = store.prune(at(10_000, 0), at(10_000, 0)).await.expect("prune");
    assert_eq!(pruned, 4, "[{name}] the rest");
    assert!(ids(store, BatchQuery::default()).await.is_empty());
}

/// [`Store::clear`] leaves nothing: no batches, entries or aggregates.
pub async fn clear_removes_everything(store: &dyn Store) {
    seed(store, sample()).await;
    let name = store.name();
    store.clear().await.expect("clear");

    assert!(ids(store, BatchQuery::default()).await.is_empty(), "[{name}] batches");
    assert_eq!(store.batch("b1").await.expect("batch"), None, "[{name}] batch");
    assert!(store.entries(EntryType::Request, None, 10).await.expect("entries").is_empty());
    for &period in aggregate::PERIODS {
        let q = agg_query(EntryType::Request, period, at(-3_600, 0), AggregateOrder::Count, 10);
        assert!(store.aggregates(q).await.expect("agg").is_empty(), "[{name}] aggregates");
    }

    // And it is usable afterwards.
    store.store(sample()).await.expect("store after clear");
    assert_eq!(ids(store, BatchQuery::default()).await.len(), 5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_default_and_cap() {
        assert_eq!(effective_limit(None), 50);
        assert_eq!(effective_limit(Some(10)), 10);
        assert_eq!(effective_limit(Some(10_000)), 200);
    }

    #[test]
    fn the_sample_summaries_say_what_the_table_says() {
        let s = sample();
        assert!(s[1].has_exception && s[2].has_slow);
        assert_eq!(s[1].counts().get(&EntryType::Query), Some(&2));
        assert!(matches(
            &BatchQuery { tag: Some("vip".into()), ..Default::default() },
            &s[4].summarize()
        ));
    }

    #[test]
    fn average_ties_break_by_key() {
        let row = |key: &str, count, sum_us| Aggregate {
            bucket_start: at(0, 0),
            period_s: 60,
            entry_type: EntryType::Query,
            key: key.into(),
            count,
            sum_us,
            max_us: sum_us,
            histogram: Default::default(),
        };
        let q = agg_query(EntryType::Query, 60, at(0, 0), AggregateOrder::Average, 10);
        let got =
            select_aggregates(vec![row("z", 2, 1000), row("a", 1, 500), row("m", 1, 501)], &q);
        assert_eq!(got.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(), vec!["m", "a", "z"]);
    }
}
