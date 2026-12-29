//! Lookout, wired into the framework — the `lookout` feature.
//!
//! Everything [`rainier_lookout`] exports is re-exported here, so
//! `rainier_framework::lookout::{Lookout, LookoutConfig, Store, …}` is the one
//! path an application needs. What this module adds is the framework's side:
//! what [`Rainier::boot`](crate::Rainier::boot) does with it, the
//! [`migrations`], the console commands, and [`shutdown`].
//!
//! # What boot does
//!
//! With the feature compiled in, boot reads [`LookoutConfig::from_env`]
//! (through the framework's `Env`, with `APP_ENV` from the configuration),
//! applies every [`Rainier::with_lookout`](crate::Rainier::with_lookout)
//! adjustment on top, and — when the result is enabled:
//!
//! 1. builds the [`Lookout`] **before** the tracing subscriber, and installs
//!    [`rainier_events::log_layer::LogLayer`] beside the log lines, so log
//!    lines reach the bus at the level Lookout asks for (see
//!    [`TelemetrySettings::subscriber`](crate::observability::TelemetrySettings::subscriber));
//! 2. builds the store — [`MemoryStore`], a [`DatabaseStore`] on the named
//!    connection, or a [`CacheStore`] on the named cache store — and binds
//!    [`Lookout`] and `Arc<dyn Store>` in the container;
//! 3. reads who a request was for from the
//!    [`Authenticated`](rainier_auth::Authenticated) marker the `Authenticate`
//!    middleware leaves on the response;
//! 4. subscribes to the application's event bus ([`Lookout::subscribe`]):
//!    one subscriber, `lookout`, hearing what each request, job, command and
//!    scheduled task did, in the unit of work it did it in;
//! 5. puts Lookout's middleware in the global stack, just inside `Trace`;
//! 6. mounts the dashboard at [`Dashboard::path`](config::Dashboard::path),
//!    outside every middleware group, behind the [`LookoutGate`] described
//!    under [access](#who-may-see-the-dashboard);
//! 7. starts the background writer once the application has booted.
//!
//! An invalid `LOOKOUT_*` variable **fails the boot**, like a misspelled
//! `QUEUE_DRIVER`: a typo in a deployment should stop it, not silently record
//! nothing. A disabled Lookout binds nothing and mounts nothing.
//!
//! # Who may see the dashboard
//!
//! In the local environment with
//! [`open_locally`](config::Dashboard::open_locally), everyone. Anywhere else
//! the viewer is authenticated with [`Dashboard::guard`](config::Dashboard::guard)
//! (the default guard when `None`) and must pass
//! [`Dashboard::ability`](config::Dashboard::ability) — `viewLookout` unless
//! changed — on the application's `Gate`. Both are generic over the
//! application's user type, which the framework cannot name, so the
//! application says it once:
//!
//! ```ignore
//! Rainier::new(".")
//!     .with_lookout_viewers::<User>()
//!     .with_instance(Gate::<User>::new().define_simple("viewLookout", |u: &User| u.is_admin))
//! ```
//!
//! Without that call, or without a `Gate<User>` and `AuthManager<User>` bound,
//! or without the ability defined on it, the answer is no — and "no" is the
//! router's own 404.
//!
//! An application whose idea of "may see it" lives on the request rather than
//! the user — groups carried in the session, say — names a predicate instead
//! of a gate ability:
//!
//! ```ignore
//! Rainier::new(".")
//!     .with_lookout_viewers_where(|_user: &User, request: &Request| is_admin(request))
//! ```
//!
//! The predicate runs only for a viewer the guard authenticated, and sees the
//! request with its session loaded.
//!
//! When the answer needs a query — group membership in a table, say — use the
//! async form. It is handed the same two references and returns a `'static`
//! future, so take what the query needs (an id) before the `async` block:
//!
//! ```ignore
//! Rainier::new(".")
//!     .with_lookout_viewers_where_async(|user: &User, _request: &Request| {
//!         let id = user.id;
//!         Box::pin(async move { groups().is_administrator(id).await.unwrap_or(false) })
//!     })
//! ```
//!
//! An error in it should answer `false`: the dashboard is refused, never
//! opened, when the check cannot be made.
//!
//! # A tracing subscriber of your own
//!
//! Everything but log lines reaches Lookout on the event bus, whatever
//! subscriber the application installs. Log lines need the log layer in it:
//! an application that installs its own (or boots
//! [`without_tracing`](crate::Rainier::without_tracing)) adds the layer
//! itself, and boot logs a warning saying it could not:
//!
//! ```ignore
//! let app = Rainier::new(".").without_tracing().boot().await?;
//! tracing_subscriber::registry()
//!     .with(my_layers)
//!     .with(rainier_events::log_layer::LogLayer::new())
//!     .init();
//! ```
//!
//! Keep `RUST_LOG` off the log layer: a global filter decides for every
//! layer, and would drop the lines below its level that Lookout asked for.
//! Put the filter on your own layers with `.with_filter(...)`.

