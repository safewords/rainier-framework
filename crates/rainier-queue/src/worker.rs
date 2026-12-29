//! The [`Worker`] loop, and the events it fires.
//!
//! # Events
//!
//! With [`with_events`](Worker::with_events), every job publishes
//! [`JobProcessing`] before it runs and then exactly one of
//! [`JobProcessed`], [`JobReleased`] (failed, with attempts left) or
//! [`JobFailed`] (failed on its last attempt). They are informational, so
//! they are **published**, not dispatched: listeners run after the worker
//! has moved on, each on its own thread, and one that fails is logged and
//! reported without the job ever seeing it. Every attempt is also a unit of
//! work with a [`JobRan`](crate::JobRan) — see [`crate::events`]. The two failure events carry
//! the failure twice: [`error`](JobFailed::error), the `Display` form that is
//! also what the queue stores, and [`exception`](JobFailed::exception), the
//! structured [`Exception`] — kind, status, cause chain, backtrace, and
//! whether it was a panic.
//!
//! # Exception reporting
//!
//! Every failed **attempt** — released or final — is reported as a
//! [`JobAttemptFailed`] saying which job, its id, queue and connection, which
//! attempt it was (counting from 1), and whether it was the last. It goes to
//! the [`Reporter`] given with [`with_reporter`](Worker::with_reporter), or to
//! the process-wide reporter ([`rainier_events::report::install`]) without
//! one. Every way a job fails takes this path: an error returned from
//! `handle`, a panic (reported with [`Exception::panic`] set, and the stack
//! when the panic hook captured one), a timeout, a payload that no longer
//! deserialises into its type, a job name nothing registered, and a
//! Kubernetes pod that failed.
//!
//! The report is made before the job is settled with the broker, so a failure
//! is still reported when the broker then refuses the release or the fail.
//!
//! The worker also reports, as a [`QueueOperationFailed`], each failure it
//! would otherwise only log:
//!
//! | `operation` | What failed |
//! |---|---|
//! | `"ack"` | acknowledging a job that **succeeded** — it will run again |
//! | `"release"` | putting a failed job back for a retry |
//! | `"fail"` | recording a job that ran out of attempts |
//! | `"reserve"` | reserving, when the worker rides the failure out and retries |
//! | `"release_uniqueness"` | releasing a finished job's `unique_id` lock |
//! | `"size"` | sampling a queue's depth, with the `telemetry` feature |
//!
//! A reserve failure that ends the run (see
//! [`max_consecutive_errors`](WorkerOptions::max_consecutive_errors)) is not
//! reported here: it is returned from [`run`](Worker::run), to whoever ran it.
//!
//! A reporting listener that fails is logged and ignored; it never changes
//! what happens to the job.
//!
//! ## Jobs that run in a Kubernetes pod
//!
//! A job routed to [`with_kubernetes`](Worker::with_kubernetes) runs in a pod
//! of its own, and the pod is usually the same binary booting the same
//! application — with its own process-wide reporter. Whatever the pod
//! reports, and what the worker reports about the same attempt, then reach
//! the bus twice, from two processes. So the worker's [`JobAttemptFailed`]
//! for such an attempt carries the Kubernetes Job's name in
//! [`meta.extra`](rainier_events::ReportMeta::extra) under
//! `"kubernetes_job"` — the same name the pod sees in its
//! `RAINIER_K8S_JOB_NAME` environment variable and its `HOSTNAME` prefix — so
//! a listener can tell the two apart, or drop one:
//!
//! ```
//! # use rainier_events::report::JobAttemptFailed;
//! # use std::sync::Arc;
//! # let events = rainier_events::Dispatcher::new();
//! events.listen(|failed: Arc<JobAttemptFailed>| async move {
//!     if let Some(pod) = failed.meta.extra.get("kubernetes_job") {
//!         // The worker's view of an attempt that ran in `pod`.
//!         # let _ = pod;
//!     }
//!     Ok(())
//! });
//! ```
//!
//! [`run_single_job`](crate::run_single_job), the pod-side entry point,
//! reports nothing itself: it returns the job's error for the pod's `main` to
//! turn into an exit code. A pod reports the attempt's failure only if the
//! application's own `main` does — for instance by running it as a console
//! command, which reports a failed command.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rainier_cache::LockManager;
use rainier_container::Container;
use rainier_events::report::{FailureEvent, JobAttemptFailed, QueueOperationFailed};
use rainier_events::{Dispatcher, Exception, Reporter};
use rainier_support::{Error, Result};

use crate::job::{JobContext, JobRegistry, QueuedJob};
use crate::queue::Queue;

/// Fired before a job runs.
#[derive(Debug, Clone)]
pub struct JobProcessing {
    /// The job about to run.
    pub job: QueuedJob,
}

/// Fired after a job succeeds.
#[derive(Debug, Clone)]
pub struct JobProcessed {
    /// The job that ran.
    pub job: QueuedJob,
    /// How long `handle` took.
    pub duration: Duration,
}

/// Fired when a job fails but has attempts left.
#[derive(Debug, Clone)]
pub struct JobReleased {
    /// The job going back on the queue.
    pub job: QueuedJob,
    /// How long before it may run again.
    pub delay: Duration,
    /// Why it failed, in its `Display` form — the same text the worker logs.
    ///
    /// Kept for compatibility; [`exception`](Self::exception) carries the
    /// same failure with its kind, cause chain and backtrace.
    pub error: String,
    /// Why it failed, structured. [`Exception::panic`] is set when the job
    /// panicked rather than returned an error.
    pub exception: Exception,
}

/// Fired when a job fails on its last attempt.
#[derive(Debug, Clone)]
pub struct JobFailed {
    /// The job that gave up.
    pub job: QueuedJob,
    /// Why it failed, in its `Display` form — the same text the queue stores
    /// as the failed job's error.
    ///
    /// Kept for compatibility; [`exception`](Self::exception) carries the
    /// same failure with its kind, cause chain and backtrace.
    pub error: String,
    /// Why it failed, structured. [`Exception::panic`] is set when the job
    /// panicked rather than returned an error.
    pub exception: Exception,
}

/// One failed attempt, in the two forms the failure path needs.
#[derive(Debug)]
struct JobFailure {
    /// What the queue stores, the log prints, and the events'
    /// `error` field carries. Unchanged from before reporting existed.
    message: String,
    /// What the reporter and the events' `exception` field carry.
    exception: Exception,
}

impl JobFailure {
    /// Boxed, because an [`Exception`] is large and this rides in the `Err`
    /// of every handler's result.
    fn boxed(cause: impl Into<Self>) -> Box<Self> {
        Box::new(cause.into())
    }
}

impl From<Error> for JobFailure {
    fn from(error: Error) -> Self {
        Self { message: error.to_string(), exception: Exception::from_error(error) }
    }
}

impl From<CaughtPanic> for JobFailure {
    fn from(panic: CaughtPanic) -> Self {
        Self {
            // The wording the failed-job record has always had.
            message: format!("the job panicked: {}", panic.message),
            exception: Exception::panic(panic.message, panic.backtrace),
        }
    }
}

/// What one turn of the loop did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing was waiting.
    Idle,
    /// A job ran and succeeded.
    Processed,
    /// A job failed and went back on the queue.
    Released,
    /// A job failed for the last time.
    Failed,
}

/// Drop a finished job out of its queue's in-flight count.
///
/// Removed at zero rather than left, so the map holds only what is running and
/// a long run does not accumulate an entry per queue it has ever touched.
/// How many of each queue's jobs a run has in flight: the run loop's, shared
/// with the sampler that reports it.
#[derive(Debug, Clone, Default)]
struct Running(Arc<std::sync::Mutex<BTreeMap<String, usize>>>);

impl Running {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, usize>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn started(&self, queue: &str) {
        *self.lock().entry(queue.to_string()).or_insert(0) += 1;
    }

    fn finished(&self, queue: &str) {
        let mut running = self.lock();
        if let Some(count) = running.get_mut(queue) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                running.remove(queue);
            }
        }
    }

    fn get(&self, queue: &str) -> u64 {
        self.lock().get(queue).copied().unwrap_or(0) as u64
    }

    fn snapshot(&self) -> BTreeMap<String, usize> {
        self.lock().clone()
    }
}

/// Record one finished job against the run's statistics.
///
/// A free function so the run loop can call it from inside a `select!` arm,
/// where a `&mut self` method on the worker would borrow across the branch.
///
/// An error here is the *processing* failing rather than the broker, so it
/// does not touch the consecutive-error count: that budget exists for a broker
/// that cannot be reached, and spending it on jobs that ran and failed would
/// end a healthy worker for doing its job.
fn tally(stats: &mut WorkerStats, outcome: Result<Outcome>) {
    match outcome {
        Ok(Outcome::Idle) => stats.idles += 1,
        Ok(Outcome::Processed) => stats.processed += 1,
        Ok(Outcome::Released) => stats.released += 1,
        Ok(Outcome::Failed) => stats.failed += 1,
        Err(error) => {
            tracing::warn!(error = %error.message(), "a job could not be processed");
            stats.errors += 1;
        }
    }
}

/// When a job was reserved, and how long the driver took to hand it over.
///
/// Measured on every reservation — an `Instant` and a clock read — because the
/// alternative is threading a feature flag through the run loop. Only the
/// `telemetry` feature reads it.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "telemetry"), allow(dead_code))]
struct Reservation {
    at: DateTime<Utc>,
    took: Duration,
}

/// What running one job measured, for the span and the observer.
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "telemetry"), allow(dead_code))]
struct Ran {
    /// The handler, or the pod — not the acknowledgement.
    handle: Duration,
    /// The delay before the next attempt, when it was released.
    backoff: Option<Duration>,
    /// Whether it ran past its timeout.
    timed_out: bool,
    /// A Kubernetes job's create-to-running latency.
    pod_start: Option<Duration>,
    /// A Kubernetes job's container run time.
    pod_run: Option<Duration>,
    /// The Kubernetes Job's name, when the job ran in a pod — so the report
    /// of a failed attempt can say which pod's report it duplicates.
    kubernetes_job: Option<String>,
}

/// Run one driver call that settles a job — acknowledge, release, fail — in
/// its own span with the `telemetry` feature, so a slow `XACK` or a contended
/// `DELETE` is not mistaken for a slow handler.
///
/// A macro rather than a function because a span's name has to be a constant:
/// it is baked into a static callsite.
macro_rules! settle {
    ($name:literal, $operation:literal, $call:expr) => {{
        #[cfg(feature = "telemetry")]
        {
            let span = rainier_support::span!(
                $name,
                otel.name = $operation,
                messaging.operation.type = "settle",
                messaging.operation.name = $operation,
            );
            let traced = span.clone();
            // Built here, so the `async move` takes the future — which only
            // borrows the job — rather than the job itself.
            let call = $call;
            tracing::Instrument::instrument(
                async move { rainier_support::telemetry::record_result(&traced, call.await) },
                span,
            )
            .await
        }

        #[cfg(not(feature = "telemetry"))]
        {
            $call.await
        }
    }};
}

/// Whole milliseconds, as a span attribute records them.
#[cfg(feature = "telemetry")]
fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Aborts a background task when dropped — the depth sampler, which must not
/// outlive the run that started it.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How a worker behaves.
#[derive(Debug, Clone)]
pub struct WorkerOptions {
    /// The queues to serve, in priority order — earlier ones are drained
    /// first, which is how a `high` queue gets ahead of `default`.
    pub queues: Vec<String>,
    /// How long to wait before looking again when every queue is empty.
    pub sleep: Duration,
    /// The longest an idle worker waits between looks, when it backs off.
    ///
    /// `None` (the default) waits [`sleep`](Self::sleep) every time. With a
    /// ceiling, each empty look in a row doubles the wait from `sleep` up to
    /// it, and the first job resets it — so a queue that is empty for an hour
    /// is asked a few times a minute rather than every second, at the cost of a
    /// job that arrives after a long quiet waiting up to the ceiling to start.
    /// For a database-backed queue every look is a query; that is what this
    /// saves.
    pub max_idle_sleep: Option<Duration>,
    /// Stop after this many jobs. `None` runs forever.
    pub max_jobs: Option<u64>,
    /// Stop as soon as the queues are empty, rather than waiting for more.
    pub stop_when_empty: bool,
    /// Give up on a job that runs longer than this.
    ///
    /// The **lowest** authority of the four: it applies to a job whose queue
    /// declared no timeout and which declared none itself. See
    /// [`timeout_override`](Self::timeout_override) for the whole order.
    pub timeout: Option<Duration>,

    /// An operator's timeout, which outranks every declaration.
    ///
    /// # The order, highest first
    ///
    /// 1. this;
    /// 2. [`Job::TIMEOUT`](crate::Job::TIMEOUT);
    /// 3. [`queue_timeouts`](Self::queue_timeouts), from
    ///    [`QueueDeclaration::timeout`](crate::QueueDeclaration::timeout);
    /// 4. [`timeout`](Self::timeout).
    ///
    /// # Why an override exists at all, having been refused before
    ///
    /// It used to be that nothing could overrule a job's own limit, on the
    /// grounds that a flag which could would make the declaration a decoy.
    /// That is the right default and it is still what 2–4 express. What it
    /// left no room for is the operator at a terminal: draining a backlog
    /// where every job is known to be slow, or pinning a limit down to
    /// reproduce a hang. Those are not the deployment disagreeing with the
    /// application, they are somebody deliberately taking the wheel.
    ///
    /// So the distinction is *who is asking*, and the answer is: only an
    /// explicit `--timeout`. A chart that passes one by habit turns every
    /// declaration into a decoy again — which is exactly why one application's stopped.
    ///
    /// `Some(None)` is `--timeout=0`: run with no limit at all. The nesting is
    /// load-bearing, because "no override given" and "overridden to
    /// unlimited" are different answers and a single `Option` cannot hold
    /// both.
    pub timeout_override: Option<Option<Duration>>,

    /// A per-queue timeout, from each queue's declaration.
    ///
    /// Beaten by a job's own limit and by an operator's `--timeout`; beats the
    /// worker's default. Queues not named here fall through to
    /// [`timeout`](Self::timeout).
    ///
    /// A `BTreeMap` so a `Debug` of the options reads the same way twice.
    pub queue_timeouts: BTreeMap<String, Duration>,
    /// Stop once the worker has been running this long.
    ///
    /// A long-lived process accumulates whatever it leaks — memory,
    /// connections, file descriptors. Recycling on a clock is the blunt but
    /// reliable answer, and it pairs with `max_jobs`: whichever limit is
    /// reached first ends the run, and the supervisor starts a fresh worker.
    ///
    /// `None` runs until stopped.
    pub max_time: Option<Duration>,
    /// A floor on how many attempts a job gets.
    ///
    /// Individual jobs carry their own `max_attempts`, chosen when they are
    /// dispatched. This raises that for jobs that did not ask for more, so a
    /// worker can be told "retry anything up to three times" without every
    /// dispatch site having to say so.
    ///
    /// It only ever raises. A job that explicitly asked for more attempts than
    /// this keeps them — the worker is expressing a default, not a ceiling.
    pub tries: Option<u32>,
    /// How many **consecutive** broker failures to ride out before giving up.
    ///
    /// Reserving a job talks to the broker, and a broker has outages: a
    /// failover, a resharding, a shard whose master is briefly gone. None of
    /// those are the worker's fault and all of them end. Exiting on the first
    /// one hands the problem to the supervisor, which restarts into the same
    /// outage, backs off, and ends up running the worker for a smaller and
    /// smaller fraction of the time exactly when the backlog is growing.
    ///
    /// Consecutive, so this is not a budget that a long-lived worker slowly
    /// spends on unrelated blips; one success resets it.
    pub max_consecutive_errors: u32,
    /// The longest the wait between broker retries grows to.
    pub max_error_backoff: Duration,

    /// How many jobs this worker runs at once. `1` is one at a time.
    ///
    /// # What this is, precisely
    ///
    /// Concurrency, not parallelism. The jobs run as futures on this worker's
    /// own task, so a job that `await`s — an HTTP call, a query, an upload —
    /// yields and lets the others progress, and a job that computes without
    /// awaiting holds them all until it finishes. That is still strictly
    /// better than one at a time, which holds them *and* the reserve loop, but
    /// CPU-bound work belongs in `spawn_blocking` either way.
    ///
    /// Spawning each job as its own task would give real parallelism and is
    /// deliberately not done: it needs `'static` jobs and a shared worker, and
    /// the failure it would buy — a panicking task detaching from the run that
    /// is supposed to be counting it — is worse than the limit above.
    ///
    /// # Scoped container bindings become per-*batch*
    ///
    /// The worker flushes the container's scoped bindings when nothing is in
    /// flight, so with `concurrency: 1` they are per-job exactly as before.
    /// Above that they are shared by whatever runs together, because a flush
    /// when one job finished would pull state out from under its neighbours.
    /// An application that needs per-job state under concurrency should carry
    /// it in the job's own payload rather than the container.
    pub concurrency: usize,

    /// A per-queue ceiling, within [`concurrency`](Self::concurrency).
    ///
    /// One worker serves every queue on a connection, so without this the
    /// connection's limit is the only one there is and a slow queue can fill
    /// every slot. A queue named here is reserved from only while it has fewer
    /// than its own limit in flight; the worker waits for one of *its* jobs to
    /// finish rather than skipping ahead, which is what makes the number a
    /// limit rather than a suggestion.
    ///
    /// Queues not named here are bounded only by `concurrency`. A `BTreeMap`
    /// so a `Debug` of the options reads the same way twice.
    pub queue_limits: BTreeMap<String, usize>,

