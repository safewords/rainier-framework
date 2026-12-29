//! What Lookout records: [`Entry`] values, grouped into a [`Batch`] per unit
//! of work (a request, a job, a command, a scheduled task).
//!
//! These types are the contract between the recorder ([`crate::subscriber`]), the
//! stores ([`crate::store`]) and the dashboard ([`crate::http`]). They are all
//! `Serialize + Deserialize`: a store may keep them as JSON.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// What kind of thing an entry records.
///
/// Each corresponds to a watcher that can be toggled in
/// [`LookoutConfig`](crate::config::LookoutConfig).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EntryType {
    /// An HTTP request handled by the kernel (`http.server.request`).
    Request,
    /// A database query (`db.query`).
    Query,
    /// A cache operation (`cache.*`).
    Cache,
    /// An outgoing HTTP call (`http.client.request`).
    HttpClient,
    /// A queued job's run (`queue.process`) or dispatch (`queue.publish`).
    Job,
    /// Mail being sent (`mail.send`).
    Mail,
    /// A notification being sent (`notification.send`).
    Notification,
    /// An event dispatched on the bus (`event.dispatch`).
    Event,
    /// A scheduled task (`schedule.task`).
    ScheduledTask,
    /// A console command (`console.command`).
    Command,
    /// A failure reported on the bus (`ExceptionReported`).
    Exception,
    /// A log line at or above the configured level.
    Log,
    /// A model created, updated or deleted.
    Model,
    /// A template render (`view.render`).
    View,
    /// A broadcast or socket operation.
    Broadcast,
    /// A session load or save (`session.*`).
    Session,
    /// An authentication attempt (`auth.attempt`).
    AuthAttempt,
    /// Derived: a run of near-identical queries — an N+1.
    NPlusOne,
    /// Derived: something that crossed its slow threshold.
    Slow,
    /// Anything else a custom watcher records.
    Custom,
    /// Rolled up, never an entry: every request counted by route, method and
    /// status class. See [`facets`](crate::facets).
    RequestFacet,
    /// Rolled up, never an entry: every job run counted by job and outcome.
    /// See [`facets`](crate::facets).
    JobFacet,
    /// Rolled up, never an entry: real users' page views and their vitals,
    /// by page, browser, system, device, connection and country. See
    /// [`rum_rollup`](crate::rum_rollup).
    RumView,
    /// Rolled up, never an entry: script errors from real users' browsers,
    /// by message, file and line and the same dimensions as
    /// [`RumView`](Self::RumView). See [`rum_rollup`](crate::rum_rollup).
    RumError,
    /// Rolled up, never an entry: every outbound HTTP call counted by the
    /// host it went to and its status class — who this service calls, how
    /// often, how fast, how often it fails. See [`facets`](crate::facets).
    CallFacet,
    /// Rolled up, never an entry: every queue's job runs by outcome, their
    /// waits, its dispatches, and the workers' samples of its depth, running
    /// jobs and slots. See [`queues`](crate::queues).
    QueueFacet,
    /// Rolled up, never an entry: every process's samples of its database
    /// pools, and what the server says about the application's connections.
    /// See [`database`](crate::database).
    DatabaseFacet,
    /// Rolled up, never an entry: every cache operation counted by cache,
    /// operation, outcome and key group, and the growth of every cache's
    /// counters. See [`caches`](crate::caches).
    CacheFacet,
    /// Rolled up, never an entry: every cache's size and what it is, sampled
    /// every few seconds. See [`caches`](crate::caches).
    CacheGauge,
}