use std::sync::{Arc, Mutex, OnceLock, Weak};

use chrono::{DateTime, Utc};
use rainier_auth::{AuthManager, Authenticatable, Gate};
use rainier_config::{Config, Env};
use rainier_console::{Arguments, Command};
use rainier_container::Application;
use rainier_database::Migrator;
use rainier_http::Request;
use rainier_support::{BoxFuture, Error, Result};

pub use rainier_lookout::*;

use crate::keys;

/// The migrations Lookout's database store needs, to merge into the
/// application's own — the same opt-in as `DatabaseQueue::migrations()` and
/// `DatabaseSessionStore::migrations()`:
///
/// ```ignore
/// app.instance(
///     Migrator::new()
///         .merge(app_migrations())
///         .merge(rainier_framework::lookout::migrations()),
/// );
/// ```
///
/// Only needed with `LOOKOUT_STORE=database`. The tables are named
/// `lookout_*`; the migrations `rainier_lookout_000N_…`.
#[must_use]
pub fn migrations() -> Migrator {
    DatabaseStore::migrations()
}

/// One adjustment to the configuration, from
/// [`Rainier::with_lookout`](crate::Rainier::with_lookout).
pub(crate) type Adjustment = Box<dyn FnOnce(LookoutConfig) -> LookoutConfig>;

/// Builds the dashboard's access check for one user type — see
/// [`Rainier::with_lookout_viewers`](crate::Rainier::with_lookout_viewers).
pub(crate) type Viewers =
    Arc<dyn Fn(Weak<Application>, config::Dashboard) -> http::AccessCheck + Send + Sync>;

/// The configuration boot uses: the environment, then the adjustments.
pub(crate) fn configure(
    env: &Env,
    config: &Config,
    adjustments: Vec<Adjustment>,
) -> Result<LookoutConfig> {
    let app_env = config.get(keys::APP_ENV).unwrap_or_default().to_string();
    let mut lookout = LookoutConfig::from_lookup(|name| {
        if name == "APP_ENV" {
            Some(app_env.clone())
        } else {
            env.get(name)
        }
    })
    .map_err(|e| Error::internal(format!("lookout: {e}")))?;
    for adjust in adjustments {
        lookout = adjust(lookout);
    }
    // Real user monitoring signs the token each response carries. Every
    // replica must sign alike, so the key comes from what they share: the
    // application key, through a derivation of its own so the RUM token
    // reveals nothing about it. Without either, a key of this process's own:
    // reports then verify only on the replica that answered the request.
    if lookout.rum.enabled && lookout.rum.secret.is_empty() {
        lookout.rum.secret =
            if let Some(key) = env.get("APP_KEY").filter(|key| !key.trim().is_empty()) {
                rainier_lookout::rum::derive_secret(key.as_bytes())
            } else {
                tracing::warn!(
                    "lookout: LOOKOUT_RUM is on with neither LOOKOUT_RUM_SECRET nor APP_KEY set; \
                 browser reports will verify only on the replica that served the request"
                );
                rainier_lookout::rum::random_secret()
            };
    }
    lookout.validate().map_err(|e| Error::internal(format!("lookout: {e}")))?;
    Ok(lookout)
}