    /// How often a running job's reservation is renewed ([`Queue::renew`]),
    /// so a job that runs longer than its connection's
    /// reservation keeps its claim — while a job whose worker really died is
    /// still reclaimed one reservation after its last renewal.
    ///
    /// Without it the Redis driver's `XAUTOCLAIM` hands any job idle past the
    /// reservation (90 s by default) to the next worker that asks, still
    /// running: the job runs twice at once, and a Kubernetes job launches a
    /// second pod, because the redelivery counts as a new attempt and the
    /// attempt is part of the pod's name.
    ///
    /// Default 30 s, a third of the shortest default reservation. Keep it
    /// well under the connection's reservation. `None` never renews, which
    /// is what every worker did before this existed. A driver that does not
    /// reclaim on an idle timer ignores renewals.
    pub renew_every: Option<Duration>,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        Self {
            queues: vec!["default".to_string()],
            sleep: Duration::from_secs(1),
            max_idle_sleep: None,
            max_jobs: None,
            stop_when_empty: false,
            timeout: Some(Duration::from_secs(60)),
            timeout_override: None,
            queue_timeouts: BTreeMap::new(),
            max_time: None,
            tries: None,
            // Around eight minutes of a broker being unreachable, given the
            // default one-second sleep and thirty-second ceiling. Long enough
            // to sit through a cluster failover without noticing; short
            // enough that a worker pointed at a broker that is never coming
            // back still exits and says so.
            max_consecutive_errors: 20,
            max_error_backoff: Duration::from_secs(30),
            // One at a time, which is what this worker has always done. A
            // default above 1 would change the failure behaviour of every
            // existing deployment on upgrade, silently.
            concurrency: 1,
            queue_limits: BTreeMap::new(),
            renew_every: Some(Duration::from_secs(30)),
        }
    }
}

impl WorkerOptions {
    /// Renew a running job's reservation this often — see
    /// [`renew_every`](Self::renew_every). `None` never renews.
    #[must_use]
    pub fn renew_every(mut self, every: Option<Duration>) -> Self {
        self.renew_every = every.filter(|d| !d.is_zero());
        self
    }

    /// Serve these queues, in priority order.
    #[must_use]
    pub fn queues(mut self, queues: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.queues = queues.into_iter().map(Into::into).collect();
        self
    }

    /// Wait this long between polls of an empty queue.
    #[must_use]
    pub fn sleep(mut self, sleep: Duration) -> Self {
        self.sleep = sleep;
        self
    }

    /// Back off while idle: double the wait after each empty poll in a row, up
    /// to `max`. See [`max_idle_sleep`](Self::max_idle_sleep).
    #[must_use]
    pub fn idle_backoff(mut self, max: Duration) -> Self {
        self.max_idle_sleep = Some(max);
        self
    }

    /// The wait after `consecutive` empty polls in a row (the first is `1`).
    #[must_use]
    pub fn idle_sleep(&self, consecutive: u32) -> Duration {
        match self.max_idle_sleep {
            None => self.sleep,
            Some(max) => {
                let doublings = consecutive.saturating_sub(1).min(16);
                self.sleep.saturating_mul(1u32 << doublings).min(max.max(self.sleep))
            }
        }
    }

    /// Stop after `max` jobs — for a worker that should recycle periodically.
    #[must_use]
    pub fn max_jobs(mut self, max: u64) -> Self {
        self.max_jobs = Some(max);
        self
    }

    /// Run up to `concurrency` jobs at once.
    ///
    /// Clamped to at least one: a worker admitting zero jobs is a process that
    /// reports itself healthy and drains nothing, which is the failure this
    /// crate spends the most effort avoiding.
    #[must_use]
    pub fn concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency.max(1);
        self
    }

    /// Cap `queue` at `limit` jobs at once, within the worker's own
    /// concurrency.
    ///
    /// Clamped to at least one, for the same reason: a queue admitting zero is
    /// drained by nobody while the worker reports itself healthy.
    #[must_use]
    pub fn queue_limit(mut self, queue: impl Into<String>, limit: usize) -> Self {
        self.queue_limits.insert(queue.into(), limit.max(1));
        self
    }

    /// Return as soon as there is nothing left to do.
    #[must_use]
    pub fn stop_when_empty(mut self) -> Self {
        self.stop_when_empty = true;
        self
    }

    /// Abandon a job that exceeds this duration, unless something more
    /// specific said otherwise.
    ///
    /// The worker's own default. To overrule a declaration, use
    /// [`override_timeout`](Self::override_timeout).
    #[must_use]
    pub fn timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }

    /// Overrule every declared timeout, including each job's own.
    ///
    /// For an operator taking the wheel — draining a backlog, reproducing a
    /// hang. `None` means no limit at all. Not for a chart: see
    /// [`WorkerOptions::timeout_override`].
    #[must_use]
    pub fn override_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout_override = Some(timeout);
        self
    }

    /// Abandon a job from `queue` after `timeout`, unless the job says
    /// otherwise.
    ///
    /// Set from [`QueueDeclaration::timeout`](crate::QueueDeclaration::timeout)
    /// when the worker is planned; naming it here is what a test or a
    /// hand-built worker does.
    #[must_use]
    pub fn queue_timeout(mut self, queue: impl Into<String>, timeout: Duration) -> Self {
        self.queue_timeouts.insert(queue.into(), timeout);
        self
    }

    /// Stop once the worker has run this long, so a supervisor can replace it.
    #[must_use]
    pub fn max_time(mut self, max_time: Duration) -> Self {
        self.max_time = Some(max_time);
        self
    }

    /// Give every job at least this many attempts.
    ///
    /// Raises a job's own `max_attempts` if it asked for fewer; never lowers
    /// one that asked for more.
    #[must_use]
    pub fn tries(mut self, tries: u32) -> Self {
        self.tries = Some(tries);
        self
    }

    /// Give up after this many back-to-back broker failures.
    ///
    /// One is the old behaviour: exit as soon as the broker refuses once.
    #[must_use]
    pub fn max_consecutive_errors(mut self, max: u32) -> Self {
        self.max_consecutive_errors = max.max(1);
        self
    }

    /// Cap the wait between broker retries.
    #[must_use]
    pub fn max_error_backoff(mut self, backoff: Duration) -> Self {
        self.max_error_backoff = backoff;
        self
    }

    /// How many attempts this job actually gets under these options.
    #[must_use]
    pub fn attempts_for(&self, job_max_attempts: u32) -> u32 {
        job_max_attempts.max(self.tries.unwrap_or(0)).max(1)
    }

    /// How long to wait after `consecutive` back-to-back broker failures.
    ///
    /// Doubles from [`sleep`](Self::sleep), capped at
    /// [`max_error_backoff`](Self::max_error_backoff). Backing off matters as
    /// much as not exiting: a worker that retried a dead shard in a tight loop
    /// would answer an outage with load, and every replica would do it at
    /// once.
    #[must_use]
    pub fn error_backoff(&self, consecutive: u32) -> Duration {
        let doublings = consecutive.saturating_sub(1).min(16);
        self.sleep.saturating_mul(1u32 << doublings).min(self.max_error_backoff)
    }
}

/// What a worker run did in total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkerStats {
    /// Jobs that succeeded.
    pub processed: u64,
    /// Jobs that failed but were retried.
    pub released: u64,
    /// Jobs that gave up.
    pub failed: u64,
    /// Turns of the loop that found nothing.
    pub idles: u64,
    /// Turns of the loop the broker refused.
    ///
    /// Not a job outcome — nothing was reserved, so nothing ran. Counted
    /// because a run that processed a hundred jobs and swallowed nine hundred
    /// broker failures is not the healthy run its other three numbers
    /// describe.
    pub errors: u64,
}

impl WorkerStats {
    /// How many jobs finished, one way or the other.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.processed + self.failed
    }
}

/// Pulls jobs off a queue and runs them.
pub struct Worker {
    queue: Arc<dyn Queue>,
    registry: Arc<JobRegistry>,
    container: Arc<Container>,
    events: Option<Arc<Dispatcher>>,
    /// Where failed attempts are reported. See
    /// [`with_reporter`](Self::with_reporter).
    reporter: Option<Reporter>,
    /// The connection name reports carry. See
    /// [`with_connection`](Self::with_connection).
    connection: Option<String>,
    options: WorkerOptions,
    stopping: AtomicBool,
    /// Where a finished job's [`unique_id`](crate::Job::unique_id) lock is
    /// released.
    ///
    /// `None` means uniqueness is not enforced here, and a job carrying a key
    /// simply keeps its lock until `UNIQUE_FOR` expires — degraded rather than
    /// broken.
    locks: Option<LockManager>,
    /// Hands off a reserved job to a Kubernetes `batch/v1 Job` pod when
    /// its [`crate::Job::kubernetes`] returns `Some`.
    ///
    /// `None` means every reserved job runs in-process on the worker,
    /// even if it opts in — the right fallback for local dev, CI, and
    /// non-Kubernetes runtimes. Set this on a cluster-deployed worker
    /// via [`with_kubernetes`](Self::with_kubernetes) and the dispatcher
    /// is consulted ONCE per reservation, before `handle()`, with no cost
    /// on the ordinary queue path (jobs that don't opt in skip the
    /// extractor entirely in the registry).
    #[cfg(feature = "kubernetes")]
    k8s_runner: Option<Arc<crate::kubernetes::KubernetesDispatcher>>,
    /// Where job timings and sampled depths are reported. See
    /// [`with_observer`](Self::with_observer).
    #[cfg(feature = "telemetry")]
    observer: Option<Arc<dyn crate::telemetry::QueueObserver>>,
    /// How often each queue is sampled — its depth, and this worker's jobs
    /// on it — while an observer or an event bus is set.
    depth_interval: Option<Duration>,
}

impl Worker {
    /// Enforce [`unique_id`](crate::Job::unique_id) releases with `locks`.
    ///
    /// The same manager the dispatching side uses, or the release will not find
    /// the key. `Worker::from_manager` wires it for you.
    #[must_use]
    pub fn with_locks(mut self, locks: LockManager) -> Self {
        self.locks = Some(locks);
        self
    }

    /// A worker serving `queue`, running the jobs `registry` knows.
    pub fn new(
        queue: Arc<dyn Queue>,
        registry: Arc<JobRegistry>,
        container: Arc<Container>,
    ) -> Self {
        Self {
            queue,
            registry,
            container,
            events: None,
            reporter: None,
            connection: None,
            locks: None,
            options: WorkerOptions::default(),
            stopping: AtomicBool::new(false),
            #[cfg(feature = "kubernetes")]
            k8s_runner: None,
            #[cfg(feature = "telemetry")]
            observer: None,
            depth_interval: Some(Duration::from_secs(15)),
        }
    }