impl EntryType {
    /// Every entry type, in declaration order.
    pub const ALL: &'static [EntryType] = &[
        EntryType::Request,
        EntryType::Query,
        EntryType::Cache,
        EntryType::HttpClient,
        EntryType::Job,
        EntryType::Mail,
        EntryType::Notification,
        EntryType::Event,
        EntryType::ScheduledTask,
        EntryType::Command,
        EntryType::Exception,
        EntryType::Log,
        EntryType::Model,
        EntryType::View,
        EntryType::Broadcast,
        EntryType::Session,
        EntryType::AuthAttempt,
        EntryType::NPlusOne,
        EntryType::Slow,
        EntryType::Custom,
        EntryType::RequestFacet,
        EntryType::JobFacet,
        EntryType::RumView,
        EntryType::RumError,
        EntryType::CallFacet,
        EntryType::QueueFacet,
        EntryType::DatabaseFacet,
        EntryType::CacheFacet,
        EntryType::CacheGauge,
    ];

    /// The types that exist only as aggregate rows — no watcher records an
    /// entry of one, and no setting turns one on or off. They are written
    /// whenever Lookout is on and read by the health API
    /// (`/api/health`, `/api/requests`, `/api/rum/*`).
    pub const ROLLUPS: &'static [EntryType] = &[
        EntryType::RequestFacet,
        EntryType::JobFacet,
        EntryType::RumView,
        EntryType::RumError,
        EntryType::CallFacet,
        EntryType::QueueFacet,
        EntryType::DatabaseFacet,
        EntryType::CacheFacet,
        EntryType::CacheGauge,
    ];

    /// Whether this type exists only as aggregate rows. See
    /// [`ROLLUPS`](Self::ROLLUPS).
    #[must_use]
    pub fn is_rollup(self) -> bool {
        Self::ROLLUPS.contains(&self)
    }

    /// The `snake_case` name used in storage, config and the API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            EntryType::Request => "request",
            EntryType::Query => "query",
            EntryType::Cache => "cache",
            EntryType::HttpClient => "http_client",
            EntryType::Job => "job",
            EntryType::Mail => "mail",
            EntryType::Notification => "notification",
            EntryType::Event => "event",
            EntryType::ScheduledTask => "scheduled_task",
            EntryType::Command => "command",
            EntryType::Exception => "exception",
            EntryType::Log => "log",
            EntryType::Model => "model",
            EntryType::View => "view",
            EntryType::Broadcast => "broadcast",
            EntryType::Session => "session",
            EntryType::AuthAttempt => "auth_attempt",
            EntryType::NPlusOne => "n_plus_one",
            EntryType::Slow => "slow",
            EntryType::Custom => "custom",
            EntryType::RequestFacet => "request_facet",
            EntryType::JobFacet => "job_facet",
            EntryType::RumView => "rum_view",
            EntryType::RumError => "rum_error",
            EntryType::CallFacet => "call_facet",
            EntryType::QueueFacet => "queue_facet",
            EntryType::DatabaseFacet => "database_facet",
            EntryType::CacheFacet => "cache_facet",
            EntryType::CacheGauge => "cache_gauge",
        }
    }

    /// Parse the `snake_case` name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.as_str() == name)
    }
}

impl std::fmt::Display for EntryType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One recorded thing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique within the batch; stores may assign their own row id besides.
    pub id: String,
    /// The batch this belongs to — the trace id.
    pub batch_id: String,
    /// What kind of thing this is.
    #[serde(rename = "type")]
    pub entry_type: EntryType,
    /// The span this came from, when it came from one.
    pub span_id: Option<String>,
    /// The parent span, for drawing the waterfall.
    pub parent_span_id: Option<String>,
    /// The family key: what makes entries "the same thing" — the sanitised
    /// SQL, the route name or pattern, the job name, the exception
    /// fingerprint. Human-readable and possibly long; a store hashes it to
    /// index it. Aggregates are keyed by it.
    pub family_hash: Option<String>,
    /// A one-line summary for lists: `SELECT * FROM posts WHERE id = ?`,
    /// `GET /posts/{post} 200`, `SendInvoice`.
    pub summary: String,
    /// When it started.
    pub occurred_at: DateTime<Utc>,
    /// How long it took, when it has a duration.
    pub duration_us: Option<u64>,
    /// Tags for filtering: `slow`, `failed`, `user:42`, `route:posts.show`.
    pub tags: Vec<String>,
    /// The type-specific payload, already redacted.
    pub content: serde_json::Value,
}

impl Entry {
    /// The key this entry is aggregated and grouped under: its
    /// [`family_hash`](Self::family_hash), or its summary when it has none.
    #[must_use]
    pub fn family_key(&self) -> &str {
        self.family_hash.as_deref().unwrap_or(&self.summary)
    }
}

/// A short, stable id for one family of one type — sixteen hex digits.
///
/// What the dashboard puts in a URL instead of the key itself, which for a
/// query is its SQL. FNV-1a over `type`, a newline and `key`: the same
/// function the dashboard's script computes, so either side can make one, and
/// the same everywhere for the same family, across pods and restarts.
///
/// ```
/// use rainier_lookout::entry::{family_id, EntryType};
///
/// let id = family_id(EntryType::Query, "SELECT 1");
/// assert_eq!(id.len(), 16);
/// assert_eq!(id, family_id(EntryType::Query, "SELECT 1"));
/// assert_ne!(id, family_id(EntryType::Slow, "SELECT 1"));
/// ```
#[must_use]
pub fn family_id(entry_type: EntryType, key: &str) -> String {
    crate::cases::case_id(&format!("{}\n{key}", entry_type.as_str()))
}

/// What started a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BatchKind {
    /// An HTTP request.
    Request,
    /// A queued job.
    Job,
    /// A console command.
    Command,
    /// A scheduled task.
    ScheduledTask,
    /// Work outside any of those — a background task, boot.
    Other,
    /// A request as the browser that made it saw it: a real user monitoring
    /// report, on the same trace as the request's own batch. See
    /// [`rum`](crate::rum).
    Browser,
    /// A page view in a visitor's browser: its load, its route changes, its
    /// script errors and long tasks — what the browser did, rather than what
    /// it asked the API. Real user monitoring; see [`rum`](crate::rum).
    Page,
}