/// Say who the current request was made by, for Lookout — a no-op when
/// Lookout is off, unbound, or [`Capture::user`](config::Capture::user) is
/// off, so it is safe to call from any application's authentication path.
///
/// ```no_run
/// use rainier_framework::lookout::{describe_user, LookoutUser};
///
/// describe_user(LookoutUser::new("42").name("Ada").email("ada@example.com"));
/// ```
pub fn describe_user(user: LookoutUser) {
    if let Some(app) = rainier_container::try_facade_application() {
        if let Ok(lookout) = app.resolve::<Lookout>() {
            lookout.describe_user(None, user);
        }
    }
}

/// Say what the current request's session is, in the application's own
/// terms — `describe_session("profile", "ada")` — for Lookout. A Lookout
/// session is always the browser's; this labels it, tagging the request
/// `name:value` and, with real user monitoring on, the browser's reports from
/// the session too. A no-op when Lookout is off or unbound, or the label is
/// not one it accepts (see [`Lookout::describe_session`]), so it is safe to
/// call from any application's authentication path.
///
/// ```no_run
/// use rainier_framework::lookout::describe_session;
///
/// describe_session("profile", "ada");
/// ```
pub fn describe_session(name: &str, value: impl Into<String>) {
    if let Some(app) = rainier_container::try_facade_application() {
        if let Ok(lookout) = app.resolve::<Lookout>() {
            lookout.describe_session(None, name, value);
        }
    }
}

/// The environment name the dashboard's gate is given. [`LookoutConfig::local`]
/// is the authority — an application can turn it off in a local environment,
/// or on in a test — so the gate sees `local` exactly when it is set.
pub(crate) fn gate_environment(local: bool, environment: &str) -> String {
    match (local, http::is_local(environment)) {
        (true, _) => "local".to_string(),
        (false, true) => "local (not treated as local)".to_string(),
        (false, false) => environment.to_string(),
    }
}

/// How an authenticated viewer is authorised: the bound `Gate<U>`'s ability,
/// or the application's own predicate over the user and the request.
pub(crate) type ViewerPredicate<U> = Arc<ViewerFn<U>>;

/// The predicate itself, unshared.
///
/// Asynchronous, so an application can ask its database; a synchronous
/// predicate is wrapped into one by `with_lookout_viewers_where`. The future
/// is `'static`: whatever it needs from the user or the request is taken
/// before it starts.
pub(crate) type ViewerFn<U> = dyn Fn(&U, &Request) -> BoxFuture<'static, bool> + Send + Sync;

/// The access check for viewers of type `U`: authenticate with the
/// dashboard's guard, then ask the bound `Gate<U>` for its ability — or,
/// given `predicate`, ask that instead.
pub(crate) fn viewers<U: Authenticatable>(predicate: Option<ViewerPredicate<U>>) -> Viewers {
    Arc::new(move |app: Weak<Application>, dashboard: config::Dashboard| -> http::AccessCheck {
        let predicate = predicate.clone();
        Arc::new(move |request: &Request| -> BoxFuture<'static, bool> {
            // A header-only copy: the check outlives the borrow, and a guard
            // reads nothing but the headers and the session.
            let copy = Request::new(
                request.method().clone(),
                request.uri().clone(),
                request.headers().clone(),
                Default::default(),
            );
            let app = app.clone();
            let guard = dashboard.guard.clone();
            let ability = dashboard.ability.clone();
            let predicate = predicate.clone();
            Box::pin(async move {
                let Some(app) = app.upgrade() else { return false };
                allows::<U>(&app, copy, guard.as_deref(), &ability, predicate.as_deref()).await
            })
        })
    })
}