    /// Report every job's timings, and each queue's sampled depth, to
    /// `observer`.
    ///
    /// `queue:work` sets one over the application's `Metrics` registry when
    /// one is bound — see `rainier_framework::observability`.
    #[cfg(feature = "telemetry")]
    #[must_use]
    pub fn with_observer(mut self, observer: Arc<dyn crate::telemetry::QueueObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// How often to sample each queue while an observer or an event bus is
    /// set — fifteen seconds by default, `None` to not sample at all.
    ///
    /// A sample is one [`Queue::size`] call per queue,
    /// on its own task and its own clock: never on a job's path, and never
    /// once per job. Every worker replica samples, so the backlog is read
    /// `replicas × queues` times per interval — cheap for Redis (`XLEN` +
    /// `ZCARD`) and SQS (one attribute read), a `COUNT` for the database
    /// driver, and an offset lookup per partition for Kafka.
    ///
    /// Each sample goes to the observer's [`depth`](crate::QueueObserver::depth)
    /// and, with [`with_events`](Self::with_events), onto the bus as a
    /// [`QueueSampled`](crate::QueueSampled) — the depth with this worker's
    /// running jobs and its slots for the queue, which is what Lookout's
    /// queue view reads.
    #[must_use]
    pub fn sample_depth_every(mut self, interval: Option<Duration>) -> Self {
        self.depth_interval = interval.filter(|interval| !interval.is_zero());
        self
    }

    /// Launch jobs whose [`crate::Job::kubernetes`] returns
    /// `Some` as one-shot `batch/v1 Job` pods via `runner`, and watch them
    /// to their terminal state inside the worker's own concurrency slot.
    ///
    /// Dispatching is unchanged — jobs still land in the ordinary queue
    /// backend, `jobs` rows still get written, `failed_jobs` still records
    /// terminal failures. What this adds is: the worker, having reserved
    /// a job, chooses between running it in-process (ordinary) or
    /// launching + watching a pod (opt-in). The queue's retries, timeouts,
    /// and bookkeeping cover both paths equally, because the pod watch
    /// returns success/failure the way `handle()` does.
    #[cfg(feature = "kubernetes")]
    #[must_use]
    pub fn with_kubernetes(mut self, runner: Arc<crate::kubernetes::KubernetesDispatcher>) -> Self {
        self.k8s_runner = Some(runner);
        self
    }

    /// Fire lifecycle events through `events`.
    #[must_use]
    pub fn with_events(mut self, events: Arc<Dispatcher>) -> Self {
        self.events = Some(events);
        self
    }

    /// Report every failure through `reporter`.
    ///
    /// Each failed attempt — released for a retry or failed for good — is
    /// reported as a [`JobAttemptFailed`] naming the job, its id, queue and
    /// connection, which attempt it was, and whether it was the last. Panics
    /// are reported as panics, with the stack when the panic hook captured
    /// one. A broker that refuses to settle a job is reported as a
    /// [`QueueOperationFailed`]. See the [module docs](self).
    ///
    /// Without one, the same reports go to the process-wide reporter
    /// ([`rainier_events::report::install`]), and nowhere when none is
    /// installed. Independent of [`with_events`](Self::with_events): the
    /// reporter dispatches on its own dispatcher.
    #[must_use]
    pub fn with_reporter(mut self, reporter: Reporter) -> Self {
        self.reporter = Some(reporter);
        self
    }

    /// The reporter set with [`with_reporter`](Self::with_reporter), if one
    /// was.
    pub fn reporter(&self) -> Option<&Reporter> {
        self.reporter.as_ref()
    }

    /// Name the connection this worker drains, for its reports.
    ///
    /// Without one, reports carry the driver's own label (`"redis"`, `"sqs"`,
    /// `"database"`, …) — which cannot tell two connections on the same
    /// driver apart.
    #[must_use]
    pub fn with_connection(mut self, name: impl Into<String>) -> Self {
        self.connection = Some(name.into());
        self
    }

    /// The connection name reports carry: the one set with
    /// [`with_connection`](Self::with_connection), else the driver's label.
    pub fn connection(&self) -> &str {
        self.connection.as_deref().unwrap_or_else(|| self.queue.name())
    }

    /// Configure the loop.
    #[must_use]
    pub fn with_options(mut self, options: WorkerOptions) -> Self {
        self.options = options;
        self
    }

    /// Ask the loop to stop after the job in flight.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }

    /// Whether a stop has been requested.
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Reserve and run one job from the first queue that has one.
    pub async fn run_next(&self) -> Result<Outcome> {
        match self.reserve_next().await? {
            Some((job, reservation)) => self.process(job, reservation).await,
            None => Ok(Outcome::Idle),
        }
    }

    /// Reserve from the first queue that has anything, in priority order.
    ///
    /// Split out from [`run_next`](Self::run_next) so the run loop can hold
    /// several jobs in flight: reserving and processing are one turn at
    /// `concurrency: 1` and separate ones above it.
    async fn reserve_next(&self) -> Result<Option<(QueuedJob, Reservation)>> {
        self.reserve_within(&BTreeMap::new()).await
    }

    /// Reserve from the first queue that has anything and is under its own
    /// limit, in priority order.
    ///
    /// A queue at its limit is **skipped, not waited on**: the worker moves to
    /// the next one rather than idling, which is the difference between a cap
    /// that shapes the mix and a cap that stalls the whole worker. Waiting
    /// happens where it belongs — in the run loop, once nothing can be
    /// reserved at all.
    async fn reserve_within(
        &self,
        in_flight: &BTreeMap<String, usize>,
    ) -> Result<Option<(QueuedJob, Reservation)>> {
        for queue in &self.options.queues {
            if let Some(limit) = self.options.queue_limits.get(queue) {
                if in_flight.get(queue).copied().unwrap_or(0) >= *limit {
                    continue;
                }
            }

            let started = std::time::Instant::now();
            if let Some(job) = self.reserve_one(queue).await? {
                let reservation = Reservation { at: Utc::now(), took: started.elapsed() };
                return Ok(Some((job, reservation)));
            }
        }
        Ok(None)
    }

    /// One driver round-trip for one queue.
    ///
    /// Its span is at `DEBUG`, unlike every other queue span: an idle worker
    /// polls several times a second, and a span per empty poll would bury the
    /// jobs in noise under the default `info` filter. The time a reservation
    /// that **found** a job took is on that job's `queue.process` span as
    /// `rainier.queue.reserve_ms`, at the level everything else is.
    async fn reserve_one(&self, queue: &str) -> Result<Option<QueuedJob>> {
        #[cfg(feature = "telemetry")]
        {
            let span = tracing::debug_span!(
                "queue.reserve",
                otel.name = %format!("receive {queue}"),
                otel.kind = "consumer",
                messaging.system = crate::telemetry::messaging_system(self.queue.name()),
                messaging.operation.type = "receive",
                messaging.destination.name = %queue,
                rainier.queue.found = tracing::field::Empty,
                otel.status_code = tracing::field::Empty,
                error.type = tracing::field::Empty,
            );
            let traced = span.clone();
            return tracing::Instrument::instrument(
                async move {
                    let result = rainier_support::telemetry::record_result(
                        &traced,
                        self.queue.reserve(queue).await,
                    );
                    if let Ok(found) = &result {
                        traced.record("rainier.queue.found", found.is_some());
                    }
                    result
                },
                span,
            )
            .await;
        }

        #[cfg(not(feature = "telemetry"))]
        self.queue.reserve(queue).await
    }

    /// Sample each queue on its own interval, until dropped: its depth to
    /// the observer, and the depth with this worker's running jobs and slots
    /// onto the bus. `None` when nobody would hear a sample.
    fn sample_depth(&self, running: Running) -> Option<AbortOnDrop> {
        #[cfg(feature = "telemetry")]
        let observer = self.observer.clone();
        #[cfg(feature = "telemetry")]
        let observed = observer.is_some();
        #[cfg(not(feature = "telemetry"))]
        let observed = false;
        let events = self.events.clone();
        if !observed && events.is_none() {
            return None;
        }
        let interval = self.depth_interval?;
        let queue = Arc::clone(&self.queue);
        let queues = self.options.queues.clone();
        let reporter = self.reporter.clone();
        let connection = self.connection().to_string();
        let concurrency = self.options.concurrency.max(1);
        let capacity: BTreeMap<String, u64> = queues
            .iter()
            .map(|name| {
                let limit = self.options.queue_limits.get(name).copied().unwrap_or(concurrency);
                (name.clone(), limit.min(concurrency) as u64)
            })
            .collect();

        Some(AbortOnDrop(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            // A sample that comes late is still a sample; a burst of them to
            // catch up is three reads of the same backlog.
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                for name in &queues {
                    let depth = match queue.size(name).await {
                        Ok(depth) => {
                            #[cfg(feature = "telemetry")]
                            if let Some(observer) = &observer {
                                observer.depth(name, depth);
                            }
                            Some(depth)
                        }
                        // Debug, not warn: a driver that cannot answer
                        // cheaply answers the same way every interval.
                        Err(error) => {
                            tracing::debug!(
                                queue = %name,
                                error = %error.message(),
                                "could not sample the queue's depth"
                            );
                            let failure = QueueOperationFailed::new(
                                crate::reporting::snapshot(&error),
                                Some(connection.clone()),
                                Some(name.clone()),
                                "size",
                                None,
                            );
                            crate::reporting::report_to(reporter.as_ref(), failure).await;
                            None
                        }
                    };
                    if let Some(events) = &events {
                        let busy = running.get(name);
                        events.publish_activity_with(|| crate::events::QueueSampled {
                            queue: name.clone(),
                            driver: queue.name().to_string(),
                            depth,
                            busy,
                            capacity: capacity.get(name).copied().unwrap_or(1),
                            interval,
                        });
                    }
                }
            }
        })))
    }

    /// Run until stopped, drained, or the job limit is reached.
    ///
    /// Between jobs the worker flushes the container's **scoped** bindings, so
    /// one job cannot leak per-request-shaped state into the next. That is the
    /// long-running-process hazard a per-request framework never has to think
    /// about.
    ///
    /// # A broker failure is not the end of the run
    ///
    /// Reserving a job can fail for reasons that have nothing to do with the
    /// worker or the job: the broker is failing over, a shard has no master,
    /// the network blinked. This used to propagate, which ended the process —
    /// and under an orchestrator that is a restart, into the same outage, with
    /// a backoff that grows each time. A queue whose consumers are in
    /// `CrashLoopBackOff` is not being consumed at all, and it stays that way
    /// for minutes after the broker itself is healthy again.
    ///
    /// So a failure here is logged, waited out (see
    /// [`error_backoff`](WorkerOptions::error_backoff)) and retried, and only
    /// [`max_consecutive_errors`](WorkerOptions::max_consecutive_errors)
    /// back-to-back failures end the run. It is the same judgement already
    /// made for a panicking job and for a uniqueness lock that will not
    /// release: what the worker can survive, it survives.
    pub async fn run(&self) -> Result<WorkerStats> {
        use futures_util::stream::{FuturesUnordered, StreamExt};

        let mut stats = WorkerStats::default();
        let started = std::time::Instant::now();
        let mut consecutive_errors: u32 = 0;
        let mut consecutive_idles: u32 = 0;

        // How many of each queue's jobs are running, so a per-queue limit can
        // be checked before reserving. Kept beside the futures rather than in
        // the worker, because it is the run's state and two concurrent runs of
        // the same worker would otherwise share a count neither owns. The
        // sampler reads it too.
        let running = Running::default();

        // Off the job path entirely: its own task, its own clock, stopped when
        // this run ends.
        let _sampler = self.sample_depth(running.clone());

        let concurrency = self.options.concurrency.max(1);
        let mut in_flight = FuturesUnordered::new();

        loop {
            // Whether the run is finishing. Separated from "break now",
            // because work already reserved has to be drained either way: a
            // job dropped mid-flight is a job that stays reserved until its
            // reservation lapses, which is the slowest possible way to fail.
            let finishing = self.is_stopping()
                || self
                    .options
                    .max_jobs
                    .is_some_and(|max| stats.total() + in_flight.len() as u64 >= max)
                // Checked between jobs, never mid-job: a worker that abandoned
                // work halfway through to meet a deadline would be a worse
                // problem than the leak the deadline exists to bound.
                || self.options.max_time.is_some_and(|max| {
                    let reached = started.elapsed() >= max;
                    if reached && in_flight.is_empty() {
                        tracing::info!(
                            max_time = ?self.options.max_time,
                            "worker reached its time limit"
                        );
                    }
                    reached
                });

            if finishing && in_flight.is_empty() {
                break;
            }

            // Fill the free slots before waiting on any of them, so a worker
            // with room does not sit on an idle socket while jobs queue up.
            if !finishing && in_flight.len() < concurrency {
                match self.reserve_within(&running.snapshot()).await {
                    Ok(Some((job, reservation))) => {
                        consecutive_errors = 0;
                        consecutive_idles = 0;
                        let queue = job.queue.clone();
                        running.started(&queue);
                        in_flight.push(async move {
                            let outcome = self.process(job, reservation).await;
                            (queue, outcome)
                        });
                        continue;
                    }
                    Ok(None) => {
                        consecutive_errors = 0;

                        // Nothing waiting *and* nothing running is the only
                        // true idle. With work in flight the queue being empty
                        // is not idleness, and counting it as such would make
                        // `--once` stop while jobs were still running.
                        if in_flight.is_empty() {
                            stats.idles += 1;
                            if self.options.stop_when_empty {
                                break;
                            }
                            self.container.flush_scoped();
                            consecutive_idles = consecutive_idles.saturating_add(1);
                            tokio::time::sleep(self.options.idle_sleep(consecutive_idles)).await;
                            continue;
                        }
                    }
                    Err(error) => {
                        stats.errors += 1;
                        consecutive_errors += 1;

                        // Still failing after the whole allowance: report it as
                        // the run's outcome rather than looping forever. A
                        // worker pointed at a broker that is genuinely gone
                        // should end and say why, not impersonate a healthy
                        // one.
                        if consecutive_errors >= self.options.max_consecutive_errors {
                            tracing::error!(
                                error = %error.message(),
                                consecutive = consecutive_errors,
                                "the broker has failed too many times in a row; giving up"
                            );
                            return Err(error);
                        }

                        let backoff = self.options.error_backoff(consecutive_errors);
                        tracing::warn!(
                            error = %error.message(),
                            consecutive = consecutive_errors,
                            ?backoff,
                            "could not reserve a job; retrying after a backoff"
                        );
                        // Ridden out, so nobody else hears of it. The one that
                        // ends the run is returned instead, and not reported
                        // here.
                        self.report_operation("reserve", None, &error).await;

                        // A broker that cannot be reached does not stop the
                        // jobs already running, so the backoff waits alongside
                        // them rather than instead of them.
                        if in_flight.is_empty() {
                            self.container.flush_scoped();
                            tokio::time::sleep(backoff).await;
                        } else {
                            tokio::select! {
                                () = tokio::time::sleep(backoff) => {}
                                Some((queue, outcome)) = in_flight.next() => {
                                    running.finished(&queue);
                                    tally(&mut stats, outcome);
                                }
                            }
                        }
                        continue;
                    }
                }
            }

            // Either the slots are full, or the run is finishing with work
            // still out. Both mean: wait for one to land.
            if let Some((queue, outcome)) = in_flight.next().await {
                running.finished(&queue);
                tally(&mut stats, outcome);
            }

            // Only with nothing in flight, or a finishing job would drop the
            // bindings its neighbours are still using. At `concurrency: 1`
            // this is every job, exactly as before.
            if in_flight.is_empty() {
                self.container.flush_scoped();
            }
        }

        Ok(stats)
    }

    /// One attempt at `job`, in its unit of work — see [`crate::events`].
    async fn process(&self, job: QueuedJob, reservation: Reservation) -> Result<Outcome> {
        let name = job.name.clone();
        let traceparent = job.traceparent.clone();
        crate::events::in_job_unit(
            self.events.as_ref(),
            &name,
            traceparent.as_deref(),
            |operation| self.attempt(job, reservation, operation),
        )
        .await
    }

    /// [`process`](Self::process) inside the attempt's unit, publishing its
    /// [`JobRan`](crate::events::JobRan) when it ends.
    async fn attempt(
        &self,
        job: QueuedJob,
        reservation: Reservation,
        operation: Option<u64>,
    ) -> Result<Outcome> {
        let started = std::time::Instant::now();
        // What the event names the job by, copied only for a listener.
        let heard = rainier_events::activity::has_activity_subscribers::<crate::events::JobRan>()
            .then(|| (job.name.clone(), job.queue.clone(), job.id.clone()));
        let (attempt, max_attempts) = (job.attempts, job.max_attempts);
        let wait = crate::telemetry::wait_time(&job, reservation.at);

        let mut ran = Ran::default();
        #[cfg(feature = "telemetry")]
        let result = self.process_traced(job, &reservation, wait, &mut ran).await;
        #[cfg(not(feature = "telemetry"))]
        let result = self.process_untraced(job, &mut ran).await;

        if let Some((name, queue, id)) = heard {
            let outcome = crate::telemetry::JobOutcome::of(&result, ran.timed_out);
            rainier_events::activity::publish_activity_with(|| crate::events::JobRan {
                name,
                queue,
                id,
                driver: self.queue.name().to_string(),
                attempt,
                max_attempts,
                outcome: outcome.as_str(),
                runner: if ran.kubernetes_job.is_some() { "kubernetes" } else { "in_process" },
                reserve: reservation.took,
                wait,
                backoff: ran.backoff,
                error: crate::events::error_of(&result),
                trace_id: crate::events::current_trace_id(),
                duration: started.elapsed(),
                operation,
            });
        }
        result
    }

    /// [`process`](Self::process) inside a `queue.process` span, reporting to
    /// the observer — see `rainier_queue::telemetry`.
    #[cfg(feature = "telemetry")]
    async fn process_traced(
        &self,
        job: QueuedJob,
        reservation: &Reservation,
        wait: Option<Duration>,
        ran: &mut Ran,
    ) -> Result<Outcome> {
        use crate::telemetry::{JobOutcome, JobTiming};
        use tracing::field::Empty;

        let driver = self.queue.name().to_string();

        let span = rainier_support::span!(
            "queue.process",
            otel.name = %format!("process {}", job.name),
            otel.kind = "consumer",
            messaging.system = crate::telemetry::messaging_system(&driver),
            messaging.operation.type = "process",
            messaging.destination.name = %job.queue,
            messaging.message.id = %job.id,
            rainier.job.name = %job.name,
            rainier.job.attempt = job.attempts,
            rainier.job.max_attempts = job.max_attempts,
            rainier.queue.reserve_ms = duration_ms(reservation.took),
            messaging.queue.wait_ms = Empty,
            rainier.job.runner = Empty,
            rainier.job.outcome = Empty,
            rainier.job.backoff_ms = Empty,
            trace_id = Empty,
        );
        if let Some(wait) = wait {
            span.record("messaging.queue.wait_ms", duration_ms(wait));
        }

        // The dispatch that queued it is this span's parent — set before the
        // span is first entered, which is when OpenTelemetry fixes it. And
        // anything the job calls joins the same trace.
        if let Some(parent) = &job.traceparent {
            rainier_otel::adopt(&span, parent);
        }
        // The trace this run belongs to: the dispatcher's; else the span's own,
        // when OpenTelemetry started one; else a new one. Recorded as
        // `trace_id` — what log lines and Lookout key a trace on, so a job's
        // batch sits in the trace of the request that queued it — and put in
        // force for what the job calls and queues, so a job a job dispatches
        // stays in it too, even when nothing upstream had a trace.
        let trace = job
            .traceparent
            .as_deref()
            .and_then(|header| rainier_request_tagging::TraceContext::parse(header).ok())
            .or_else(|| {
                rainier_request_tagging::propagation::for_span(&span)
                    .and_then(|header| rainier_request_tagging::TraceContext::parse(&header).ok())
            })
            .unwrap_or_else(|| rainier_request_tagging::TraceContext::start(true));
        span.record("trace_id", trace.trace_id());
        // And on the attempt's own unit, when it has one: a job joined into a
        // request keeps the request's trace.
        if let Some(unit) = rainier_events::Context::current_unit()
            .filter(|u| u.kind() == rainier_events::UnitKind::Job)
        {
            unit.set_trace(Some(trace.trace_id()), None);
        }
        let outbound = Some(rainier_request_tagging::propagation::child_of(&trace));

        let (queue, name, attempt) = (job.queue.clone(), job.name.clone(), job.attempts);
        if let Some(observer) = &self.observer {
            observer.started(&queue, &name);
        }

        let result = tracing::Instrument::instrument(
            rainier_request_tagging::propagation::scope(outbound, self.process_untraced(job, ran)),
            span.clone(),
        )
        .await;

        let outcome = JobOutcome::of(&result, ran.timed_out);
        span.record("rainier.job.outcome", outcome.as_str());
        if let Some(backoff) = ran.backoff {
            span.record("rainier.job.backoff_ms", duration_ms(backoff));
        }
        match &result {
            Err(error) => rainier_support::telemetry::record_error(&span, error),
            Ok(Outcome::Released | Outcome::Failed) => {
                span.record("otel.status_code", "ERROR");
                span.record("error.type", if ran.timed_out { "timeout" } else { "job_failed" });
            }
            Ok(_) => {}
        }

        if let Some(observer) = &self.observer {
            observer.finished(&JobTiming {
                queue,
                driver,
                job: name,
                attempt,
                outcome,
                wait,
                reserve: reservation.took,
                handle: ran.handle,
                backoff: ran.backoff,
                pod_start: ran.pod_start,
                pod_run: ran.pod_run,
            });
        }

        result
    }

    async fn process_untraced(&self, job: QueuedJob, ran: &mut Ran) -> Result<Outcome> {
        self.publish(|| JobProcessing { job: job.clone() });

        let context = Arc::new(JobContext::new(
            Arc::clone(&self.container),
            job.id.clone(),
            job.queue.clone(),
            job.attempts,
            job.max_attempts,
        ));

        let started = std::time::Instant::now();
        // Four answers to "how long may this run", most specific first.
        //
        // An operator's explicit `--timeout` is the only thing that overrules
        // a declaration, and it exists for the person at a terminal rather
        // than for a chart — see `WorkerOptions::timeout_override`. Below it
        // the job knows better than its queue, and the queue knows better than
        // the worker's blanket default, because a queue mostly exists to
        // gather work of one duration.
        let timeout = match self.options.timeout_override {
            Some(explicit) => explicit,
            None => self
                .registry
                .timeout_for(&job.name)
                .or_else(|| self.options.queue_timeouts.get(&job.queue).copied())
                .or(self.options.timeout),
        };

        let outcome = Box::pin(self.run_renewing(&job, &context, timeout, ran)).await;
        ran.handle = started.elapsed();

        match outcome {
            Ok(()) => {
                // The job succeeded and will run again: the one failure here
                // that nobody would otherwise hear about until it did.
                if let Err(error) = settle!("queue.ack", "ack", self.queue.acknowledge(&job)) {
                    self.report_operation("ack", Some(&job), &error).await;
                    return Err(error);
                }
                self.release_uniqueness(&job).await;

                let duration = started.elapsed();
                tracing::info!(job = %job.name, id = %job.id, ?duration, "job processed");
                self.publish(|| JobProcessed { job, duration });
                Ok(Outcome::Processed)
            }
            Err(failure) => self.handle_failure(job, failure, ran).await,
        }
    }

    /// Run `job`'s handler, choosing between the in-process queue runner
    /// and the Kubernetes `batch/v1 Job` runner based on whether the
    /// job's [`crate::Job::kubernetes`] returns `Some`
    /// AND this worker has a dispatcher configured.
    ///
    /// Returns the same shape regardless of path, so the caller's success /
    /// failure / retry / `failed_jobs` / reporting logic is identical for
    /// both. Every way an in-process job can fail — an error, a panic, a
    /// timeout, an unknown name, a payload that will not deserialise — comes
    /// out of here as a [`JobFailure`].
    /// A Kubernetes job's pod that ended without completing — deleted, failed,
    /// timed out — is a failure unless the job now says it may be skipped
    /// ([`Job::skip`](crate::Job::skip)): how an application cancels a job
    /// whose pod it has deleted, without the queue launching another.
    #[cfg(feature = "kubernetes")]
    async fn unless_skipped(
        &self,
        job: &QueuedJob,
        context: &Arc<JobContext>,
        result: Result<()>,
    ) -> Result<()> {
        if result.is_err()
            && self.registry.skip_for(&job.name, &job.payload, Arc::clone(context)).await
        {
            tracing::info!(
                job = %job.name,
                id = %job.id,
                "its kubernetes job ended early and the job no longer needs to run; acknowledged"
            );
            return Ok(());
        }
        result
    }

    /// [`run_handler`](Self::run_handler), renewing the job's reservation
    /// every [`WorkerOptions::renew_every`] until it returns. A renewal that
    /// fails is logged and the job carries on: the worst it costs is the
    /// duplicate run renewing exists to prevent, never this run.
    async fn run_renewing(
        &self,
        job: &QueuedJob,
        context: &Arc<JobContext>,
        timeout: Option<Duration>,
        ran: &mut Ran,
    ) -> std::result::Result<(), Box<JobFailure>> {
        let handler = Box::pin(self.run_handler(job, context, timeout, ran));
        let Some(every) = self.options.renew_every else {
            return handler.await;
        };
        tokio::pin!(handler);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                outcome = &mut handler => return outcome,
                _ = tick.tick() => {
                    if let Err(error) = self.queue.renew(job).await {
                        tracing::warn!(
                            job = %job.name,
                            id = %job.id,
                            error = %error.message(),
                            "could not renew the job's reservation; it may be reclaimed while still running"
                        );
                    }
                }
            }
        }
    }

    async fn run_handler(
        &self,
        job: &QueuedJob,
        context: &Arc<JobContext>,
        timeout: Option<Duration>,
        ran: &mut Ran,
    ) -> std::result::Result<(), Box<JobFailure>> {
        // A job that no longer needs to run is acknowledged unrun — see
        // `Job::skip`.
        if self.registry.skip_for(&job.name, &job.payload, Arc::clone(context)).await {
            tracing::info!(job = %job.name, id = %job.id, "skipped: the job no longer needs to run");
            return Ok(());
        }

        #[cfg(feature = "kubernetes")]
        {
            if let (Some(runner), Some(spec)) = (
                self.k8s_runner.as_ref(),
                self.registry.kubernetes_spec_for(&job.name, &job.payload),
            ) {
                tracing::info!(
                    job = %job.name,
                    id = %job.id,
                    attempt = job.attempts,
                    "routing job to kubernetes runner"
                );
                let attempt = kubernetes_attempt(job);
                ran.kubernetes_job =
                    Some(crate::kubernetes::kubernetes_name_for(&job.name, &job.id, attempt));

                #[cfg(feature = "telemetry")]
                {
                    tracing::Span::current().record("rainier.job.runner", "kubernetes");
                    let span = rainier_support::span!(
                        "queue.kubernetes",
                        otel.name = %format!("kubernetes {}", job.name),
                        rainier.job.name = %job.name,
                        rainier.k8s.pod_start_ms = tracing::field::Empty,
                        rainier.k8s.pod_run_ms = tracing::field::Empty,
                    );
                    let traced = span.clone();
                    let (result, pod) = tracing::Instrument::instrument(
                        runner.run_and_watch_measured(
                            &job.name,
                            &job.payload,
                            &spec,
                            &job.id,
                            attempt,
                            timeout,
                        ),
                        span,
                    )
                    .await;
                    if let Some(start) = pod.start {
                        traced.record("rainier.k8s.pod_start_ms", duration_ms(start));
                    }
                    if let Some(run) = pod.run {
                        traced.record("rainier.k8s.pod_run_ms", duration_ms(run));
                    }
                    ran.timed_out = pod.timed_out;
                    ran.pod_start = pod.start;
                    ran.pod_run = pod.run;
                    let result = self.unless_skipped(job, context, result).await;
                    return rainier_support::telemetry::record_result(&traced, result)
                        .map_err(JobFailure::boxed);
                }

                #[cfg(not(feature = "telemetry"))]
                {
                    let result = runner
                        .run_and_watch(&job.name, &job.payload, &spec, &job.id, attempt, timeout)
                        .await;
                    return self
                        .unless_skipped(job, context, result)
                        .await
                        .map_err(JobFailure::boxed);
                }
            }
        }

        #[cfg(feature = "telemetry")]
        tracing::Span::current().record("rainier.job.runner", "in_process");

        // Guarded, so a panic fails this job rather than the worker — see
        // [`CatchPanic`].
        let run = CatchPanic(self.registry.run(job, Arc::clone(context)));
        let outcome = match timeout {
            Some(timeout) => {
                if let Ok(result) = tokio::time::timeout(timeout, run).await {
                    result
                } else {
                    ran.timed_out = true;
                    Ok(Err(Error::internal(format!("the job exceeded its {timeout:?} timeout"))))
                }
            }
            None => run.await,
        };
        match outcome {
            Ok(result) => result.map_err(JobFailure::boxed),
            Err(panic) => Err(JobFailure::boxed(panic)),
        }
    }

    /// Release a finished job's uniqueness lock, if it held one.
    ///
    /// Deliberately **not** released when a job is merely *released for
    /// retry* — it is still pending, and a duplicate dispatched in the gap is
    /// exactly what uniqueness is meant to drop.
    ///
    /// A failure here is logged rather than propagated: the job is done, and
    /// turning "the cache blinked" into "the job failed" would re-run work that
    /// already succeeded. The lock expires on its own.
    async fn release_uniqueness(&self, job: &QueuedJob) {
        let (Some(key), Some(locks)) = (&job.unique_key, &self.locks) else { return };

        // The key comes out of the envelope, and the release below is forced.
        // Only this job's own uniqueness lock may be named: anything else is
        // somebody's lock (a scheduler overlap, an application mutex) that a
        // crafted envelope would be asking this worker to break.
        if !key.starts_with(&format!("queue:unique:{}:", job.name)) {
            tracing::warn!(job = %job.name, key = %key, "ignored a uniqueness key that is not this job's");
            return;
        }

        // `force_release`, because the token belongs to the process that
        // dispatched this — long gone, and it never handed it over. Nothing
        // else takes this key.
        if let Err(e) = locks.lock(key.clone(), Duration::from_secs(1)).force_release().await {
            tracing::warn!(
                job = %job.name,
                key,
                error = %e.message(),
                "could not release the uniqueness lock; it will expire on its TTL"
            );
            // Until it does, every dispatch of this id is dropped as a
            // duplicate.
            self.report_operation("release_uniqueness", Some(job), &e).await;
        }
    }

    async fn handle_failure(
        &self,
        job: QueuedJob,
        failure: Box<JobFailure>,
        ran: &mut Ran,
    ) -> Result<Outcome> {
        let JobFailure { message, exception } = *failure;
        let final_attempt = job.attempts >= self.options.attempts_for(job.max_attempts);

        // Before settling, so a failure is reported even when the broker then
        // refuses the release or the fail.
        self.report_attempt(&job, &exception, final_attempt, ran).await;

        if final_attempt {
            if let Err(error) = settle!("queue.fail", "fail", self.queue.fail(&job, &message)) {
                self.report_operation("fail", Some(&job), &error).await;
                return Err(error);
            }

            // Released on final failure too. Holding the lock until
            // `UNIQUE_FOR` would mean one permanent failure blocks every later
            // dispatch of that id — including the one that fixes it.
            self.release_uniqueness(&job).await;

            tracing::error!(job = %job.name, id = %job.id, error = %message, "job failed");
            self.publish(|| JobFailed { job, error: message, exception });
            return Ok(Outcome::Failed);
        }

        // `attempts` counts what has been tried, so the backoff for the *next*
        // attempt is indexed by it directly.
        let delay = self.registry.backoff_for(&job.name, job.attempts.max(1));
        ran.backoff = Some(delay);
        if let Err(error) = settle!("queue.release", "release", self.queue.release(&job, delay)) {
            self.report_operation("release", Some(&job), &error).await;
            return Err(error);
        }
        tracing::warn!(
            job = %job.name,
            id = %job.id,
            attempt = job.attempts,
            of = job.max_attempts,
            ?delay,
            error = %message,
            "job failed; retrying"
        );
        self.publish(|| JobReleased { job, delay, error: message, exception });
        Ok(Outcome::Released)
    }

    /// Report one failed attempt.
    ///
    /// The reporter dispatches quietly, so nothing it or its listeners do can
    /// change what happens to the job.
    async fn report_attempt(
        &self,
        job: &QueuedJob,
        exception: &Exception,
        final_attempt: bool,
        ran: &Ran,
    ) {
        let mut failure = JobAttemptFailed::new(
            exception.clone(),
            job.name.clone(),
            job.id.clone(),
            job.queue.clone(),
            Some(self.connection().to_string()),
            // Drivers count the attempt on reserve, so this is already the
            // 1-based number of the attempt that just failed.
            job.attempts,
            final_attempt,
        );
        if let Some(pod) = &ran.kubernetes_job {
            failure = failure.with_extra("kubernetes_job", pod.clone());
        }
        crate::reporting::report_to(self.reporter.as_ref(), failure).await;
    }

    /// Report a broker or lock operation that failed outside a job's own run.
    async fn report_operation(&self, operation: &str, job: Option<&QueuedJob>, error: &Error) {
        let failure = QueueOperationFailed::new(
            crate::reporting::snapshot(error),
            Some(self.connection().to_string()),
            job.map(|job| job.queue.clone()),
            operation,
            job.map(|job| job.id.clone()),
        );
        crate::reporting::report_to(self.reporter.as_ref(), failure).await;
    }

    /// Worker events are informational, so they are published: a listener
    /// runs after the worker has moved on, and one that fails is logged and
    /// reported without the job ever seeing it — a broken metrics hook must
    /// not stop, or slow, the queue. Built only when somebody listens.
    fn publish<E: rainier_events::Event>(&self, build: impl FnOnce() -> E) {
        if let Some(events) = &self.events {
            events.publish_with(build);
        }
    }
}