/// Everything recorded for one unit of work, kept or discarded as a whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    /// Unique per batch: the trace id and the root span's id. A job shares
    /// its trace with the request that queued it, so the trace id alone
    /// would make the job's batch overwrite the request's.
    pub id: String,
    /// The trace id. The same for a request and every job it queued, via the
    /// propagated `traceparent` — filter on it to see the whole chain.
    pub trace_id: String,
    /// What started it.
    pub kind: BatchKind,
    /// A one-line summary: `GET /posts/{post} 200`, `job SendInvoice`.
    pub summary: String,
    /// The matched route's name, for a request.
    pub route_name: Option<String>,
    /// The matched route's pattern, for a request.
    pub route_pattern: Option<String>,
    /// The request method.
    pub method: Option<String>,
    /// The response status.
    pub status: Option<u16>,
    /// The guard that authenticated the request, if any.
    pub guard: Option<String>,
    /// The authenticated user's id, if any.
    pub user_id: Option<String>,
    /// How long the whole unit took.
    pub duration_us: u64,
    /// Whether any entry is an exception.
    pub has_exception: bool,
    /// Whether any entry crossed a slow threshold.
    pub has_slow: bool,
    /// The host (`HOSTNAME`) that recorded it.
    pub host: Option<String>,
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// Batch-level tags (the union of the entries' and the batch's own).
    pub tags: Vec<String>,
    /// The entries, in the order they started.
    pub entries: Vec<Entry>,
}

impl Batch {
    /// How many entries of each type the batch holds — for list views.
    #[must_use]
    pub fn counts(&self) -> BTreeMap<EntryType, usize> {
        let mut counts = BTreeMap::new();
        for entry in &self.entries {
            *counts.entry(entry.entry_type).or_insert(0) += 1;
        }
        counts
    }

    /// The batch without its entries, for list views.
    #[must_use]
    pub fn summarize(&self) -> BatchSummary {
        BatchSummary {
            id: self.id.clone(),
            trace_id: self.trace_id.clone(),
            kind: self.kind,
            summary: self.summary.clone(),
            route_name: self.route_name.clone(),
            method: self.method.clone(),
            status: self.status,
            guard: self.guard.clone(),
            user_id: self.user_id.clone(),
            duration_us: self.duration_us,
            has_exception: self.has_exception,
            has_slow: self.has_slow,
            host: self.host.clone(),
            started_at: self.started_at,
            tags: self.tags.clone(),
            counts: self.counts(),
        }
    }
}

/// A batch without its entries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchSummary {
    /// See [`Batch::id`].
    pub id: String,
    /// See [`Batch::trace_id`].
    pub trace_id: String,
    /// See [`Batch::kind`].
    pub kind: BatchKind,
    /// See [`Batch::summary`].
    pub summary: String,
    /// See [`Batch::route_name`].
    pub route_name: Option<String>,
    /// See [`Batch::method`].
    pub method: Option<String>,
    /// See [`Batch::status`].
    pub status: Option<u16>,
    /// See [`Batch::guard`].
    pub guard: Option<String>,
    /// See [`Batch::user_id`].
    pub user_id: Option<String>,
    /// See [`Batch::duration_us`].
    pub duration_us: u64,
    /// See [`Batch::has_exception`].
    pub has_exception: bool,
    /// See [`Batch::has_slow`].
    pub has_slow: bool,
    /// See [`Batch::host`].
    pub host: Option<String>,
    /// See [`Batch::started_at`].
    pub started_at: DateTime<Utc>,
    /// See [`Batch::tags`].
    pub tags: Vec<String>,
    /// How many entries of each type.
    pub counts: BTreeMap<EntryType, usize>,
}

/// A rolled-up measurement: how many times `key` of `entry_type` happened in
/// a bucket, and how long it took in total and at worst.
///
/// What makes "slowest routes over the last week" cheap after the raw entries
/// are pruned.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Aggregate {
    /// The bucket's start.
    pub bucket_start: DateTime<Utc>,
    /// The bucket's length, in seconds (60, 600, 3600).
    pub period_s: u32,
    /// What was measured.
    pub entry_type: EntryType,
    /// The thing measured: a route name, a sanitised SQL, a job name.
    pub key: String,
    /// How many times.
    pub count: u64,
    /// Total duration, in microseconds.
    pub sum_us: u64,
    /// Worst duration, in microseconds.
    pub max_us: u64,
    /// How the durations were spread, for percentiles: see
    /// [`Histogram`](crate::aggregate::Histogram). Empty for rows written
    /// before histograms were kept, and for exceptions without a duration.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub histogram: crate::aggregate::Histogram,
}