async fn allows<U: Authenticatable>(
    app: &Application,
    mut request: Request,
    guard: Option<&str>,
    ability: &str,
    predicate: Option<&ViewerFn<U>>,
) -> bool {
    let decision = decide(app, &mut request, guard, ability, predicate).await;
    if let Err(reason) = decision {
        // Why a viewer was turned away, for the operator: the response is the
        // router's own 404 and says nothing. The reason only — never the
        // cookie, the session id or the user.
        tracing::info!(target: "rainier_lookout::gate", reason, "lookout: dashboard refused");
    }
    decision.is_ok()
}

async fn decide<U: Authenticatable>(
    app: &Application,
    request: &mut Request,
    guard: Option<&str>,
    ability: &str,
    predicate: Option<&ViewerFn<U>>,
) -> std::result::Result<(), &'static str> {
    let auth = app.resolve::<AuthManager<U>>().map_err(|_| "no AuthManager is bound")?;

    // The dashboard is mounted outside the `web` group, so nothing has loaded
    // the session. Load it here, read-only: running `StartSession` on these
    // routes would set a cookie on a refused request's 404, and the 404 must
    // be indistinguishable from a path that does not exist.
    //
    // No session is not fatal: a guard that reads a header may still
    // authenticate. Kept so a refusal can say what was missing.
    let no_session = match read_session(app, request).await {
        Ok(session) => {
            request.extensions_mut().insert(session);
            None
        }
        Err(reason) => Some(reason),
    };

    let user = match guard {
        Some(name) => auth.user_via(name, request).await,
        None => auth.user(request).await,
    };
    let user = match user {
        Ok(Some(user)) => user,
        Ok(None) => return Err(no_session.unwrap_or("the session has no authenticated user")),
        Err(_) => return Err("the guard failed"),
    };
    let allowed = match predicate {
        Some(predicate) => predicate(&user, request).await,
        None => match app.resolve::<Gate<U>>() {
            Ok(gate) => gate.allows::<()>(ability, &user, None),
            Err(_) => return Err("no Gate is bound"),
        },
    };
    if allowed {
        Ok(())
    } else {
        Err("the viewer is authenticated but not allowed")
    }
}

async fn read_session(
    app: &Application,
    request: &Request,
) -> std::result::Result<rainier_session::Session, &'static str> {
    let manager = app
        .resolve::<rainier_session::SessionManager>()
        .map_err(|_| "no SessionManager is bound")?;
    let value = request.cookie(&manager.config().cookie).ok_or("no session cookie")?;
    let (id, carried) =
        manager.store().decode(value).map_err(|_| "the session cookie did not decode")?;
    let data = match carried {
        Some(data) => data,
        None => manager
            .read(&id)
            .await
            .map_err(|_| "the session store failed")?
            .ok_or("the session cookie names no stored session")?,
    };
    Ok(rainier_session::Session::restore(id, data))
}

/// Build the store `kind` names, from what boot has already bound.
pub(crate) fn build_store(app: &Application, kind: &config::StoreKind) -> Result<Arc<dyn Store>> {
    Ok(match kind {
        config::StoreKind::Memory => Arc::new(MemoryStore::new(config::DEFAULT_CACHE_CAPACITY)),
        config::StoreKind::Database { connection } => {
            let databases = app.resolve::<rainier_database::DatabaseManager>().map_err(|_| {
                Error::internal(
                    "lookout: LOOKOUT_STORE is \"database\", but no database is configured",
                )
            })?;
            let db = databases
                .resolve(connection.as_deref())
                .map_err(|e| Error::internal(format!("lookout: {}", e.message())))?;
            Arc::new(DatabaseStore::new(db.clone()))
        }
        config::StoreKind::Cache { store, capacity } => {
            let caches = app.resolve::<rainier_cache::CacheManager>()?;
            let cache = match store {
                None => Arc::clone(caches.store()),
                Some(name) => Arc::clone(caches.store_named(name).ok_or_else(|| {
                    Error::internal(format!(
                        "lookout: LOOKOUT_CACHE_STORE names `{name}`, which is not a declared \
                         cache store"
                    ))
                })?),
            };
            // Lookout's own writes, unobserved: what it records is not the
            // application's cache traffic, and counting it would grow the
            // count it is writing.
            let cache = cache.unobserved().unwrap_or(cache);
            Arc::new(CacheStore::new(cache, *capacity))
        }
    })
}