/// The attempt number a Kubernetes Job is named for and told about
/// (`RAINIER_JOB_ATTEMPT`).
///
/// Every driver counts the attempt **on reserve** — the first reservation of
/// a job hands it over with `attempts == 1` — so this is already the number of
/// the attempt the pod runs. It used to add one on the theory that the count
/// was taken before the increment, which named the first attempt's pod `…-2`,
/// told the pod it was on attempt 2 of 1, and left the worker's report and the
/// pod's disagreeing about which attempt failed. Floored at one for a job
/// that never went through a driver's reserve.
#[cfg_attr(not(feature = "kubernetes"), allow(dead_code))]
fn kubernetes_attempt(job: &QueuedJob) -> u32 {
    job.attempts.max(1)
}

/// A future that turns a panic in the inner future into an `Err` instead of
/// unwinding into the caller.
///
/// # Why the queue needs this
///
/// A panic in one job kills the worker process, and with it every other job on
/// every queue that worker drains. That is the wrong blast radius: the other
/// jobs did nothing wrong, and the panicking one is usually a configuration
/// fault that a retry or a failed-job record would surface just as loudly and
/// far more cheaply.
///
/// It is not hypothetical. Facades panic by design when their service is not
/// bound — the reasoning being that a facade whose service was never
/// registered can never work, so it should say so rather than propagate an
/// error into every caller. That reasoning holds in a request handler and
/// inverts in a queue worker, where the "saying so" is the process dying. A
/// deployment configured `MAIL_DRIVER=smtp` without the matching cargo
/// feature, and the first job to send mail put the worker into
/// `CrashLoopBackOff`, taking the whole default queue with it.
///
/// So a panicking job becomes a failing job: it retries on the normal
/// schedule, lands in the failed-job table when its attempts run out, and the
/// worker carries on. The panic itself is still printed by the default hook,
/// so nothing is hidden.
///
/// What comes out is a [`CaughtPanic`] rather than the raw payload, so the
/// failure path can report it *as* a panic, with its stack.
struct CatchPanic<F>(F);

/// A panic [`CatchPanic`] caught: its message, and the stack the panic hook
/// recorded at the `panic!` site, if it recorded one.
#[derive(Debug)]
struct CaughtPanic {
    message: String,
    backtrace: Option<String>,
}

impl<F: std::future::Future> std::future::Future for CatchPanic<F> {
    type Output = std::result::Result<F::Output, CaughtPanic>;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        // SAFETY: a pin projection to the single field. The inner future is
        // never moved out, and `CatchPanic` is only ever polled through this.
        let inner = unsafe { self.map_unchecked_mut(|s| &mut s.0) };

        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inner.poll(cx))) {
            Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
            Ok(std::task::Poll::Ready(value)) => std::task::Poll::Ready(Ok(value)),
            Err(panic) => std::task::Poll::Ready(Err(CaughtPanic {
                message: panic_message(panic.as_ref()),
                // Here, inside the same poll that caught it: the hook left the
                // stack in a thread-local, and only this thread can read it.
                // Any later and the task may have moved to another thread.
                // See `rainier_support::panic_backtrace`.
                backtrace: rainier_support::panic_backtrace::take_panic_backtrace()
                    .map(|backtrace| backtrace.to_string()),
            })),
        }
    }
}

/// What a panic payload says, for the failed-job record.
///
/// `panic!` with a literal gives a `&str` and with a format gives a `String`;
/// anything else is a payload type this cannot read, and saying so beats
/// inventing a message.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "a panic with a payload this worker cannot render".to_string()
    }
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("queue", &self.queue.name())
            .field("queues", &self.options.queues)
            .field("stopping", &self.is_stopping())
            .field("reporter", &self.reporter.is_some())
            .field("connection", &self.connection())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
// These tests hold `SERIAL` across their awaits on purpose: the `Flaky` job
// coordinates through process-wide statics, so two of them running at once
// would see each other's configuration. Safe here because `#[tokio::test]`
// runs on a current-thread runtime, so the guard never crosses a thread.
#[allow(clippy::await_holding_lock)]
mod tests {
    use super::*;

    #[test]
    fn an_idle_worker_waits_the_same_every_time_unless_it_backs_off() {
        let fixed = WorkerOptions::default();
        assert_eq!(fixed.idle_sleep(1), Duration::from_secs(1));
        assert_eq!(fixed.idle_sleep(50), Duration::from_secs(1), "no backoff by default");

        let backing = WorkerOptions::default().idle_backoff(Duration::from_secs(5));
        let waits: Vec<u64> = (1..=6).map(|n| backing.idle_sleep(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 5, 5, 5], "doubles, then holds at the ceiling");

        // A ceiling below the sleep is not a way to poll faster than asked.
        let odd = WorkerOptions::default()
            .sleep(Duration::from_secs(3))
            .idle_backoff(Duration::from_secs(1));
        assert_eq!(odd.idle_sleep(4), Duration::from_secs(3));
    }
    use crate::job::{Job, QueuedJob};
    use crate::queue::MemoryQueue;
    use rainier_support::BoxFuture;

    #[test]
    fn tries_raises_a_jobs_attempts_but_never_lowers_them() {
        // A worker expresses a default, not a ceiling. A job dispatched asking
        // for five attempts has a reason to want five, and a worker started
        // with `--tries=3` must not quietly halve it.
        let options = WorkerOptions::default().tries(3);

        assert_eq!(options.attempts_for(1), 3, "a job that asked for one gets the floor");
        assert_eq!(options.attempts_for(5), 5, "a job that asked for more keeps them");
    }

    #[test]
    fn without_tries_a_jobs_own_attempts_stand() {
        let options = WorkerOptions::default();

        assert_eq!(options.attempts_for(1), 1);
        assert_eq!(options.attempts_for(7), 7);
    }

    #[test]
    fn attempts_are_never_zero() {
        // Zero would mean a job that can be reserved and never run: exhausted
        // before its first try.
        assert_eq!(WorkerOptions::default().attempts_for(0), 1);
    }
    use serde::{Deserialize, Serialize};
    use std::sync::atomic::AtomicU32;
    use std::sync::Mutex;

    /// The `Flaky` job coordinates through process-wide statics, so the tests
    /// that configure it must not interleave.
    static SERIAL: Mutex<()> = Mutex::new(());
    static ATTEMPTS: AtomicU32 = AtomicU32::new(0);
    static SUCCEED_FROM: AtomicU32 = AtomicU32::new(1);

    #[derive(Serialize, Deserialize)]
    struct Flaky;

    #[async_trait::async_trait]
    impl Job for Flaky {
        const NAME: &'static str = "test.flaky";
        const TRIES: u32 = 3;