/// The layer boot adds to the tracing subscriber for Lookout: log lines on
/// the bus ([`rainier_events::log_layer`]), at the level Lookout asks for.
///
/// Only events reach it, and the spans that mark Lookout's own work — what
/// it needs to skip lines written inside them. Every other span stays as
/// `RUST_LOG` has it: the layer's filter is its own, so it neither builds
/// spans nobody else wanted nor switches off any that another layer wants.
pub(crate) fn log_layer() -> crate::observability::SubscriberLayer {
    use rainier_events::log_layer::{LogLayer, INTERNAL_FIELD};
    use tracing_subscriber::Layer as _;
    LogLayer::new()
        .with_filter(tracing_subscriber::filter::filter_fn(|meta| {
            meta.is_event() || meta.fields().field(INTERNAL_FIELD).is_some()
        }))
        .boxed()
}

/// The store the recorder writes to, filled in once boot has built the real
/// one.
///
/// The recorder has to exist before the tracing subscriber — whether the
/// subscriber carries the log layer depends on it — and the subscriber has to exist before boot opens databases
/// and caches, so their failures are logged. The store needs those databases
/// and caches. So the recorder starts with this, and boot fills it in; the
/// writer is not started until it has been.
#[derive(Default)]
pub(crate) struct DeferredStore {
    inner: OnceLock<Arc<dyn Store>>,
}

impl DeferredStore {
    pub(crate) fn set(&self, store: Arc<dyn Store>) {
        let _ = self.inner.set(store);
    }

    fn get(&self) -> Result<&Arc<dyn Store>> {
        self.inner.get().ok_or_else(|| Error::internal("lookout: the store is not built yet"))
    }
}

impl Store for DeferredStore {
    fn name(&self) -> &'static str {
        self.inner.get().map_or("pending", |s| s.name())
    }

    fn store(&self, batches: Vec<Batch>) -> BoxFuture<'_, Result<()>> {
        match self.get() {
            Ok(store) => store.store(batches),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn store_counting(
        &self,
        batches: Vec<Batch>,
        counted: Vec<rainier_lookout::entry::Aggregate>,
    ) -> BoxFuture<'_, Result<()>> {
        match self.get() {
            Ok(store) => store.store_counting(batches, counted),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn batches(&self, query: BatchQuery) -> BoxFuture<'_, Result<Vec<BatchSummary>>> {
        match self.get() {
            Ok(store) => store.batches(query),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn hold(&self, batches: Vec<Batch>, ttl: std::time::Duration) -> BoxFuture<'_, Result<()>> {
        match self.get() {
            Ok(store) => store.hold(batches, ttl),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn release(&self, trace_id: &str) -> BoxFuture<'_, Result<Option<Batch>>> {
        match self.get() {
            Ok(store) => store.release(trace_id),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn store_uncounted(&self, batches: Vec<Batch>) -> BoxFuture<'_, Result<()>> {
        match self.get() {
            Ok(store) => store.store_uncounted(batches),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn batch(&self, id: &str) -> BoxFuture<'_, Result<Option<Batch>>> {
        match self.get() {
            Ok(store) => store.batch(id),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn entries(
        &self,
        entry_type: EntryType,
        before: Option<DateTime<Utc>>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Entry>>> {
        match self.get() {
            Ok(store) => store.entries(entry_type, before, limit),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn aggregates(&self, query: AggregateQuery) -> BoxFuture<'_, Result<Vec<Aggregate>>> {
        match self.get() {
            Ok(store) => store.aggregates(query),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn aggregate_rows(
        &self,
        entry_type: EntryType,
        period_s: u32,
        since: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<Vec<Aggregate>>> {
        match self.get() {
            Ok(store) => store.aggregate_rows(entry_type, period_s, since),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn family_entries(
        &self,
        entry_type: EntryType,
        key: &str,
        before: Option<DateTime<Utc>>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Entry>>> {
        match self.get() {
            Ok(store) => store.family_entries(entry_type, key, before, limit),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn model_changes(
        &self,
        model: &str,
        before: Option<DateTime<Utc>>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<Entry>>> {
        match self.get() {
            Ok(store) => store.model_changes(model, before, limit),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn cases(
        &self,
        query: rainier_lookout::cases::CaseQuery,
    ) -> BoxFuture<'_, Result<Vec<rainier_lookout::cases::Case>>> {
        match self.get() {
            Ok(store) => store.cases(query),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn case(&self, id: &str) -> BoxFuture<'_, Result<Option<rainier_lookout::cases::Case>>> {
        match self.get() {
            Ok(store) => store.case(id),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn save_case(&self, case: rainier_lookout::cases::Case) -> BoxFuture<'_, Result<()>> {
        match self.get() {
            Ok(store) => store.save_case(case),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn prune(
        &self,
        batches_before: DateTime<Utc>,
        aggregates_before: DateTime<Utc>,
    ) -> BoxFuture<'_, Result<u64>> {
        match self.get() {
            Ok(store) => store.prune(batches_before, aggregates_before),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }

    fn clear(&self) -> BoxFuture<'_, Result<()>> {
        match self.get() {
            Ok(store) => store.clear(),
            Err(e) => Box::pin(async move { Err(e) }),
        }
    }
}

/// The running writer, kept in the container for the life of the process.
pub(crate) struct Writer(Mutex<Option<WriterHandle>>);

impl Writer {
    pub(crate) fn new(handle: WriterHandle) -> Self {
        Self(Mutex::new(Some(handle)))
    }
}

/// How often each process samples its database pools for Lookout.
pub const POOL_SAMPLE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

/// The running pool sampler, kept in the container for the life of the
/// process. See [`start_pool_sampler`].
pub(crate) struct PoolSampler(Mutex<Option<tokio::task::JoinHandle<()>>>);

/// Every distinct database connection, named — `default` for one with no
/// name of its own.
fn named_connections(
    databases: &rainier_database::DatabaseManager,
) -> Vec<(String, rainier_database::Database)> {
    let mut out: Vec<(String, rainier_database::Database)> = Vec::new();
    for name in databases.connection_names() {
        let Some(db) = databases.connection(name) else { continue };
        if !out.iter().any(|(_, seen)| seen.shares_changes_with(db)) {
            out.push((name.to_string(), db.clone()));
        }
    }
    let default = databases.default_connection();
    if !out.iter().any(|(_, seen)| seen.shares_changes_with(default)) {
        out.insert(0, ("default".to_string(), default.clone()));
    }
    out
}

/// Sample every database connection's pool on [`POOL_SAMPLE_INTERVAL`] and
/// publish each as a `db.pool.sample` activity, which Lookout rolls into its
/// `database_facet` aggregates (`GET {lookout}/api/database`).
///
/// A sample reads the pool's own counts, which need no connection, and on
/// MySQL and MariaDB asks the server — on an idle connection only, never one a
/// request is waiting for — how many connections the application's user holds
/// against its `MAX_USER_CONNECTIONS` and the server against
/// `max_connections`. `None` without a database manager or a bus.
pub(crate) fn start_pool_sampler(app: &Application) -> Option<PoolSampler> {
    let databases = app.resolve::<rainier_database::DatabaseManager>().ok()?;
    let events = app.resolve::<rainier_events::Dispatcher>().ok()?;
    let connections = named_connections(&databases);
    if connections.is_empty() {
        return None;
    }
    let handle = tokio::spawn(async move {
        let mut tick = tokio::time::interval(POOL_SAMPLE_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            for (name, db) in &connections {
                let Some(usage) = db.pool_usage().await else { continue };
                let dialect = db.dialect();
                events.publish_activity_with(|| rainier_database::PoolSampled {
                    connection: name.clone(),
                    dialect,
                    usage,
                    interval: POOL_SAMPLE_INTERVAL,
                });
            }
        }
    });
    Some(PoolSampler(Mutex::new(Some(handle))))
}

/// Write everything Lookout has closed so far. Does nothing when Lookout is
/// not enabled. `serve`, `queue:work` and `schedule:run` call it as they
/// finish.
pub async fn flush(app: &Application) {
    if let Ok(lookout) = app.resolve::<Lookout>() {
        lookout.flush().await;
    }
}

/// Flush, then stop the background writer. Call once, as the process exits —
/// after the console has run, so the command's own batch is written too:
///
/// ```ignore
/// let code = rainier_framework::console("app").run_from_env(&app).await;
/// rainier_framework::lookout::shutdown(&app).await;
/// std::process::exit(code);
/// ```
///
/// Nothing is recorded after it — later batches wait for a writer that is
/// gone — so it is the last thing a process does.
pub async fn shutdown(app: &Application) {
    let Ok(lookout) = app.resolve::<Lookout>() else { return };
    if let Ok(sampler) = app.resolve::<PoolSampler>() {
        if let Some(handle) =
            sampler.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
        {
            handle.abort();
        }
    }
    lookout.flush().await;
    let handle = app.resolve::<Writer>().ok().and_then(|writer| {
        writer.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    });
    if let Some(handle) = handle {
        handle.shutdown().await;
    }
}

/// `lookout:prune`, `lookout:clear` and `lookout:status`, for a console that
/// is built before the application — [`console`](crate::commands::console)
/// registers them.
///
/// Each resolves the booted [`Lookout`] when it runs and hands over to the
/// command of the same name in [`rainier_lookout::commands`]. With Lookout
/// not enabled, each says so and fails.
#[must_use]
pub fn console_commands() -> Vec<Arc<dyn Command>> {
    let config = Arc::new(LookoutConfig::default());
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new(1));
    commands::commands(store, config)
        .into_iter()
        .map(|prototype| Arc::new(Delegate { prototype }) as Arc<dyn Command>)
        .collect()
}

/// One of Lookout's commands, built over the booted Lookout when it runs.
struct Delegate {
    /// For its name, description and help.
    prototype: Arc<dyn Command>,
}

#[async_trait::async_trait]
impl Command for Delegate {
    fn name(&self) -> &str {
        self.prototype.name()
    }

    fn description(&self) -> &str {
        self.prototype.description()
    }

    fn help(&self) -> Option<&str> {
        self.prototype.help()
    }

    async fn handle(&self, args: &Arguments, app: &Application) -> Result<i32> {
        let Ok(lookout) = app.resolve::<Lookout>() else {
            eprintln!("Lookout is not enabled. Set LOOKOUT_ENABLED=true to turn it on.");
            return Ok(rainier_console::exit::FAILURE);
        };
        let store: Arc<dyn Store> = match app.resolve::<Arc<dyn Store>>() {
            Ok(store) => Arc::clone(&*store),
            Err(_) => Arc::clone(lookout.store()),
        };
        let real = commands::commands(store, Arc::new(lookout.config().clone()))
            .into_iter()
            .find(|command| command.name() == self.prototype.name())
            .ok_or_else(|| Error::internal(format!("no Lookout command `{}`", self.name())))?;
        real.handle(args, app).await
    }
}

#[cfg(test)]
mod tests;