        async fn handle(&self, context: &JobContext) -> Result<()> {
            ATTEMPTS.fetch_add(1, Ordering::SeqCst);
            if context.attempt() >= SUCCEED_FROM.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(Error::internal("not yet"))
            }
        }
    }

    #[derive(Serialize, Deserialize)]
    struct Slow;

    #[async_trait::async_trait]
    impl Job for Slow {
        const NAME: &'static str = "test.slow";
        const TRIES: u32 = 1;

        async fn handle(&self, _: &JobContext) -> Result<()> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(())
        }
    }

    /// Panics, the way a facade does when its service is not bound.
    #[derive(Serialize, Deserialize)]
    struct Exploding;

    #[async_trait::async_trait]
    impl Job for Exploding {
        const NAME: &'static str = "test.exploding";
        const TRIES: u32 = 1;

        async fn handle(&self, _: &JobContext) -> Result<()> {
            panic!("the `Mail` facade could not resolve `Mailer`");
        }
    }

    /// Takes longer than the worker's limit and says so.
    #[derive(Serialize, Deserialize)]
    struct Patient;

    #[async_trait::async_trait]
    impl Job for Patient {
        const NAME: &'static str = "test.patient";
        const TRIES: u32 = 1;
        const TIMEOUT: Option<Duration> = Some(Duration::from_secs(5));

        async fn handle(&self, _: &JobContext) -> Result<()> {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(())
        }
    }

    /// Declares a limit far shorter than it takes, so it fails on its own
    /// terms unless something overrules it.
    #[derive(Serialize, Deserialize)]
    struct Impatient;

    #[async_trait::async_trait]
    impl Job for Impatient {
        const NAME: &'static str = "test.impatient";
        const TRIES: u32 = 1;
        const TIMEOUT: Option<Duration> = Some(Duration::from_millis(1));

        async fn handle(&self, _: &JobContext) -> Result<()> {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(())
        }
    }

    fn registry() -> Arc<JobRegistry> {
        Arc::new(JobRegistry::new().with::<Flaky>().with::<Slow>().with::<Exploding>())
    }

    #[tokio::test]
    async fn a_stopped_worker_stops_reserving() {
        // What a shutdown signal does. Nothing called `stop` before this, so a
        // SIGTERM did nothing: the worker kept reserving and the process sat
        // out its whole termination grace period before being killed, holding
        // work it would be interrupted in the middle of.
        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..3 {
            queue.push(QueuedJob::from_job(&Slow).unwrap()).await.unwrap();
        }

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        );

        worker.stop();

        let stats = worker.run().await.expect("the loop returns rather than hanging");

        assert_eq!(stats.total(), 0, "a stopped worker takes nothing new");
        assert_eq!(queue.size("default").await.unwrap(), 3, "the work is left for somebody");
    }

    /// Counts how many of these are running at once, and the high-water mark.
    ///
    /// Globals rather than fields, because a job is reconstructed from its
    /// payload on every run and cannot carry a handle to the test.
    static IN_FLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static HIGH_WATER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Serialises every test that reads those two.
    ///
    /// Cargo runs tests in one process on many threads, so two of these
    /// running together share the counters and each sees the other's jobs —
    /// which shows up as a high-water mark above the limit under test and
    /// reads exactly like the worker admitting too much work. Written down
    /// because that is the "passes alone, fails in the suite" shape this
    /// workspace has been caught by before.
    static OBSERVED: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Take the observation lock, surviving a panic in whichever test held it
    /// last: a poisoned mutex here would turn one real failure into a cascade
    /// of unrelated ones.
    fn observing() -> std::sync::MutexGuard<'static, ()> {
        OBSERVED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sleeps, so overlapping runs are observable.
    #[derive(Serialize, Deserialize)]
    struct Overlapping;

    #[async_trait::async_trait]
    impl Job for Overlapping {
        const NAME: &'static str = "test.overlapping";
        const TRIES: u32 = 1;

        async fn handle(&self, _: &JobContext) -> Result<()> {
            use std::sync::atomic::Ordering;

            let now = IN_FLIGHT.fetch_add(1, Ordering::SeqCst) + 1;
            HIGH_WATER.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
    }

    /// A queue holding `count` overlapping jobs, and a worker that drains it.
    async fn overlapping_run(count: usize, concurrency: usize) -> (WorkerStats, usize) {
        use std::sync::atomic::Ordering;

        let _observing = observing();
        IN_FLIGHT.store(0, Ordering::SeqCst);
        HIGH_WATER.store(0, Ordering::SeqCst);

        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..count {
            queue.push(QueuedJob::from_job(&Overlapping).unwrap()).await.unwrap();
        }

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Overlapping>()),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().stop_when_empty().concurrency(concurrency));

        let stats = worker.run().await.expect("drains");
        (stats, HIGH_WATER.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn one_at_a_time_is_still_one_at_a_time() {
        // The regression guard for every deployment that upgrades into this.
        // A default above 1 would change how failures interleave without
        // anybody asking for it.
        assert_eq!(WorkerOptions::default().concurrency, 1);

        let (stats, high_water) = overlapping_run(4, 1).await;

        assert_eq!(stats.processed, 4);
        assert_eq!(high_water, 1, "concurrency 1 must never overlap two jobs");
    }

    #[tokio::test]
    async fn concurrency_runs_several_jobs_at_once() {
        let (stats, high_water) = overlapping_run(6, 3).await;

        assert_eq!(stats.processed, 6, "every job still runs exactly once");
        assert!(high_water > 1, "nothing overlapped; concurrency did nothing");
        assert!(high_water <= 3, "ran {high_water} at once with a limit of 3");
    }

    #[tokio::test]
    async fn concurrency_never_exceeds_the_limit() {
        // The limit is the whole contract: a worker that quietly runs more
        // than it was told to is one that exhausts a connection pool nobody
        // sized for it.
        let (_, high_water) = overlapping_run(20, 4).await;

        assert!(high_water <= 4, "ran {high_water} at once with a limit of 4");
    }

    #[tokio::test]
    async fn zero_concurrency_is_clamped_rather_than_draining_nothing() {
        // A worker admitting zero jobs reports itself healthy and processes
        // nothing, which is the failure mode this crate works hardest to
        // avoid.
        let (stats, high_water) = overlapping_run(2, 0).await;

        assert_eq!(stats.processed, 2);
        assert_eq!(high_water, 1);
    }

    #[tokio::test]
    async fn stopping_when_empty_waits_for_what_is_still_running() {
        // `--once` means "process what is waiting", not "abandon it". A job
        // dropped mid-flight stays reserved until its reservation lapses,
        // which is the slowest possible way to fail.
        let (stats, _) = overlapping_run(5, 3).await;

        assert_eq!(stats.processed, 5, "an in-flight job was abandoned");
    }

    #[tokio::test]
    async fn max_jobs_is_not_overshot_by_the_jobs_already_in_flight() {
        // The limit counts what is running as well as what has finished, or a
        // worker asked for two would reserve a third while the first two were
        // still going and recycle late every time.
        use std::sync::atomic::Ordering;

        let _observing = observing();
        IN_FLIGHT.store(0, Ordering::SeqCst);
        HIGH_WATER.store(0, Ordering::SeqCst);

        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..10 {
            queue.push(QueuedJob::from_job(&Overlapping).unwrap()).await.unwrap();
        }

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Overlapping>()),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().concurrency(4).max_jobs(4));

        let stats = worker.run().await.expect("stops at the limit");

        assert_eq!(stats.processed, 4, "processed {} with a limit of 4", stats.processed);
        assert_eq!(queue.size("default").await.unwrap(), 6, "the rest is left for somebody");
    }

    /// The same overlapping job, but dispatched to a named queue.
    #[derive(Serialize, Deserialize)]
    struct Hogging;

    #[async_trait::async_trait]
    impl Job for Hogging {
        const NAME: &'static str = "test.hogging";
        const QUEUE: &'static str = "slow";
        const TRIES: u32 = 1;

        async fn handle(&self, _: &JobContext) -> Result<()> {
            use std::sync::atomic::Ordering;

            let now = IN_FLIGHT.fetch_add(1, Ordering::SeqCst) + 1;
            HIGH_WATER.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_queue_limit_caps_that_queue_inside_the_workers_own_concurrency() {
        // The reason both numbers exist. The connection's budget is 6, so the
        // worker may run six at once — but `slow` declared 2, and one slow
        // queue must not be able to fill every slot on a shared backend.
        use std::sync::atomic::Ordering;

        let _observing = observing();
        IN_FLIGHT.store(0, Ordering::SeqCst);
        HIGH_WATER.store(0, Ordering::SeqCst);

        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..8 {
            queue.push(QueuedJob::from_job(&Hogging).unwrap()).await.unwrap();
        }

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Hogging>()),
            Arc::new(Container::new()),
        )
        .with_options(
            WorkerOptions::default()
                .stop_when_empty()
                .queues(["slow".to_string()])
                .concurrency(6)
                .queue_limit("slow", 2),
        );

        let stats = worker.run().await.expect("drains");

        assert_eq!(stats.processed, 8, "every job still runs");
        assert!(
            HIGH_WATER.load(Ordering::SeqCst) <= 2,
            "ran {} at once with a queue limit of 2",
            HIGH_WATER.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn a_queue_without_a_limit_uses_the_whole_budget() {
        // The other half: a limit is opt-in, and a queue that declares none is
        // bounded only by the connection's.
        use std::sync::atomic::Ordering;

        let _observing = observing();
        IN_FLIGHT.store(0, Ordering::SeqCst);
        HIGH_WATER.store(0, Ordering::SeqCst);

        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..8 {
            queue.push(QueuedJob::from_job(&Hogging).unwrap()).await.unwrap();
        }

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Hogging>()),
            Arc::new(Container::new()),
        )
        .with_options(
            WorkerOptions::default().stop_when_empty().queues(["slow".to_string()]).concurrency(4),
        );

        worker.run().await.expect("drains");

        assert!(HIGH_WATER.load(Ordering::SeqCst) > 2, "the budget was not used");
    }

    fn worker(queue: Arc<MemoryQueue>) -> Worker {
        Worker::new(queue, registry(), Arc::new(Container::new()))
            .with_options(WorkerOptions::default().stop_when_empty())
    }

    /// Take the serial lock and configure `Flaky` for this test. The guard
    /// must be bound, or the lock is released immediately.
    fn reset(succeed_from: u32) -> std::sync::MutexGuard<'static, ()> {
        let guard = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        ATTEMPTS.store(0, Ordering::SeqCst);
        SUCCEED_FROM.store(succeed_from, Ordering::SeqCst);
        guard
    }

    #[tokio::test]
    async fn an_empty_queue_is_idle() {
        let queue = Arc::new(MemoryQueue::new());
        assert_eq!(worker(queue).run_next().await.unwrap(), Outcome::Idle);
    }

    #[tokio::test]
    async fn a_successful_job_is_acknowledged() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        assert_eq!(worker(Arc::clone(&queue)).run_next().await.unwrap(), Outcome::Processed);
        assert_eq!(queue.size("default").await.unwrap(), 0);
        assert_eq!(queue.reserved_count(), 0);
        assert!(queue.failed_jobs().is_empty());
    }

    #[tokio::test]
    async fn a_failing_job_is_released_for_another_attempt() {
        let _serial = reset(99); // never succeeds
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        assert_eq!(worker(Arc::clone(&queue)).run_next().await.unwrap(), Outcome::Released);
        assert_eq!(queue.size("default").await.unwrap(), 1, "it is back in the queue");
        assert!(queue.failed_jobs().is_empty(), "not failed yet — it has attempts left");
    }

    #[tokio::test]
    async fn a_job_that_exhausts_its_attempts_fails() {
        let _serial = reset(99);
        let queue = Arc::new(MemoryQueue::new());
        let mut job = QueuedJob::from_job(&Flaky).unwrap();
        job.attempts = job.max_attempts - 1; // the next reserve makes it the last

        queue.push(job).await.unwrap();
        assert_eq!(worker(Arc::clone(&queue)).run_next().await.unwrap(), Outcome::Failed);

        let failed = queue.failed_jobs();
        assert_eq!(failed.len(), 1);
        assert!(failed[0].error.contains("not yet"), "{}", failed[0].error);
        assert_eq!(queue.size("default").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_job_that_succeeds_on_retry_is_only_run_until_it_does() {
        let _serial = reset(2); // fails once, then succeeds
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        // Zero backoff so the retry is immediately available.
        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().stop_when_empty());

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Released);
        // The release carries a backoff, so it is not available yet.
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Idle);
        assert_eq!(ATTEMPTS.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_run_drains_the_queue_and_reports_what_it_did() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..3 {
            queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();
        }

        let stats = worker(Arc::clone(&queue)).run().await.unwrap();
        assert_eq!(stats.processed, 3);
        assert_eq!(stats.failed, 0);
        assert_eq!(stats.total(), 3);
    }

    #[tokio::test]
    async fn a_worker_stops_after_its_job_limit() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..5 {
            queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();
        }

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().stop_when_empty().max_jobs(2));

        assert_eq!(worker.run().await.unwrap().processed, 2);
        assert_eq!(queue.size("default").await.unwrap(), 3, "the rest are still waiting");
    }

    #[tokio::test]
    async fn queues_are_served_in_priority_order() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap().on_queue("low")).await.unwrap();
        queue.push(QueuedJob::from_job(&Flaky).unwrap().on_queue("high")).await.unwrap();

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().queues(["high", "low"]).stop_when_empty());

        worker.run_next().await.unwrap();
        assert_eq!(queue.size("high").await.unwrap(), 0, "the high queue drains first");
        assert_eq!(queue.size("low").await.unwrap(), 1);
    }

    /// A job that states its own limit is not held to the worker's.
    ///
    /// The worker's is the fallback for jobs that never said how long they
    /// need. Letting a command-line flag overrule a declaration would make
    /// the declaration a decoy — which is how a transcode ladder whose honest
    /// duration is minutes got killed at the web default of sixty seconds.
    #[tokio::test]
    async fn a_jobs_own_timeout_wins_over_the_workers() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Patient).unwrap()).await.unwrap();

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Patient>()),
            Arc::new(Container::new()),
        )
        // Far below what `Patient` takes. `Patient` declares its own, so this
        // must not be what applies.
        .with_options(
            WorkerOptions::default().stop_when_empty().timeout(Some(Duration::from_millis(1))),
        );

        let stats = worker.run().await.unwrap();

        assert_eq!(stats.failed, 0, "the job's own timeout should have applied");
        assert_eq!(stats.processed, 1);
    }

    /// The four answers to "how long may this run", in order.
    ///
    /// An operator's `--timeout` beats a job's own, which beats its queue's,
    /// which beats the worker's default. Each of the four tests below moves
    /// exactly one step of that ladder.
    async fn ran(options: WorkerOptions, job: QueuedJob, registry: JobRegistry) -> WorkerStats {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(job).await.unwrap();

        Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(registry),
            Arc::new(Container::new()),
        )
        .with_options(options.stop_when_empty())
        .run()
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_queues_timeout_applies_to_a_job_that_declared_none() {
        // `Slow` sleeps for thirty seconds and says nothing about it, so
        // without the queue's limit this would hold the worker until the
        // default sixty elapsed.
        let stats = ran(
            WorkerOptions::default()
                .queues(["slow"])
                .queue_timeout("slow", Duration::from_millis(50)),
            QueuedJob::from_job(&Slow).unwrap().on_queue("slow"),
            JobRegistry::new().with::<Slow>(),
        )
        .await;

        assert_eq!(stats.failed, 1, "the queue's timeout should have abandoned it");
        assert_eq!(stats.processed, 0);
    }

    #[tokio::test]
    async fn a_queues_timeout_beats_the_workers_default() {
        // Both are set and they disagree. The queue is the more specific
        // statement, so a job on it is held to fifty milliseconds rather than
        // to the worker's ten seconds — which is the whole point of declaring
        // one per queue instead of one per worker process.
        let started = std::time::Instant::now();
        let stats = ran(
            WorkerOptions::default()
                .queues(["slow"])
                .timeout(Some(Duration::from_secs(10)))
                .queue_timeout("slow", Duration::from_millis(50)),
            QueuedJob::from_job(&Slow).unwrap().on_queue("slow"),
            JobRegistry::new().with::<Slow>(),
        )
        .await;

        assert_eq!(stats.failed, 1);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "it waited out the worker's timeout, so the queue's was ignored"
        );
    }

    #[tokio::test]
    async fn a_jobs_own_timeout_beats_its_queues() {
        // `Patient` takes 50ms and declares five seconds. The queue says one
        // millisecond; the job knows better, because it is the exception its
        // queue is not describing.
        let stats = ran(
            WorkerOptions::default()
                .queues(["slow"])
                .queue_timeout("slow", Duration::from_millis(1)),
            QueuedJob::from_job(&Patient).unwrap().on_queue("slow"),
            JobRegistry::new().with::<Patient>(),
        )
        .await;

        assert_eq!(stats.processed, 1, "the job's own timeout should have applied");
        assert_eq!(stats.failed, 0);
    }

    #[tokio::test]
    async fn an_explicit_override_beats_even_a_jobs_own_timeout() {
        // The operator at a terminal, pinning a limit down to reproduce a
        // hang. `Patient` declares five seconds and would otherwise finish.
        let stats = ran(
            WorkerOptions::default().override_timeout(Some(Duration::from_millis(1))),
            QueuedJob::from_job(&Patient).unwrap(),
            JobRegistry::new().with::<Patient>(),
        )
        .await;

        assert_eq!(stats.failed, 1, "--timeout must overrule the job's own declaration");
    }

    #[tokio::test]
    async fn an_override_of_none_removes_every_limit() {
        // `--timeout=0`. `Impatient` declares one millisecond and takes fifty,
        // so it fails on its own terms and passes only if the override
        // genuinely means "no limit" rather than "no override".
        let unbounded = ran(
            WorkerOptions::default().override_timeout(None),
            QueuedJob::from_job(&Impatient).unwrap(),
            JobRegistry::new().with::<Impatient>(),
        )
        .await;
        assert_eq!(unbounded.processed, 1, "the override should have removed the limit");

        // The same job without it, so the test cannot pass by the job being
        // fast enough after all.
        let bounded = ran(
            WorkerOptions::default(),
            QueuedJob::from_job(&Impatient).unwrap(),
            JobRegistry::new().with::<Impatient>(),
        )
        .await;
        assert_eq!(bounded.failed, 1, "without the override its own 1ms limit applies");
    }

    #[tokio::test]
    async fn a_queue_timeout_is_matched_against_the_queue_the_job_is_on() {
        // Named for another queue, so it must not apply.
        let stats = ran(
            WorkerOptions::default()
                .queues(["slow"])
                .timeout(Some(Duration::from_millis(50)))
                .queue_timeout("other", Duration::from_secs(30)),
            QueuedJob::from_job(&Slow).unwrap().on_queue("slow"),
            JobRegistry::new().with::<Slow>(),
        )
        .await;

        assert_eq!(stats.failed, 1, "a timeout for `other` must not rescue a job on `slow`");
    }

    #[tokio::test]
    async fn a_job_that_overruns_its_timeout_is_abandoned() {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Slow).unwrap()).await.unwrap();

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(
            WorkerOptions::default().stop_when_empty().timeout(Some(Duration::from_millis(50))),
        );

        // `Slow` gets one attempt, so a timeout is terminal.
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);
        assert!(queue.failed_jobs()[0].error.contains("timeout"));
    }

    /// A panicking job used to take the process with it, and every other job
    /// on every queue that worker served. Facades panic when their service is
    /// not bound, so one misconfigured driver was enough.
    #[tokio::test]
    async fn a_panicking_job_fails_rather_than_killing_the_worker() {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Exploding).unwrap()).await.unwrap();

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().stop_when_empty());

        // The worker is still here to answer, which is the point.
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);

        let failed = queue.failed_jobs();
        assert_eq!(failed.len(), 1);
        assert!(
            failed[0].error.contains("panicked"),
            "the record says what happened: {}",
            failed[0].error
        );
        assert!(
            failed[0].error.contains("could not resolve"),
            "and carries the panic's own message: {}",
            failed[0].error
        );
    }

    #[tokio::test]
    async fn an_unknown_job_fails_rather_than_stalling_the_worker() {
        let queue = Arc::new(MemoryQueue::new());
        let mut job = QueuedJob::from_job(&Flaky).unwrap();
        job.name = "never.registered".into();
        job.max_attempts = 1;
        queue.push(job).await.unwrap();

        assert_eq!(worker(Arc::clone(&queue)).run_next().await.unwrap(), Outcome::Failed);
        assert!(queue.failed_jobs()[0].error.contains("never.registered"));
    }

    #[tokio::test]
    async fn lifecycle_events_are_fired() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        let events = Arc::new(Dispatcher::new());
        let log = Arc::new(Mutex::new(Vec::new()));

        let sink = Arc::clone(&log);
        events.listen(move |_: Arc<JobProcessing>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push("processing");
                Ok(())
            }
        });
        let sink = Arc::clone(&log);
        events.listen(move |_: Arc<JobProcessed>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push("processed");
                Ok(())
            }
        });

        worker(Arc::clone(&queue)).with_events(Arc::clone(&events)).run_next().await.unwrap();
        // Published, so heard once the worker has moved on — each listener
        // on its own thread, so in no particular order between them.
        events.settled().await;
        let mut log = log.lock().unwrap().clone();
        log.sort_unstable();
        assert_eq!(log, vec!["processed", "processing"]);
    }

    #[tokio::test]
    async fn a_failing_event_listener_does_not_stop_the_queue() {
        let _serial = reset(1);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        let events = Arc::new(Dispatcher::new());
        events.listen(|_: Arc<JobProcessed>| async { Err(Error::internal("metrics down")) });

        let outcome =
            worker(Arc::clone(&queue)).with_events(Arc::clone(&events)).run_next().await.unwrap();
        assert_eq!(outcome, Outcome::Processed, "the job still succeeded");
        events.settled().await;
        assert_eq!(events.subscriber_failures(), 1, "the failure is logged, not returned");
    }

    // --- exception reporting ----------------------------------------------

    use rainier_events::{ExceptionReported, Failure};

    /// Fails with a cause chain, the way a failed query does.
    #[derive(Serialize, Deserialize)]
    struct Chained;

    #[async_trait::async_trait]
    impl Job for Chained {
        const NAME: &'static str = "test.chained";
        const TRIES: u32 = 1;

        async fn handle(&self, _: &JobContext) -> Result<()> {
            Err(Error::internal("query failed")
                .with_source(std::io::Error::other("connection refused")))
        }
    }

    /// A dispatcher that records every `ExceptionReported`, and the record.
    fn reports() -> (Arc<Dispatcher>, Arc<Mutex<Vec<ExceptionReported>>>) {
        let events = Arc::new(Dispatcher::new());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        events.listen(move |reported: Arc<ExceptionReported>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push((*reported).clone());
                Ok(())
            }
        });
        (events, seen)
    }

    /// The job attempts among `seen`, in order.
    fn attempts(seen: &[ExceptionReported]) -> Vec<JobAttemptFailed> {
        seen.iter()
            .filter_map(|reported| match &reported.failure {
                Failure::JobAttempt(attempt) => Some(attempt.clone()),
                _ => None,
            })
            .collect()
    }

    /// Records every event of type `E` dispatched on `events`.
    fn record<E: Clone + Send + Sync + 'static>(events: &Dispatcher) -> Arc<Mutex<Vec<E>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        events.listen(move |event: Arc<E>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push((*event).clone());
                Ok(())
            }
        });
        seen
    }

    /// Make the job a release put back due now, rather than wait out its
    /// backoff.
    async fn make_due(queue: &MemoryQueue) {
        let retry = queue.pending("default").remove(0).available_at(Utc::now());
        queue.clear("default").await.unwrap();
        queue.push(retry).await.unwrap();
    }

    #[tokio::test]
    async fn every_failed_attempt_is_reported_as_a_job_attempt() {
        let _serial = reset(99); // never succeeds
        let queue = Arc::new(MemoryQueue::new());
        let job = QueuedJob::from_job(&Flaky).unwrap();
        let id = job.id.clone();
        queue.push(job).await.unwrap();

        let (reporting, seen) = reports();
        let worker = worker(Arc::clone(&queue)).with_reporter(Reporter::new(reporting));
        assert!(worker.reporter().is_some());

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Released);
        make_due(&queue).await;
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Released);
        make_due(&queue).await;
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "one report per failed attempt, released or final");
        let reported = attempts(&seen);
        assert_eq!(reported.len(), 3, "each one a JobAttemptFailed");
        for (index, failed) in reported.iter().enumerate() {
            let attempt = index as u32 + 1;
            assert_eq!(failed.job, "test.flaky");
            assert_eq!(failed.id, id);
            assert_eq!(failed.queue, "default");
            assert_eq!(failed.connection.as_deref(), Some("memory"), "the driver's label");
            assert_eq!(failed.attempt, attempt, "counted from 1");
            assert_eq!(failed.final_attempt, attempt == 3);
            assert_eq!(failed.exception.message, "not yet");
            assert!(!failed.exception.panic);
            assert!(!failed.meta.extra.contains_key("kubernetes_job"), "ran in-process");
        }
    }

    #[tokio::test]
    async fn a_named_connection_is_what_the_report_carries() {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Exploding).unwrap()).await.unwrap();

        let (reporting, seen) = reports();
        let worker = worker(Arc::clone(&queue))
            .with_connection("bulk")
            .with_reporter(Reporter::new(reporting));
        assert_eq!(worker.connection(), "bulk");

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);
        assert_eq!(attempts(&seen.lock().unwrap())[0].connection.as_deref(), Some("bulk"));
    }

    #[tokio::test]
    async fn a_panicking_job_is_reported_as_a_panic() {
        // The hook that records a panic's stack, as bootstrap installs it.
        // Idempotent and chaining, so harmless to the rest of the suite.
        rainier_support::panic_backtrace::install_panic_hook();
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Exploding).unwrap()).await.unwrap();

        let (reporting, seen) = reports();
        let events = Arc::new(Dispatcher::new());
        let failed = record::<JobFailed>(&events);
        let worker = worker(Arc::clone(&queue))
            .with_events(Arc::clone(&events))
            .with_reporter(Reporter::new(reporting));

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);
        events.settled().await;

        let seen = attempts(&seen.lock().unwrap());
        assert_eq!(seen.len(), 1);
        let exception = &seen[0].exception;
        assert!(exception.panic, "reported as a panic, not as an internal error");
        assert_eq!(exception.kind, None);
        assert_eq!(exception.kind_label(), "Panic");
        assert_eq!(exception.message, "the `Mail` facade could not resolve `Mailer`");
        if std::env::var("RUST_BACKTRACE").is_ok_and(|v| v != "0") {
            let stack = exception.backtrace.as_deref().expect("the panic site's stack");
            assert!(!stack.is_empty());
        }
        assert!(seen[0].final_attempt);
        assert_eq!(seen[0].attempt, 1);

        // The event carries the same, and the stored record is worded as it
        // always was.
        let failed = failed.lock().unwrap();
        assert!(failed[0].exception.panic);
        assert_eq!(
            failed[0].error,
            "the job panicked: the `Mail` facade could not resolve `Mailer`"
        );
        assert_eq!(queue.failed_jobs()[0].error, failed[0].error);
    }

    #[tokio::test]
    async fn job_failed_carries_the_structured_exception() {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Chained).unwrap()).await.unwrap();

        let events = Arc::new(Dispatcher::new());
        let failed = record::<JobFailed>(&events);
        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Chained>()),
            Arc::new(Container::new()),
        )
        .with_events(Arc::clone(&events));

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);
        events.settled().await;

        let failed = failed.lock().unwrap();
        let exception = &failed[0].exception;
        assert_eq!(exception.kind, Some(rainier_support::ErrorKind::Internal));
        assert_eq!(exception.status, 500);
        assert_eq!(exception.message, "query failed");
        assert_eq!(exception.sources, vec!["connection refused"]);
        assert!(!exception.panic);
        assert!(exception.error.is_some(), "the original error rides along");
        assert_eq!(failed[0].error, "query failed: connection refused", "the Display form");
        assert_eq!(queue.failed_jobs()[0].error, failed[0].error);
    }

    #[tokio::test]
    async fn job_released_carries_the_structured_exception() {
        let _serial = reset(99);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        let events = Arc::new(Dispatcher::new());
        let released = record::<JobReleased>(&events);

        assert_eq!(
            worker(Arc::clone(&queue)).with_events(Arc::clone(&events)).run_next().await.unwrap(),
            Outcome::Released
        );
        events.settled().await;

        let released = released.lock().unwrap();
        assert_eq!(released[0].error, "not yet");
        assert_eq!(released[0].exception.message, "not yet");
        assert_eq!(released[0].exception.kind, Some(rainier_support::ErrorKind::Internal));
    }

    #[tokio::test]
    async fn without_a_reporter_the_process_wide_one_hears_of_it() {
        let capture = rainier_events::report::capture();
        let queue = Arc::new(MemoryQueue::new());
        let job = QueuedJob::from_job(&Exploding).unwrap();
        let id = job.id.clone();
        queue.push(job).await.unwrap();

        // Listening on the worker's own events, where a report would land if
        // the worker invented a reporter of its own.
        let (events, seen) = reports();
        let worker = worker(Arc::clone(&queue)).with_events(events);
        assert!(worker.reporter().is_none());

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);
        assert!(seen.lock().unwrap().is_empty(), "not on the worker's own events");

        let ours: Vec<_> =
            attempts(&capture.reports()).into_iter().filter(|a| a.id == id).collect();
        assert_eq!(ours.len(), 1, "on the process-wide reporter instead");
        assert!(ours[0].exception.panic);
    }

    // --- skipping a job that no longer needs to run ---------------------

    static SKIPPED_RAN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// A job cancelled before its turn: it says so, and must never run.
    #[derive(Serialize, Deserialize)]
    struct Cancelled {
        cancelled: bool,
    }

    #[async_trait::async_trait]
    impl Job for Cancelled {
        const NAME: &'static str = "test.cancelled";
        const TRIES: u32 = 1;

        async fn handle(&self, _: &JobContext) -> Result<()> {
            SKIPPED_RAN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        async fn skip(&self, _: &JobContext) -> bool {
            self.cancelled
        }
    }

    #[tokio::test]
    async fn a_job_that_says_skip_is_acknowledged_without_running() {
        use std::sync::atomic::Ordering;
        SKIPPED_RAN.store(0, Ordering::SeqCst);
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Cancelled { cancelled: true }).unwrap()).await.unwrap();
        queue.push(QueuedJob::from_job(&Cancelled { cancelled: false }).unwrap()).await.unwrap();
        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Cancelled>()),
            Arc::new(Container::new()),
        )
        .with_options(WorkerOptions::default().stop_when_empty());

        let stats = worker.run().await.expect("drains");
        assert_eq!(stats.processed, 2, "both leave the queue");
        assert_eq!(stats.failed, 0, "a skip is not a failure");
        assert_eq!(SKIPPED_RAN.load(Ordering::SeqCst), 1, "only the wanted one ran");
        assert_eq!(queue.size("default").await.unwrap(), 0);
    }

    // --- renewing a long job's reservation -------------------------------

    /// A memory queue that counts renewals, and when each came.
    #[derive(Default)]
    struct Renewing {
        inner: MemoryQueue,
        renewals: std::sync::Mutex<Vec<(String, tokio::time::Instant)>>,
    }

    impl Queue for Renewing {
        fn name(&self) -> &str {
            "renewing"
        }
        fn push(&self, job: QueuedJob) -> BoxFuture<'_, Result<String>> {
            self.inner.push(job)
        }
        fn reserve<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<Option<QueuedJob>>> {
            self.inner.reserve(queue)
        }
        fn acknowledge<'q>(&'q self, job: &'q QueuedJob) -> BoxFuture<'q, Result<()>> {
            self.inner.acknowledge(job)
        }
        fn release<'q>(&'q self, job: &'q QueuedJob, delay: Duration) -> BoxFuture<'q, Result<()>> {
            self.inner.release(job, delay)
        }
        fn renew<'q>(&'q self, job: &'q QueuedJob) -> BoxFuture<'q, Result<()>> {
            self.renewals.lock().unwrap().push((job.id.clone(), tokio::time::Instant::now()));
            Box::pin(async { Ok(()) })
        }
        fn fail<'q>(&'q self, job: &'q QueuedJob, error: &'q str) -> BoxFuture<'q, Result<()>> {
            self.inner.fail(job, error)
        }
        fn size<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<u64>> {
            self.inner.size(queue)
        }
        fn clear<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<u64>> {
            self.inner.clear(queue)
        }
    }

    /// A job that runs for 100 seconds — longer than a 90 s reservation.
    #[derive(Serialize, Deserialize)]
    struct Long;

    #[async_trait::async_trait]
    impl Job for Long {
        const NAME: &'static str = "test.long";
        const TRIES: u32 = 1;
        const TIMEOUT: Option<Duration> = Some(Duration::from_secs(600));

        async fn handle(&self, _: &JobContext) -> Result<()> {
            tokio::time::sleep(Duration::from_secs(100)).await;
            Ok(())
        }
    }

    fn renewing_worker(queue: &Arc<Renewing>, options: WorkerOptions) -> Worker {
        Worker::new(
            Arc::clone(queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Long>()),
            Arc::new(Container::new()),
        )
        .with_options(options.stop_when_empty())
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_longer_than_its_reservation_keeps_renewing_it_while_it_runs() {
        let queue = Arc::new(Renewing::default());
        let id = queue.push(QueuedJob::from_job(&Long).unwrap()).await.unwrap();
        let began = tokio::time::Instant::now();

        let stats = renewing_worker(&queue, WorkerOptions::default()).run().await.expect("drains");
        assert_eq!(stats.processed, 1);

        let renewals = queue.renewals.lock().unwrap().clone();
        // Every 30 s of a 100 s run: at 30, 60 and 90, and none after it ended.
        assert_eq!(renewals.len(), 3, "{renewals:?}");
        assert!(renewals.iter().all(|(job, _)| *job == id));
        let at: Vec<u64> = renewals.iter().map(|(_, when)| (*when - began).as_secs()).collect();
        assert_eq!(at, vec![30, 60, 90]);
    }

    #[tokio::test(start_paused = true)]
    async fn renewing_can_be_turned_off() {
        let queue = Arc::new(Renewing::default());
        queue.push(QueuedJob::from_job(&Long).unwrap()).await.unwrap();
        renewing_worker(&queue, WorkerOptions::default().renew_every(None)).run().await.unwrap();
        assert!(queue.renewals.lock().unwrap().is_empty());
        assert_eq!(WorkerOptions::default().renew_every(Some(Duration::ZERO)).renew_every, None);
    }

    // --- a broker that will not settle -----------------------------------

    /// A memory queue whose acknowledge, release and fail can be made to
    /// refuse, the way a broker mid-failover does.
    #[derive(Default)]
    struct Unsettled {
        inner: MemoryQueue,
        refuse_ack: bool,
        refuse_release: bool,
        refuse_fail: bool,
    }

    fn refused(operation: &str) -> Error {
        Error::service_unavailable(format!("the broker refused the {operation}"))
    }

    impl Queue for Unsettled {
        fn name(&self) -> &str {
            "unsettled"
        }
        fn push(&self, job: QueuedJob) -> BoxFuture<'_, Result<String>> {
            self.inner.push(job)
        }
        fn reserve<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<Option<QueuedJob>>> {
            self.inner.reserve(queue)
        }
        fn acknowledge<'q>(&'q self, job: &'q QueuedJob) -> BoxFuture<'q, Result<()>> {
            if self.refuse_ack {
                return Box::pin(async { Err(refused("ack")) });
            }
            self.inner.acknowledge(job)
        }
        fn release<'q>(&'q self, job: &'q QueuedJob, delay: Duration) -> BoxFuture<'q, Result<()>> {
            if self.refuse_release {
                return Box::pin(async { Err(refused("release")) });
            }
            self.inner.release(job, delay)
        }
        fn fail<'q>(&'q self, job: &'q QueuedJob, error: &'q str) -> BoxFuture<'q, Result<()>> {
            if self.refuse_fail {
                return Box::pin(async { Err(refused("fail")) });
            }
            self.inner.fail(job, error)
        }
        fn size<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<u64>> {
            self.inner.size(queue)
        }
        fn clear<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<u64>> {
            self.inner.clear(queue)
        }
    }

    /// The queue operations among `seen`, in order.
    fn operations(seen: &[ExceptionReported]) -> Vec<QueueOperationFailed> {
        seen.iter()
            .filter_map(|reported| match &reported.failure {
                Failure::QueueOperation(failed) => Some(failed.clone()),
                _ => None,
            })
            .collect()
    }

    /// Run one job of `J` on `queue` with a reporting worker; the outcome and
    /// what was reported.
    async fn settle_one<J: Job>(
        job: &J,
        queue: Unsettled,
    ) -> (Result<Outcome>, Vec<ExceptionReported>) {
        let queue = Arc::new(queue);
        queue.push(QueuedJob::from_job(job).unwrap()).await.unwrap();
        let (reporting, seen) = reports();
        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Patient>().with::<Exploding>().with::<Flaky>()),
            Arc::new(Container::new()),
        )
        .with_reporter(Reporter::new(reporting));
        let outcome = worker.run_next().await;
        let seen = seen.lock().unwrap().clone();
        (outcome, seen)
    }

    #[tokio::test]
    async fn an_ack_the_broker_refuses_is_reported_and_still_returned() {
        // The job succeeded and will run again: nothing else would say so.
        let (outcome, seen) =
            settle_one(&Patient, Unsettled { refuse_ack: true, ..Default::default() }).await;

        assert!(outcome.is_err(), "the run loop still counts it");
        let reported = operations(&seen);
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].operation, "ack");
        assert_eq!(reported[0].connection.as_deref(), Some("unsettled"));
        assert_eq!(reported[0].queue.as_deref(), Some("default"));
        assert!(reported[0].job_id.is_some());
        assert_eq!(reported[0].exception.status, 503);
        assert_eq!(reported[0].exception.message, "the broker refused the ack");
        assert!(attempts(&seen).is_empty(), "the job itself did not fail");
    }

    #[tokio::test]
    async fn a_fail_the_broker_refuses_is_reported_after_the_attempt() {
        let (outcome, seen) =
            settle_one(&Exploding, Unsettled { refuse_fail: true, ..Default::default() }).await;

        assert!(outcome.is_err());
        assert_eq!(attempts(&seen).len(), 1, "the attempt is reported first");
        let reported = operations(&seen);
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].operation, "fail");
    }

    #[tokio::test]
    async fn a_release_the_broker_refuses_is_reported_after_the_attempt() {
        let _serial = reset(99);
        let (outcome, seen) =
            settle_one(&Flaky, Unsettled { refuse_release: true, ..Default::default() }).await;

        assert!(outcome.is_err());
        assert_eq!(attempts(&seen).len(), 1);
        let reported = operations(&seen);
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].operation, "release");
    }

    #[tokio::test]
    async fn a_reserve_failure_the_worker_rides_out_is_reported() {
        let _serial = reset(1);
        let broker = Arc::new(FlakyBroker::new(2));
        broker.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();
        let (reporting, seen) = reports();

        let worker = Worker::new(
            Arc::clone(&broker) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(brisk(20).stop_when_empty())
        .with_reporter(Reporter::new(reporting));

        let stats = worker.run().await.expect("rides it out");
        assert_eq!(stats.errors, 2);

        let reported = operations(&seen.lock().unwrap());
        assert_eq!(reported.len(), 2, "one per refusal");
        assert!(reported.iter().all(|r| r.operation == "reserve" && r.queue.is_none()));
        assert_eq!(reported[0].connection.as_deref(), Some("flaky-broker"));
    }

    #[tokio::test]
    async fn a_reserve_failure_that_ends_the_run_is_returned_not_reported() {
        let broker = Arc::new(FlakyBroker::new(u32::MAX));
        let (reporting, seen) = reports();
        let worker = Worker::new(
            Arc::clone(&broker) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(brisk(3))
        .with_reporter(Reporter::new(reporting));

        assert!(worker.run().await.is_err());
        assert_eq!(
            operations(&seen.lock().unwrap()).len(),
            2,
            "the first two; the third is returned"
        );
    }

    /// A cache that is down.
    struct DownCache;

    impl rainier_cache::Cache for DownCache {
        fn name(&self) -> &str {
            "down"
        }
        fn get<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
        fn put<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: Option<Duration>,
        ) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
        fn forget<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<bool>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
        fn flush(&self) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
        fn increment<'a>(&'a self, _: &'a str, _: i64) -> BoxFuture<'a, Result<i64>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
        fn add<'a>(
            &'a self,
            _: &'a str,
            _: &'a [u8],
            _: Option<Duration>,
        ) -> BoxFuture<'a, Result<bool>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
        fn forget_if<'a>(&'a self, _: &'a str, _: &'a [u8]) -> BoxFuture<'a, Result<bool>> {
            Box::pin(async { Err(Error::service_unavailable("cache down")) })
        }
    }

    #[tokio::test]
    async fn a_uniqueness_lock_that_will_not_release_is_reported() {
        let queue = Arc::new(MemoryQueue::new());
        let mut job = QueuedJob::from_job(&Patient).unwrap();
        job.unique_key = Some("queue:unique:test.patient:1".into());
        queue.push(job).await.unwrap();
        let (reporting, seen) = reports();

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Patient>()),
            Arc::new(Container::new()),
        )
        .with_locks(LockManager::new(Arc::new(DownCache)))
        .with_reporter(Reporter::new(reporting));

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Processed, "the job still succeeded");
        let reported = operations(&seen.lock().unwrap());
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].operation, "release_uniqueness");
        assert_eq!(reported[0].exception.message, "cache down");
    }

    /// Asks for a pod of its own.
    #[cfg(feature = "kubernetes")]
    #[derive(Serialize, Deserialize)]
    struct Podded;

    #[cfg(feature = "kubernetes")]
    #[async_trait::async_trait]
    impl Job for Podded {
        const NAME: &'static str = "test.podded";
        const TRIES: u32 = 1;

        fn kubernetes(&self) -> Option<crate::KubernetesJobSpec> {
            Some(crate::KubernetesJobSpec::new("1Gi", "1Gi", "100m", "100m"))
        }

        async fn handle(&self, _: &JobContext) -> Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "kubernetes")]
    #[tokio::test]
    async fn a_failed_pod_attempt_names_its_kubernetes_job_so_the_pods_report_can_be_matched() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        // Never reached: with no image on the spec or the dispatcher, the run
        // fails before its first API call — after the pod's name is decided.
        let client =
            kube::Client::try_from(kube::Config::new("http://127.0.0.1:1".parse().unwrap()))
                .unwrap();
        let dispatcher = Arc::new(crate::KubernetesDispatcher::new(client, "jobs"));

        let queue = Arc::new(MemoryQueue::new());
        let job = QueuedJob::from_job(&Podded).unwrap();
        let id = job.id.clone();
        queue.push(job).await.unwrap();
        let (reporting, seen) = reports();

        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            Arc::new(JobRegistry::new().with::<Podded>()),
            Arc::new(Container::new()),
        )
        .with_kubernetes(dispatcher)
        .with_reporter(Reporter::new(reporting));

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);

        let reported = attempts(&seen.lock().unwrap());
        assert_eq!(reported.len(), 1);
        assert!(reported[0].exception.message.contains("no image"), "{}", reported[0].exception);
        assert_eq!(reported[0].attempt, 1);

        let pod = crate::kubernetes::kubernetes_name_for("test.podded", &id, 1);
        assert!(pod.ends_with("-1"), "the first attempt's pod is `-1`: {pod}");
        assert_eq!(reported[0].meta.extra["kubernetes_job"], serde_json::json!(pod));
    }

    #[test]
    fn a_kubernetes_job_is_named_for_the_attempt_the_driver_counted() {
        // Every driver counts on reserve, so a first reservation is attempt 1
        // — and its pod must be `…-1`, not `…-2`.
        let mut job = QueuedJob::from_job(&Patient).unwrap();
        job.attempts = 1;
        assert_eq!(kubernetes_attempt(&job), 1);
        job.attempts = 3;
        assert_eq!(kubernetes_attempt(&job), 3);
        job.attempts = 0;
        assert_eq!(kubernetes_attempt(&job), 1, "never zero, for a job no driver reserved");
    }

    #[tokio::test]
    async fn the_memory_driver_hands_over_a_first_reservation_as_attempt_one() {
        // The premise the line above rests on, checked against a real driver.
        let queue = MemoryQueue::new();
        queue.push(QueuedJob::from_job(&Patient).unwrap()).await.unwrap();
        let reserved = queue.reserve("default").await.unwrap().unwrap();
        assert_eq!(reserved.attempts, 1);
        assert_eq!(kubernetes_attempt(&reserved), 1);
    }

    #[tokio::test]
    async fn unknown_jobs_and_timeouts_are_reported_too() {
        // The failures that never reach a handler still take the same path.
        let queue = Arc::new(MemoryQueue::new());
        let mut unknown = QueuedJob::from_job(&Slow).unwrap();
        unknown.name = "never.registered".into();
        queue.push(unknown).await.unwrap();
        queue.push(QueuedJob::from_job(&Slow).unwrap()).await.unwrap();

        let (reporting, seen) = reports();
        let worker = Worker::new(
            Arc::clone(&queue) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(
            WorkerOptions::default().stop_when_empty().timeout(Some(Duration::from_millis(20))),
        )
        .with_reporter(Reporter::new(reporting));

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);

        let seen = attempts(&seen.lock().unwrap());
        assert_eq!(seen.len(), 2);
        assert!(seen[0].exception.message.contains("never.registered"));
        assert!(seen[1].exception.message.contains("timeout"));
    }

    #[tokio::test]
    async fn a_failing_reporting_listener_does_not_change_the_outcome() {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(QueuedJob::from_job(&Exploding).unwrap()).await.unwrap();

        let reporting = Arc::new(Dispatcher::new());
        reporting
            .listen(|_: Arc<ExceptionReported>| async { Err(Error::internal("tracker down")) });
        let events = Arc::new(Dispatcher::new());
        let failed = record::<JobFailed>(&events);

        let outcome = worker(Arc::clone(&queue))
            .with_events(Arc::clone(&events))
            .with_reporter(Reporter::new(reporting))
            .run_next()
            .await
            .unwrap();
        events.settled().await;

        assert_eq!(outcome, Outcome::Failed);
        assert_eq!(queue.failed_jobs().len(), 1, "the job is still recorded as failed");
        assert_eq!(failed.lock().unwrap().len(), 1, "and JobFailed still fires");
    }

    #[tokio::test]
    async fn a_stopping_worker_leaves_the_loop() {
        let queue = Arc::new(MemoryQueue::new());
        let worker = worker(queue);
        worker.stop();

        assert!(worker.is_stopping());
        assert_eq!(worker.run().await.unwrap(), WorkerStats::default());
    }

    #[test]
    fn a_job_without_its_own_backoff_retries_on_the_default_curve() {
        let registry = registry();
        assert_eq!(registry.backoff_for(Flaky::NAME, 1), Duration::from_secs(2));
        assert_eq!(registry.backoff_for(Flaky::NAME, 2), Duration::from_secs(4));
        assert_eq!(registry.backoff_for(Flaky::NAME, 6), Duration::from_secs(64));
        assert_eq!(registry.backoff_for(Flaky::NAME, 50), Duration::from_secs(64), "capped");
        assert_eq!(registry.backoff_for("never.registered", 1), Duration::from_secs(2));
    }

    // --- a broker that fails ------------------------------------------------

    /// A queue whose `reserve` fails the first `failures` times it is called
    /// and behaves normally afterwards — a broker failing over, in other
    /// words. Everything else delegates, so a job that does get reserved still
    /// runs through the real code.
    struct FlakyBroker {
        inner: MemoryQueue,
        remaining_failures: AtomicU32,
        reserve_calls: AtomicU32,
    }

    impl FlakyBroker {
        fn new(failures: u32) -> Self {
            Self {
                inner: MemoryQueue::new(),
                remaining_failures: AtomicU32::new(failures),
                reserve_calls: AtomicU32::new(0),
            }
        }

        fn reserve_calls(&self) -> u32 {
            self.reserve_calls.load(Ordering::SeqCst)
        }
    }

    impl Queue for FlakyBroker {
        fn name(&self) -> &str {
            "flaky-broker"
        }

        fn push(&self, job: QueuedJob) -> BoxFuture<'_, Result<String>> {
            self.inner.push(job)
        }

        fn reserve<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<Option<QueuedJob>>> {
            self.reserve_calls.fetch_add(1, Ordering::SeqCst);

            // The shape of the real one: a cluster shard with no master, which
            // refuses every command for its slots and does not recover on its
            // own.
            if self
                .remaining_failures
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Box::pin(async {
                    Err(Error::service_unavailable(
                        "Redis: slot 11221 has no reachable node: its master is gone",
                    ))
                });
            }

            self.inner.reserve(queue)
        }

        fn acknowledge<'q>(&'q self, job: &'q QueuedJob) -> BoxFuture<'q, Result<()>> {
            self.inner.acknowledge(job)
        }

        fn release<'q>(&'q self, job: &'q QueuedJob, delay: Duration) -> BoxFuture<'q, Result<()>> {
            self.inner.release(job, delay)
        }

        fn fail<'q>(&'q self, job: &'q QueuedJob, error: &'q str) -> BoxFuture<'q, Result<()>> {
            self.inner.fail(job, error)
        }

        fn size<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<u64>> {
            self.inner.size(queue)
        }

        fn clear<'q>(&'q self, queue: &'q str) -> BoxFuture<'q, Result<u64>> {
            self.inner.clear(queue)
        }
    }

    /// Options that retry a broker briskly, so the tests do not sleep.
    fn brisk(max_consecutive: u32) -> WorkerOptions {
        WorkerOptions::default()
            .sleep(Duration::from_millis(1))
            .max_error_backoff(Duration::from_millis(2))
            .max_consecutive_errors(max_consecutive)
    }

    #[tokio::test]
    async fn a_broker_that_fails_and_recovers_does_not_end_the_run() {
        // The production failure this exists for. `reserve` used to propagate,
        // which ended the process; under an orchestrator that is a restart
        // into the same outage, and a queue whose workers are all in
        // CrashLoopBackOff is not being drained by anybody.
        let _serial = reset(1);
        let broker = Arc::new(FlakyBroker::new(3));
        broker.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        let worker = Worker::new(
            Arc::clone(&broker) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(brisk(20).stop_when_empty());

        let stats = worker.run().await.expect("the run survives the outage");

        assert_eq!(stats.errors, 3, "each refusal is counted");
        assert_eq!(stats.processed, 1, "and the job still runs once the broker is back");
        assert_eq!(broker.size("default").await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_broker_that_never_recovers_ends_the_run_and_says_why() {
        // The other half. Riding out an outage must not become pretending to
        // work forever: a worker pointed at a broker that is genuinely gone
        // should exit non-zero, so a supervisor and an operator both notice.
        let broker = Arc::new(FlakyBroker::new(u32::MAX));

        let worker = Worker::new(
            Arc::clone(&broker) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        .with_options(brisk(4));

        let error = worker.run().await.expect_err("it gives up rather than looping forever");

        assert!(error.message().contains("slot 11221"), "{}", error.message());
        assert_eq!(broker.reserve_calls(), 4, "it stops at the allowance, not before or after");
    }

    #[tokio::test]
    async fn a_success_resets_the_allowance() {
        // Consecutive, not cumulative. A worker alive for days accumulates
        // unrelated blips, and a budget it slowly spent would eventually make
        // it exit for no reason at all.
        let _serial = reset(1);
        let broker = Arc::new(FlakyBroker::new(2));
        broker.push(QueuedJob::from_job(&Flaky).unwrap()).await.unwrap();

        let worker = Worker::new(
            Arc::clone(&broker) as Arc<dyn Queue>,
            registry(),
            Arc::new(Container::new()),
        )
        // Three would not survive a cumulative count: two failures,
        // then a success, then the idle turn that drains the queue.
        .with_options(brisk(3).stop_when_empty());

        let stats = worker.run().await.expect("two failures then a success is not three failures");

        assert_eq!(stats.errors, 2);
        assert_eq!(stats.processed, 1);
    }

    #[tokio::test]
    async fn a_stop_is_honoured_while_backing_off_from_a_broker() {
        // A worker waiting out an outage must still answer SIGTERM, or a
        // rollout during one sits out the whole termination grace period.
        let broker = Arc::new(FlakyBroker::new(u32::MAX));

        let worker = Arc::new(
            Worker::new(
                Arc::clone(&broker) as Arc<dyn Queue>,
                registry(),
                Arc::new(Container::new()),
            )
            .with_options(
                WorkerOptions::default()
                    .sleep(Duration::from_millis(20))
                    .max_error_backoff(Duration::from_millis(20))
                    .max_consecutive_errors(1_000),
            ),
        );

        let signalled = Arc::clone(&worker);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            signalled.stop();
        });

        let stats = tokio::time::timeout(Duration::from_secs(5), worker.run())
            .await
            .expect("the loop notices the stop rather than backing off forever")
            .expect("stopping is not a failure");

        assert!(stats.errors > 0, "it was in the middle of an outage");
    }

    #[test]
    fn the_broker_backoff_doubles_from_sleep_and_is_capped() {
        let options = WorkerOptions::default()
            .sleep(Duration::from_secs(1))
            .max_error_backoff(Duration::from_secs(30));

        assert_eq!(options.error_backoff(1), Duration::from_secs(1), "the first wait is `sleep`");
        assert_eq!(options.error_backoff(2), Duration::from_secs(2));
        assert_eq!(options.error_backoff(5), Duration::from_secs(16));
        assert_eq!(options.error_backoff(6), Duration::from_secs(30), "capped");
        assert_eq!(options.error_backoff(u32::MAX), Duration::from_secs(30), "never overflows");
    }

    #[test]
    fn broker_errors_are_not_job_outcomes() {
        // `total()` drives `--max-jobs`, and a broker outage must not spend a
        // worker's job budget without a job ever having run.
        let stats = WorkerStats { errors: 500, ..WorkerStats::default() };

        assert_eq!(stats.total(), 0);
    }
}

#[cfg(all(test, feature = "telemetry"))]
mod telemetry_tests {
    use std::sync::Mutex;

    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::job::Job;
    use crate::queue::MemoryQueue;
    use crate::telemetry::{JobOutcome, JobTiming, QueueObserver};
    use rainier_support::telemetry::testing::Recorder;

    const UPSTREAM: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    /// What the handler saw of the trace.
    static SEEN_TRACE: Mutex<Option<String>> = Mutex::new(None);
    /// The same, for the job queued with no trace at all.
    static SEEN_FRESH: Mutex<Option<String>> = Mutex::new(None);

    #[derive(Serialize, Deserialize)]
    struct Charge {
        card_number: String,
    }

    #[async_trait::async_trait]
    impl Job for Charge {
        const NAME: &'static str = "billing.charge";
        const TRIES: u32 = 2;

        // Not the default curve, so the release below shows the worker asked
        // this job rather than assuming.
        fn backoff(attempt: u32) -> Duration {
            Duration::from_secs(3600 * u64::from(attempt))
        }

        async fn handle(&self, _: &JobContext) -> Result<()> {
            if self.card_number == "traced" {
                *SEEN_TRACE.lock().unwrap() = rainier_request_tagging::propagation::current();
            }
            if self.card_number == "untraced" {
                *SEEN_FRESH.lock().unwrap() = rainier_request_tagging::propagation::current();
            }
            if self.card_number == "declined" {
                return Err(Error::internal("card declined"));
            }
            Ok(())
        }
    }

    #[derive(Serialize, Deserialize)]
    struct Sluggish;

    #[async_trait::async_trait]
    impl Job for Sluggish {
        const NAME: &'static str = "test.sluggish";
        const TRIES: u32 = 1;
        const TIMEOUT: Option<Duration> = Some(Duration::from_millis(5));

        async fn handle(&self, _: &JobContext) -> Result<()> {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        }
    }

    #[derive(Default)]
    struct Observed {
        started: Mutex<Vec<(String, String)>>,
        finished: Mutex<Vec<JobTiming>>,
        depths: Mutex<Vec<(String, u64)>>,
    }

    impl QueueObserver for Observed {
        fn started(&self, queue: &str, job: &str) {
            self.started.lock().unwrap().push((queue.into(), job.into()));
        }

        fn finished(&self, timing: &JobTiming) {
            self.finished.lock().unwrap().push(timing.clone());
        }

        fn depth(&self, queue: &str, depth: u64) {
            self.depths.lock().unwrap().push((queue.into(), depth));
        }
    }

    fn worker(queue: Arc<MemoryQueue>, observer: Arc<Observed>) -> Worker {
        let registry = JobRegistry::new().with::<Charge>().with::<Sluggish>();
        Worker::new(queue, Arc::new(registry), Arc::new(Container::new()))
            .with_options(WorkerOptions::default().stop_when_empty())
            .with_observer(observer)
    }

    fn charge(card: &str) -> QueuedJob {
        QueuedJob::from_job(&Charge { card_number: card.into() }).unwrap()
    }

    #[tokio::test]
    async fn a_processed_job_reports_its_wait_and_its_timings() {
        let queue = Arc::new(MemoryQueue::new());
        let observer = Arc::new(Observed::default());
        let waited = charge("4242").available_at(Utc::now() - chrono::Duration::seconds(30));
        queue.push(waited).await.unwrap();

        let outcome = worker(Arc::clone(&queue), Arc::clone(&observer)).run_next().await.unwrap();
        assert_eq!(outcome, Outcome::Processed);

        let started = observer.started.lock().unwrap().clone();
        assert_eq!(started, [("default".to_string(), "billing.charge".to_string())]);

        let timing = observer.finished.lock().unwrap()[0].clone();
        assert_eq!(timing.outcome, JobOutcome::Processed);
        assert_eq!(timing.job, "billing.charge");
        assert_eq!(timing.queue, "default");
        assert_eq!(timing.driver, "memory");
        assert_eq!(timing.attempt, 1);
        assert_eq!(timing.backoff, None);
        let wait = timing.wait.expect("a wait");
        assert!(wait >= Duration::from_secs(30) && wait < Duration::from_secs(40), "{wait:?}");
    }

    #[tokio::test]
    async fn a_failure_is_released_with_its_backoff_then_failed() {
        let queue = Arc::new(MemoryQueue::new());
        let observer = Arc::new(Observed::default());
        queue.push(charge("declined")).await.unwrap();
        let worker = worker(Arc::clone(&queue), Arc::clone(&observer));

        assert_eq!(worker.run_next().await.unwrap(), Outcome::Released);
        // Released with a delay; make it due again rather than wait it out.
        let retry = queue.pending("default").remove(0).available_at(Utc::now());
        queue.clear("default").await.unwrap();
        queue.push(retry).await.unwrap();
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Failed);

        let finished = observer.finished.lock().unwrap().clone();
        assert_eq!(finished[0].outcome, JobOutcome::Released);
        assert_eq!(finished[0].backoff, Some(Duration::from_secs(3600)), "the job's own backoff");
        assert_eq!(finished[1].outcome, JobOutcome::Failed);
        assert_eq!(finished[1].attempt, 2);
    }

    #[tokio::test]
    async fn a_timeout_is_its_own_outcome() {
        let queue = Arc::new(MemoryQueue::new());
        let observer = Arc::new(Observed::default());
        queue.push(QueuedJob::from_job(&Sluggish).unwrap()).await.unwrap();

        assert_eq!(
            worker(Arc::clone(&queue), Arc::clone(&observer)).run_next().await.unwrap(),
            Outcome::Failed
        );
        assert_eq!(observer.finished.lock().unwrap()[0].outcome, JobOutcome::TimedOut);
    }

    #[tokio::test]
    async fn each_phase_is_its_own_span_and_the_payload_is_never_one_of_them() {
        let recorder = Recorder::new();
        let _guard = recorder.install();
        let queue = Arc::new(MemoryQueue::new());
        queue.push(charge("4111111111111111")).await.unwrap();

        worker(queue, Arc::new(Observed::default())).run_next().await.unwrap();

        let process = recorder.span("queue.process");
        assert_eq!(process.field("otel.kind"), Some("consumer"));
        assert_eq!(process.field("messaging.destination.name"), Some("default"));
        assert_eq!(process.field("rainier.job.name"), Some("billing.charge"));
        assert_eq!(process.field("rainier.job.attempt"), Some("1"));
        assert_eq!(process.field("rainier.job.outcome"), Some("processed"));
        assert_eq!(process.field("rainier.job.runner"), Some("in_process"));
        assert!(process.field("messaging.queue.wait_ms").is_some());
        assert!(process.field("rainier.queue.reserve_ms").is_some());

        for child in ["queue.deserialize", "queue.handle", "queue.ack"] {
            assert_eq!(recorder.span(child).parent, Some(process.id), "{child} under process");
        }
        assert!(
            !recorder.everything().contains("4111111111111111"),
            "the payload never reaches a span"
        );
    }

    #[tokio::test]
    async fn the_dispatching_trace_crosses_the_queue() {
        let queue = Arc::new(MemoryQueue::new());
        let registry = Arc::new(JobRegistry::new().with::<Charge>());
        let manager = crate::QueueManager::new(Arc::clone(&queue) as _, Arc::clone(&registry));

        rainier_request_tagging::propagation::scope(Some(UPSTREAM.to_string()), async {
            manager.dispatch(Charge { card_number: "traced".into() }).await.unwrap();
        })
        .await;
        assert_eq!(queue.pending("default")[0].traceparent.as_deref(), Some(UPSTREAM));

        worker(queue, Arc::new(Observed::default())).run_next().await.unwrap();

        let seen = SEEN_TRACE.lock().unwrap().clone().expect("the handler saw a trace");
        let seen = rainier_request_tagging::TraceContext::parse(&seen).unwrap();
        assert_eq!(seen.trace_id(), "4bf92f3577b34da6a3ce929d0e0e4736", "the same trace");
    }

    /// The manager `Relay` dispatches through, as an application's job would
    /// resolve one.
    static RELAY_MANAGER: std::sync::OnceLock<Arc<crate::QueueManager>> =
        std::sync::OnceLock::new();

    /// A job that queues another: request → job → job.
    #[derive(Serialize, Deserialize)]
    struct Relay;

    #[async_trait::async_trait]
    impl Job for Relay {
        const NAME: &'static str = "test.relay";

        async fn handle(&self, _: &JobContext) -> Result<()> {
            let manager = RELAY_MANAGER.get().expect("the test set it");
            manager.dispatch(Charge { card_number: "relayed".into() }).await?;
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_request_its_job_and_that_jobs_job_are_one_trace() {
        let recorder = Recorder::new();
        let _guard = recorder.install();
        let queue = Arc::new(MemoryQueue::new());
        let registry = Arc::new(JobRegistry::new().with::<Relay>().with::<Charge>());
        let manager =
            Arc::new(crate::QueueManager::new(Arc::clone(&queue) as _, Arc::clone(&registry)));
        let _ = RELAY_MANAGER.set(Arc::clone(&manager));

        // The request: what the `Trace` middleware puts in force.
        rainier_request_tagging::propagation::scope(Some(UPSTREAM.to_string()), async {
            manager.dispatch(Relay).await.unwrap();
        })
        .await;

        let worker = Worker::new(queue.clone(), registry, Arc::new(Container::new()))
            .with_options(WorkerOptions::default().stop_when_empty());
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Processed, "the relay");
        let relayed = queue.pending("default");
        assert_eq!(relayed.len(), 1, "the relay queued its job");
        let carried = relayed[0].traceparent.as_deref().expect("carries the trace");
        assert_eq!(
            rainier_request_tagging::TraceContext::parse(carried).unwrap().trace_id(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Processed, "the relayed job");

        let traces: Vec<Option<String>> = recorder
            .spans()
            .into_iter()
            .filter(|s| s.name == "queue.process")
            .map(|s| s.field("trace_id").map(str::to_string))
            .collect();
        assert_eq!(traces.len(), 2);
        assert!(
            traces.iter().all(|t| t.as_deref() == Some("4bf92f3577b34da6a3ce929d0e0e4736")),
            "{traces:?}"
        );
    }

    #[tokio::test]
    async fn the_process_span_records_the_trace_it_joined() {
        // `trace_id` is what log lines and Lookout read: without it a job's
        // batch was a trace of its own, apart from the request that queued it.
        let recorder = Recorder::new();
        let _guard = recorder.install();
        let queue = Arc::new(MemoryQueue::new());
        let mut job = charge("4242");
        job.traceparent = Some(UPSTREAM.to_string());
        queue.push(job).await.unwrap();

        worker(queue, Arc::new(Observed::default())).run_next().await.unwrap();

        let process = recorder.span("queue.process");
        assert_eq!(process.field("trace_id"), Some("4bf92f3577b34da6a3ce929d0e0e4736"));
    }

    #[tokio::test]
    async fn a_job_queued_with_no_trace_starts_one_that_its_own_dispatches_join() {
        let recorder = Recorder::new();
        let _guard = recorder.install();
        let queue = Arc::new(MemoryQueue::new());
        queue.push(charge("untraced")).await.unwrap();
        assert_eq!(queue.pending("default")[0].traceparent, None);

        worker(queue, Arc::new(Observed::default())).run_next().await.unwrap();

        let process = recorder.span("queue.process");
        let started = process.field("trace_id").expect("a trace of its own");
        assert_eq!(started.len(), 32);
        // What a dispatch from inside the job would carry: the same trace.
        let seen = SEEN_FRESH.lock().unwrap().clone().expect("the handler saw a trace");
        let seen = rainier_request_tagging::TraceContext::parse(&seen).unwrap();
        assert_eq!(seen.trace_id(), started);
    }

    #[tokio::test]
    async fn the_depth_is_sampled_off_the_job_path() {
        let queue = Arc::new(MemoryQueue::new());
        let observer = Arc::new(Observed::default());
        for _ in 0..5 {
            queue.push(charge("4242")).await.unwrap();
        }

        // An hour-long interval whose first tick is immediate: one sample, on
        // the sampler's own task.
        let worker = worker(Arc::clone(&queue), Arc::clone(&observer))
            .sample_depth_every(Some(Duration::from_secs(3600)));
        let sampler = worker.sample_depth(Running::default()).expect("an observer, so a sampler");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(*observer.depths.lock().unwrap(), [("default".to_string(), 5)]);
        drop(sampler);

        // And processing five jobs adds no samples: depth is never per job.
        worker.run().await.unwrap();
        assert_eq!(observer.finished.lock().unwrap().len(), 5);
        assert!(observer.depths.lock().unwrap().len() <= 2, "at most the run's own first tick");
    }

    #[tokio::test]
    async fn without_an_observer_nothing_is_sampled_or_reported() {
        let queue = Arc::new(MemoryQueue::new());
        queue.push(charge("4242")).await.unwrap();
        let registry = JobRegistry::new().with::<Charge>();
        let worker = Worker::new(queue, Arc::new(registry), Arc::new(Container::new()))
            .with_options(WorkerOptions::default().stop_when_empty());

        assert!(worker.sample_depth(Running::default()).is_none());
        assert_eq!(worker.run_next().await.unwrap(), Outcome::Processed);
    }

    #[tokio::test]
    async fn with_a_bus_each_queue_is_sampled_with_this_workers_jobs_and_slots() {
        let queue = Arc::new(MemoryQueue::new());
        for _ in 0..3 {
            queue.push(charge("4242")).await.unwrap();
        }
        let events = Arc::new(Dispatcher::new());
        // (queue, depth, busy, capacity, interval in ms)
        type Seen = (String, Option<u64>, u64, u64, u64);
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let into = Arc::clone(&seen);
        events.on_activity("test", move |activity, _| {
            if activity.kind() == "queue.sample" {
                let f = activity.collect_fields();
                let n = |name: &str| match f.get(name) {
                    Some(rainier_events::Value::U64(n)) => Some(*n),
                    _ => None,
                };
                into.lock().unwrap().push((
                    f.text("messaging.destination.name").unwrap_or_default().to_string(),
                    n("rainier.queue.depth"),
                    n("rainier.queue.busy").unwrap(),
                    n("rainier.queue.capacity").unwrap(),
                    n("rainier.queue.interval_ms").unwrap(),
                ));
            }
            Ok(())
        });
        let registry = JobRegistry::new().with::<Charge>();
        let worker = Worker::new(queue, Arc::new(registry), Arc::new(Container::new()))
            .with_events(Arc::clone(&events))
            .with_options(
                WorkerOptions::default()
                    .queues(["default", "mail"])
                    .concurrency(4)
                    .queue_limit("mail", 2),
            )
            .sample_depth_every(Some(Duration::from_secs(3600)));

        let running = Running::default();
        running.started("default");
        let sampler = worker.sample_depth(running).expect("a bus, so a sampler");
        tokio::time::sleep(Duration::from_millis(20)).await;
        events.settled().await;
        drop(sampler);

        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            seen,
            [
                ("default".to_string(), Some(3), 1, 4, 3_600_000),
                ("mail".to_string(), Some(0), 0, 2, 3_600_000),
            ]
        );
    }
}
