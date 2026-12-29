//! Bootstrapping — [`Rainier`], the builder that assembles an application.
//!
//! Wiring a framework by hand means binding a dozen services in the right
//! order before anything works. This builder does the parts every application
//! wants the same way — environment, config, events, views, logging, the
//! middleware registry, the facades — and leaves the parts that differ (the
//! database, the queue driver, the routes) to explicit calls.

use std::path::PathBuf;
use std::sync::Arc;

use rainier_cache::CacheManager;
use rainier_cache::{
    CacheDriver, CacheResources, DynamoDbStore, MemcachedStore, RedisClusterStore, RedisStore,
    StoreConfig, Stores as CacheStores,
};
use rainier_config::{Config, Env};
use rainier_container::{Application, ServiceProvider};
use rainier_crypt::{Encryption, Key, KeyRing};
use rainier_database::{Database, DatabaseManager, Databases};
use rainier_events::report::ConfigurationFailed;
use rainier_events::{Dispatcher, Exception, Reporter};
use rainier_filesystem::Storage;
use rainier_mail::Mailer;
use rainier_middleware::MiddlewareRegistry;
use rainier_queue::{
    ConnectionConfig, Connections as QueueConnections, JobRegistry, KafkaConnection, QueueDriver,
    QueueManager, QueueResources, RedisConnection, SqsConnection,
};
use rainier_routing::{Router, UrlGenerator};
use rainier_server::Kernel;
use rainier_session::{MemorySessionStore, SessionManager};
use rainier_support::{Error, ErrorKind, Result};
use rainier_view::{TemplateEngine, ViewEngine};

use crate::facades::Views;
use crate::keys;

/// Assembles an [`Application`].
///
/// ```no_run
/// use rainier_framework::Rainier;
///
/// # #[tokio::main] async fn main() -> rainier_support::Result<()> {
/// let app = Rainier::new(".")
///     .with_routes(|router| {
///         router.get("/", || async { "Hello from Rainier" });
///     })
///     .boot()
///     .await?;
/// # let _ = app;
/// # Ok(()) }
/// ```
pub struct Rainier {
    base_path: PathBuf,
    env: Env,
    config: Config,
    /// A configuration error from [`Rainier::new`], surfaced by
    /// [`boot`](Rainier::boot).
    ///
    /// `new` cannot return a `Result` without putting a `?` in the middle of
    /// every builder chain, and an unreadable `CACHE_DRIVER` must not be
    /// swallowed. So it waits here.
    deferred: Option<Error>,
    events: Dispatcher,
    /// Adjustments to the application's [`Reporter`], applied in order at
    /// boot — the reporter needs the dispatcher the container hands out, which
    /// does not exist until then.
    #[allow(clippy::type_complexity, reason = "one boxed closure per adjustment")]
    reporting: Vec<Box<dyn FnOnce(Reporter) -> Reporter>>,
    middleware: MiddlewareRegistry,
    router: Router,
    views: Option<Arc<dyn ViewEngine>>,
    database: Option<Database>,
    queue: Option<QueueManager>,
    jobs: Option<Arc<JobRegistry>>,
    mailer: Option<Mailer>,
    sessions: Option<SessionManager>,
    crypt: Option<Encryption>,
    cache: Option<CacheManager>,
    notifier: Option<rainier_notify::Notifier>,
    broadcasting: Option<rainier_broadcast::Broadcasting>,
    websockets: Option<rainier_websocket::WebSocketRoutes>,
    /// Values bound as-is, in declaration order.
    #[allow(clippy::type_complexity, reason = "one boxed closure per bound value")]
    instances: Vec<Box<dyn Fn(&Application)>>,
    schedule: Option<rainier_scheduler::Schedule>,
    storage: Option<Storage>,
    /// Overrides both the default renderer and the debug page.
    exception_renderer: Option<Arc<dyn rainier_server::ExceptionRenderer>>,
    providers: Vec<Arc<dyn ServiceProvider>>,
    install_facades: bool,
    install_tracing: bool,
    /// Adjustments to Lookout's configuration, applied over the environment
    /// at boot.
    #[cfg(feature = "lookout")]
    lookout: Vec<crate::lookout::Adjustment>,
    /// Who may see Lookout's dashboard — `None` until the application names
    /// its user type.
    #[cfg(feature = "lookout")]
    lookout_viewers: Option<crate::lookout::Viewers>,
    /// Which other services may read Lookout's health API — `None`, nobody,
    /// until the application says.
    #[cfg(feature = "lookout")]
    lookout_readers: Option<crate::lookout::http::AccessCheck>,
    /// Additions to the MCP server, applied in order at boot.
    #[cfg(feature = "mcp")]
    mcp: Vec<crate::mcp::Adjustment>,
    /// The application's own say on who may use the MCP server.
    #[cfg(feature = "mcp")]
    mcp_access: Option<crate::mcp::AccessCheck>,
    /// Adjustments to the `MCP_*` settings, applied over the environment.
    #[cfg(feature = "mcp")]
    mcp_settings: Vec<Box<dyn FnOnce(crate::mcp::McpSettings) -> crate::mcp::McpSettings>>,
}

impl Rainier {
    /// Start from `base_path`, reading `.env` from it if there is one.
    ///
    /// Infallible so the builder chain reads as one expression. A driver name
    /// the environment got wrong is held in `deferred` and returned from
    /// [`boot`](Self::boot) — the error still stops the application, it just
    /// does not force a `?` into the middle of the chain.
    pub fn new(base_path: impl Into<PathBuf>) -> Self {
        let base_path = base_path.into();
        let env = Env::load_or_default(base_path.join(".env"));
        let (config, deferred) = match default_config(&env, &base_path) {
            Ok(config) => (config, None),
            // Carry on with an empty tree so `with_*` calls still apply; `boot`
            // returns the error before any of it is used.
            Err(e) => (Config::new(), Some(e)),
        };

        Self {
            base_path,
            env,
            config,
            deferred,
            events: Dispatcher::new(),
            reporting: Vec::new(),
            middleware: default_middleware(),
            router: Router::new(),
            views: None,
            database: None,
            queue: None,
            jobs: None,
            mailer: None,
            sessions: None,
            crypt: None,
            cache: None,
            notifier: None,
            broadcasting: None,
            websockets: None,
            instances: Vec::new(),
            schedule: None,
            storage: None,
            exception_renderer: None,
            providers: Vec::new(),
            install_facades: true,
            install_tracing: true,
            #[cfg(feature = "lookout")]
            lookout: Vec::new(),
            #[cfg(feature = "lookout")]
            lookout_viewers: None,
            #[cfg(feature = "lookout")]
            lookout_readers: None,
            #[cfg(feature = "mcp")]
            mcp: Vec::new(),
            #[cfg(feature = "mcp")]
            mcp_access: None,
            #[cfg(feature = "mcp")]
            mcp_settings: Vec::new(),
        }
    }

    /// The environment, for reading deployment values while building.
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// The configuration, for adding to it while building.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Adjust the configuration.
    #[must_use]
    pub fn configure(self, adjust: impl FnOnce(&Config)) -> Self {
        adjust(&self.config);
        self
    }

    /// Render exceptions with `renderer` instead of the built-in ones.
    ///
    /// The application never holds the [`Kernel`] — this builder constructs it
    /// — so this is how an application reaches the renderer at all.
    ///
    /// Setting it **replaces** the debug error page as well as the default
    /// one. Left unset, the builder installs `rainier-debug`'s page when
    /// `APP_DEBUG` is true (unless the `debug-page` feature is off), and the
    /// plain renderer otherwise.
    ///
    /// ```no_run
    /// # use std::sync::Arc;
    /// # use rainier_framework::Rainier;
    /// # use rainier_debug::DebugExceptionRenderer;
    /// # fn wire(app: Rainier) -> Rainier {
    /// // A page of your own, or the debug one configured differently:
    /// app.with_exception_renderer(Arc::new(
    ///     DebugExceptionRenderer::new().with_editor("vscode://file/{file}:{line}"),
    /// ))
    /// # }
    /// ```
    #[must_use]
    pub fn with_exception_renderer(
        mut self,
        renderer: Arc<dyn rainier_server::ExceptionRenderer>,
    ) -> Self {
        self.exception_renderer = Some(renderer);
        self
    }

    /// Register event listeners.
    #[must_use]
    pub fn with_events(self, register: impl FnOnce(&Dispatcher)) -> Self {
        register(&self.events);
        self
    }

    /// Adjust how failures are reported.
    ///
    /// Every booted application has one [`Reporter`], bound in the container
    /// and handed to the HTTP kernel, the queue worker, the console and the
    /// scheduler. It publishes **every** failure the framework would otherwise
    /// swallow on the application's own dispatcher — as its typed event
    /// ([`HttpRequestFailed`](rainier_events::report::HttpRequestFailed),
    /// [`JobAttemptFailed`](rainier_events::report::JobAttemptFailed), …) and
    /// as the catch-all [`ExceptionReported`](rainier_events::ExceptionReported)
    /// — so acting on failures is a listener registered with
    /// [`with_events`](Self::with_events). This is where the failures an
    /// application never wants on the bus at all are filtered out, and where
    /// context is added to every report:
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// # use rainier_framework::FailureKind;
    /// # use rainier_support::ErrorKind;
    /// # fn wire(app: Rainier) -> Rainier {
    /// app.with_reporting(|reporter| {
    ///     reporter
    ///         .dont_report(ErrorKind::NotFound)
    ///         .ignore(FailureKind::Cache)
    ///         .with_context(|_kind, meta| {
    ///             meta.extra.insert("release".into(), env!("CARGO_PKG_VERSION").into());
    ///         })
    /// })
    /// # }
    /// ```
    ///
    /// Called more than once, the adjustments apply in order. Every report
    /// already carries `app` (`APP_NAME`) and `environment` (`APP_ENV`) in
    /// [`ReportMeta::extra`](rainier_events::ReportMeta::extra); a provider
    /// added here runs after those and may overwrite them.
    ///
    /// Unless the application was built
    /// [`without_facades`](Self::without_facades), boot also installs this
    /// reporter as the process-wide one, for the components that have no
    /// handle to the application — see [`crate::reporting`].
    #[must_use]
    pub fn with_reporting(
        mut self,
        configure: impl FnOnce(Reporter) -> Reporter + 'static,
    ) -> Self {
        self.reporting.push(Box::new(configure));
        self
    }

    /// Register middleware aliases and groups.
    #[must_use]
    pub fn with_middleware(self, register: impl FnOnce(&MiddlewareRegistry)) -> Self {
        register(&self.middleware);
        self
    }

    /// Declare routes.
    #[must_use]
    pub fn with_routes(mut self, declare: impl FnOnce(&mut Router)) -> Self {
        declare(&mut self.router);
        self
    }

    /// Use a specific view engine. Defaults to a [`TemplateEngine`] over
    /// `<base>/resources/views`.
    #[must_use]
    pub fn with_views(mut self, engine: Arc<dyn ViewEngine>) -> Self {
        self.views = Some(engine);
        self
    }

    /// Use this database.
    ///
    /// Takes a built [`Database`], so it is the escape hatch — a test's fake
    /// connection, or a backend no configuration file can describe, such as a
    /// D1 or libSQL executor over a caller-supplied transport. Declaring
    /// connections is [`with_databases`](Self::with_databases) or `DATABASE_URL`,
    /// both of which open each connection from its own settings.
    ///
    /// It wins over both, exactly as [`with_storage`](Self::with_storage) wins
    /// over the declared disks: it is in the builder chain a reviewer is already
    /// reading, next to whatever it overrides, rather than in an environment a
    /// platform injected.
    #[must_use]
    pub fn with_database(mut self, database: Database) -> Self {
        self.database = Some(database);
        self
    }

    /// Declare the database connections, and let the framework open them.
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// use rainier_framework::database::{Databases, ServerDatabase, SqliteDatabase};
    ///
    /// # #[tokio::main] async fn main() -> rainier_support::Result<()> {
    /// let app = Rainier::new(".")
    ///     .with_databases(
    ///         Databases::new("primary")
    ///             .with("primary", ServerDatabase::mysql("app").host("db.internal"))
    ///             .with("reporting", SqliteDatabase::new("storage/reporting.sqlite")),
    ///     )
    ///     .boot()
    ///     .await?;
    /// # let _ = app; Ok(()) }
    /// ```
    ///
    /// Written into the configuration tree rather than held aside, so
    /// `config.get(keys::DATABASES)` answers with what the application actually
    /// declared and a later [`configure`](Self::configure) can still add to it.
    ///
    /// Every declared connection is opened at [`boot`](Self::boot), which is why
    /// a replica that is down stops the process starting: a handle that has not
    /// connected is a handle that might not be a database, and the alternative
    /// moves every DSN mistake from a boot failure a deploy can catch to a
    /// runtime failure at whatever hour the query first runs.
    ///
    /// Declaring this **and** setting `DATABASE_URL` fails the boot — see
    /// [`keys::DATABASES`].
    #[must_use]
    pub fn with_databases(mut self, databases: Databases) -> Self {
        if let Err(e) = self.config.set(keys::DATABASES, databases) {
            self.deferred = self.deferred.or(Some(e));
        }
        self
    }

    /// Use this queue.
    ///
    /// Takes a built [`QueueManager`], so it is the escape hatch — a
    /// [`fake`](QueueManager::fake) for a test, or a backend built in code.
    /// Declaring connections is [`with_queues`](Self::with_queues) or
    /// `QUEUE_DRIVER`, and it wins over both for the reason
    /// [`with_database`](Self::with_database) does.
    #[must_use]
    pub fn with_queue(mut self, queue: QueueManager) -> Self {
        self.queue = Some(queue);
        self
    }

    /// Declare the queue connections, and let the framework build them.
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// use rainier_framework::queue::{ConnectionConfig, Connections, SqsConnection};
    ///
    /// # #[tokio::main] async fn main() -> rainier_support::Result<()> {
    /// let app = Rainier::new(".")
    ///     .with_queues(
    ///         Connections::new("primary")
    ///             .with("primary", ConnectionConfig::database())
    ///             .with("bulk", SqsConnection::new("https://sqs.example.com/0/bulk")),
    ///     )
    ///     .boot()
    ///     .await?;
    /// # let _ = app; Ok(()) }
    /// ```
    ///
    /// Written into the configuration tree, like
    /// [`with_databases`](Self::with_databases). The three things a connection
    /// needs that a file cannot hold arrive from the booting application: the
    /// job registry [`with_jobs`](Self::with_jobs) declares, the container a
    /// `sync` job resolves its dependencies from, and the database a `database`
    /// connection stores its jobs in — so the database is opened first, and a
    /// `database` connection declared without one fails naming what is missing.
    ///
    /// Declaring this **and** setting `QUEUE_DRIVER` fails the boot — see
    /// [`keys::QUEUES`].
    #[must_use]
    pub fn with_queues(mut self, queues: QueueConnections) -> Self {
        if let Err(e) = self.config.set(keys::QUEUES, queues) {
            self.deferred = self.deferred.or(Some(e));
        }
        self
    }

    /// Declare the jobs a worker can turn back into code.
    ///
    /// A job travels as a name and a payload, so something has to map the name
    /// back to a type before it can be run. That is this — and it is needed
    /// wherever the *framework* builds the queue, because a
    /// [`QueueManager`] cannot be constructed without a registry and an empty
    /// one runs nothing.
    ///
    /// ```no_run
    /// # use rainier_framework::{queue::{Job, JobContext, JobRegistry}, Rainier};
    /// # use serde::{Deserialize, Serialize};
    /// # #[derive(Serialize, Deserialize)] struct SendInvoice;
    /// # #[rainier_framework::queue::async_trait]
    /// # impl Job for SendInvoice {
    /// #     const NAME: &'static str = "billing.send-invoice";
    /// #     async fn handle(&self, _: &JobContext) -> rainier_support::Result<()> { Ok(()) }
    /// # }
    /// Rainier::new(".").with_jobs(JobRegistry::new().with::<SendInvoice>())
    /// # ;
    /// ```
    ///
    /// An application that hands over its own [`with_queue`](Self::with_queue)
    /// already gave that manager a registry and does not need this. Registering
    /// jobs in a provider does not reach the framework's own queue either: a
    /// provider runs *after* the queue is built, because a provider may
    /// legitimately resolve one.
    #[must_use]
    pub fn with_jobs(mut self, jobs: JobRegistry) -> Self {
        self.jobs = Some(Arc::new(jobs));
        self
    }

    /// Use this mailer.
    #[must_use]
    pub fn with_mailer(mut self, mailer: Mailer) -> Self {
        self.mailer = Some(mailer);
        self
    }

    /// Use this session store, and register the `session` middleware alias.
    ///
    /// Without this, sessions default to an in-process store — right for
    /// development and wrong the moment there are two instances. See
    /// [`SessionManager`].
    #[must_use]
    pub fn with_sessions(mut self, sessions: SessionManager) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// Use this cache.
    ///
    /// Defaults to an in-process one, which is right for development and wrong
    /// the moment a second instance exists — see [`CacheManager`].
    ///
    /// # It takes the conflict check with it
    ///
    /// This wins over both `CACHE_DRIVER` and a `cache.stores` section, which
    /// is the point — it is the escape hatch for a store no configuration can
    /// describe, like a `kv` binding. What is easy to miss is that nothing else
    /// is consulted **at all**: the check that refuses `CACHE_DRIVER` beside a
    /// declared section lives in the branch this one replaces, so an
    /// application calling this never sees it.
    ///
    /// That is a real trap and it has caught a real application. `CACHE_DRIVER`
    /// is then read by nothing, so setting it to `redis` boots cleanly on
    /// whatever store was handed over here — the unshared-cache failure the
    /// refusal exists to prevent, arriving through the wiring that suppressed
    /// the refusal.
    ///
    /// An application that hands a store over and *also* reads `CACHE_DRIVER`
    /// for its own purposes should restate the refusal in its own `configure`.
    /// The same applies to [`with_queue`](Self::with_queue),
    /// [`with_database`](Self::with_database) and
    /// [`with_storage`](Self::with_storage), each of which replaces its own
    /// section's branch and its own checks.
    #[must_use]
    pub fn with_cache(mut self, cache: CacheManager) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Use these notification channels.
    ///
    /// Without it, notifications go to the log — which delivers nothing, and is
    /// the right thing to have by accident: a misconfigured deployment logs
    /// them rather than emailing real people from a copy of production data.
    ///
    /// ```ignore
    /// Rainier::new(".").with_notifier(
    ///     Notifier::new()
    ///         .with(MailChannel::new(mailer))
    ///         .with(DatabaseChannel::new(database)),
    /// )
    /// ```
    #[must_use]
    pub fn with_notifier(mut self, notifier: rainier_notify::Notifier) -> Self {
        self.notifier = Some(notifier);
        self
    }

    /// Use this broadcast driver.
    ///
    /// Without it, broadcasts go to the log — they reach no browser, which is
    /// the right accident to have: an application that has not configured a
    /// relay logs what it would have published instead of failing requests.
    ///
    /// The **channel table** is not set here, because it is generic over your
    /// user model. Bind a `ChannelRegistry<User>` in a provider; until you do,
    /// every private channel is denied.
    ///
    /// ```ignore
    /// Rainier::new(".").with_broadcasting(Broadcasting::new(Arc::new(
    ///     RedisBroadcaster::connect(&connector).await?.with_pusher_auth(auth),
    /// )))
    /// ```
    #[must_use]
    pub fn with_broadcasting(mut self, broadcasting: rainier_broadcast::Broadcasting) -> Self {
        self.broadcasting = Some(broadcasting);
        self
    }

    /// Declare the broadcaster, and let the framework build it.
    ///
    /// The declarative sibling of [`with_broadcasting`](Self::with_broadcasting),
    /// and the same relationship [`with_queues`](Self::with_queues) has to
    /// [`with_queue`](Self::with_queue). Opening the connector, applying the
    /// prefix, attaching the Pusher signature and feature-gating the driver are
    /// the framework's questions, and every application that broadcasts was
    /// answering them again by hand.
    ///
    /// ```no_run
    /// # use rainier_framework::broadcast::{BroadcasterConfig, RedisBroadcast};
    /// # use rainier_framework::Rainier;
    /// Rainier::new(".").with_broadcaster(BroadcasterConfig::Redis(RedisBroadcast {
    ///     url: "redis://cache:6379".into(),
    ///     key: Some("app-key".into()),
    ///     secret: Some("app-secret".into()),
    ///     ..Default::default()
    /// }))
    /// # ;
    /// ```
    ///
    /// A declaration the framework cannot build fails the boot — see
    /// [`keys::BROADCASTING`] for why, and for the way to ask for the
    /// degrading behaviour on purpose.
    #[must_use]
    pub fn with_broadcaster(mut self, broadcaster: rainier_broadcast::BroadcasterConfig) -> Self {
        if let Err(e) = self.config.set(keys::BROADCASTING, broadcaster) {
            self.deferred = self.deferred.or(Some(e));
        }
        self
    }

    /// Serve these WebSocket routes.
    ///
    /// On the **same port** as HTTP: a socket connection begins as a `GET`
    /// asking to upgrade, so there is no second listener to start and nothing
    /// to run alongside anything.
    ///
    /// ```ignore
    /// Rainier::new(".").with_websockets(
    ///     WebSocketRoutes::new().add("/ws/rooms/{room}", Chat::new(rooms)),
    /// )
    /// ```
    #[must_use]
    pub fn with_websockets(mut self, routes: rainier_websocket::WebSocketRoutes) -> Self {
        self.websockets = Some(routes);
        self
    }

    /// Bind a value you already have.
    ///
    /// The gap the typed `with_*` methods leave: an application often holds
    /// something the framework has never heard of — a
    /// [`Rooms`](rainier_websocket::Rooms) registry, a feature-flag client, an
    /// HTTP client with a pool — and it needs to be resolvable without a
    /// provider whose whole body is one `instance` call.
    ///
    /// A provider is still the right answer when the value has to be *built*
    /// from other bound services; this is for one that already exists.
    #[must_use]
    pub fn with_instance<T: Send + Sync + 'static>(mut self, value: T) -> Self {
        let value = Arc::new(value);
        self.instances.push(Box::new(move |app| app.instance_arc(Arc::clone(&value))));
        self
    }

    /// Bind something already shared, keeping your handle to it.
    #[must_use]
    pub fn with_instance_arc<T: Send + Sync + 'static>(mut self, value: Arc<T>) -> Self {
        self.instances.push(Box::new(move |app| app.instance_arc(Arc::clone(&value))));
        self
    }

    /// Declare the scheduled tasks.
    ///
    /// ```ignore
    /// Rainier::new(".").with_schedule(routes::console::schedule)
    /// ```
    ///
    /// Bound in the container, so `schedule:run` and `schedule:list` find it.
    #[must_use]
    pub fn with_schedule(mut self, declare: impl FnOnce(&mut rainier_scheduler::Schedule)) -> Self {
        let mut schedule = self.schedule.take().unwrap_or_default();
        declare(&mut schedule);
        self.schedule = Some(schedule);
        self
    }

    /// Use this file storage.
    ///
    /// Defaults to `<base>/storage/app`, so `Storage::instance()` works on a
    /// fresh clone without configuration.
    ///
    /// Takes a built [`Storage`], so it is the escape hatch — a test's memory
    /// disk, or a disk on a driver the framework does not ship. Declaring disks
    /// is [`with_disks`](Self::with_disks) or the `filesystems` section, both of
    /// which build each disk from its own settings.
    #[must_use]
    pub fn with_storage(mut self, storage: Storage) -> Self {
        self.storage = Some(storage);
        self
    }

    /// Declare the disks, and let the framework build them.
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// use rainier_framework::filesystem::{DiskConfig, Disks, S3Disk};
    ///
    /// # #[tokio::main] async fn main() -> rainier_support::Result<()> {
    /// let app = Rainier::new(".")
    ///     .with_disks(
    ///         Disks::new("uploads")
    ///             .with("uploads", DiskConfig::local("storage/app"))
    ///             .with("archive", S3Disk::new("archive-bucket").region("us-east-1")),
    ///     )
    ///     .boot()
    ///     .await?;
    /// # let _ = app; Ok(()) }
    /// ```
    ///
    /// Written into the configuration tree rather than held aside, so
    /// `config.get(keys::FILESYSTEMS)` answers with what the application
    /// actually declared and a later
    /// [`configure`](Self::configure) can still add to it. A declaration that
    /// cannot be built — a default naming a disk nobody declared, half a key
    /// pair — fails at [`boot`](Self::boot).
    #[must_use]
    pub fn with_disks(mut self, disks: rainier_filesystem::Disks) -> Self {
        if let Err(e) = self.config.set(keys::FILESYSTEMS, disks) {
            self.deferred = self.deferred.or(Some(e));
        }
        self
    }

    /// Use these keys for encryption and signing.
    ///
    /// Defaults to `APP_KEY` from the environment. With neither, a random key
    /// is generated per boot — which works, and silently invalidates every
    /// encrypted value the last boot produced, so it warns.
    #[must_use]
    pub fn with_encryption(mut self, crypt: Encryption) -> Self {
        self.crypt = Some(crypt);
        self
    }

    /// Register a service provider.
    #[must_use]
    pub fn with_provider(mut self, provider: impl ServiceProvider) -> Self {
        self.providers.push(Arc::new(provider));
        self
    }

    /// Do not install the facades' global application.
    ///
    /// Two applications in one process would otherwise fight over it — which
    /// is exactly what a test suite building an app per test does.
    #[must_use]
    pub fn without_facades(mut self) -> Self {
        self.install_facades = false;
        self
    }

    /// Do not install a tracing subscriber.
    #[must_use]
    pub fn without_tracing(mut self) -> Self {
        self.install_tracing = false;
        self
    }

    /// Adjust Lookout's configuration.
    ///
    /// Boot starts from [`LookoutConfig::from_env`](crate::lookout::LookoutConfig::from_env)
    /// — `LOOKOUT_ENABLED`, `LOOKOUT_STORE` and the rest, read through the
    /// application's environment — and applies each adjustment in order. The
    /// environment sets the scalars; scope, per-watcher rules and the keep
    /// rule are about the application's own routes and belong here:
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// use rainier_framework::lookout::config::{Patterns, Scope};
    /// # fn wire(app: Rainier) -> Rainier {
    /// app.with_lookout(|lookout| {
    ///     lookout.scope(Scope {
    ///         routes: Patterns { include: vec![], exclude: vec!["health".into()] },
    ///         jobs: true,
    ///         commands: true,
    ///         scheduled_tasks: true,
    ///         ..Scope::default()
    ///     })
    /// })
    /// # }
    /// ```
    ///
    /// Calling this does not turn Lookout on; `LOOKOUT_ENABLED` does, or
    /// `.enabled(true)` in the closure. See `docs/lookout.md`.
    #[cfg(feature = "lookout")]
    #[must_use]
    pub fn with_lookout(
        mut self,
        configure: impl FnOnce(crate::lookout::LookoutConfig) -> crate::lookout::LookoutConfig + 'static,
    ) -> Self {
        self.lookout.push(Box::new(configure));
        self
    }

    /// Let users of type `U` see Lookout's dashboard when they may.
    ///
    /// Outside the local environment a viewer is authenticated with the
    /// dashboard's guard through the bound `AuthManager<U>`, and must pass the
    /// dashboard's ability (`viewLookout` by default) on the bound `Gate<U>`.
    /// Without this call nobody may — the dashboard answers 404 — and the same
    /// holds when either is not bound, or the ability is not defined.
    #[cfg(feature = "lookout")]
    #[must_use]
    pub fn with_lookout_viewers<U: rainier_auth::Authenticatable>(mut self) -> Self {
        self.lookout_viewers = Some(crate::lookout::viewers::<U>(None));
        self
    }

    /// Let users of type `U` see Lookout's dashboard when `allow` says so.
    ///
    /// Like [`with_lookout_viewers`](Self::with_lookout_viewers), the viewer
    /// is first authenticated with the dashboard's guard through the bound
    /// `AuthManager<U>`; nobody unauthenticated gets in. Then, instead of the
    /// `Gate<U>`'s ability, `allow` decides — given the user and the request,
    /// with the session loaded read-only. For an application whose roles are
    /// carried on the request (claims in the session, a header from a proxy)
    /// rather than on the user value.
    ///
    /// The dashboard's [`ability`](crate::lookout::config::Dashboard::ability)
    /// is not consulted. A later call to either method replaces this one.
    #[cfg(feature = "lookout")]
    #[must_use]
    pub fn with_lookout_viewers_where<U: rainier_auth::Authenticatable>(
        self,
        allow: impl Fn(&U, &rainier_http::Request) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.with_lookout_viewers_where_async(move |user: &U, request: &rainier_http::Request| {
            let allowed = allow(user, request);
            Box::pin(async move { allowed })
        })
    }

    /// Like [`with_lookout_viewers_where`](Self::with_lookout_viewers_where),
    /// for a decision that needs to await something — a query for the user's
    /// groups, say.
    ///
    /// `allow` is handed the user and the request and returns a `'static`
    /// future: copy what it needs (an id) out of them before the `async`
    /// block. Answer `false` when the check fails; the dashboard is refused,
    /// never opened, when the answer cannot be had.
    #[cfg(feature = "lookout")]
    #[must_use]
    pub fn with_lookout_viewers_where_async<U: rainier_auth::Authenticatable>(
        mut self,
        allow: impl Fn(&U, &rainier_http::Request) -> rainier_support::BoxFuture<'static, bool>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.lookout_viewers = Some(crate::lookout::viewers::<U>(Some(Arc::new(allow))));
        self
    }

    /// Let another service read Lookout's health API when `allow` says so —
    /// a check over the request alone, with no user and no guard: a bearer
    /// service token, say.
    ///
    /// A reader may call `GET` on the read-only routes another service
    /// needs — `{path}/api/health`, `/api/requests`, `/api/rum/vitals`,
    /// `/api/rum/errors`, `/api/aggregates/{type}`, `/api/series/{type}`,
    /// `/api/cases` and `/api/status`
    /// ([`READER_ROUTES`](crate::lookout::http::READER_ROUTES)) — and
    /// nothing else: never the dashboard, a batch with its bodies, a case's
    /// actions or a `DELETE`. A request `allow` refuses still has the
    /// viewers' check to pass; one refused by both gets the same 404 as any
    /// refused request. Off unless called; a later call replaces this one.
    ///
    /// `allow` returns a `'static` future: copy what it needs (the header)
    /// out of the request before the `async` block, and answer `false` when
    /// the check cannot be made.
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// # fn wire(app: Rainier) -> Rainier {
    /// app.with_lookout_readers_where_async(|request: &rainier_http::Request| {
    ///     let token = request.header("authorization").map(str::to_string);
    ///     Box::pin(async move { token.as_deref() == Some("Bearer service-token") })
    /// })
    /// # }
    /// ```
    #[cfg(feature = "lookout")]
    #[must_use]
    pub fn with_lookout_readers_where_async(
        mut self,
        allow: impl Fn(&rainier_http::Request) -> rainier_support::BoxFuture<'static, bool>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.lookout_readers = Some(Arc::new(allow));
        self
    }

    /// Add to the MCP server: tools, resources, prompts, instructions.
    ///
    /// Each closure is handed the server and returns it, in order. Nothing
    /// is served unless `MCP_ENABLED` is true; see `docs/mcp.md`.
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// use rainier_framework::mcp::{Tool, ToolResult};
    /// # fn wire(app: Rainier) -> Rainier {
    /// app.with_mcp(|server| {
    ///     server.tool(
    ///         Tool::new("ping", "Answer pong.", |_| async { Ok(ToolResult::text("pong")) })
    ///             .read_only(),
    ///     )
    /// })
    /// # }
    /// ```
    #[cfg(feature = "mcp")]
    #[must_use]
    pub fn with_mcp(
        mut self,
        configure: impl FnOnce(crate::mcp::McpServer) -> crate::mcp::McpServer + 'static,
    ) -> Self {
        self.mcp.push(Box::new(configure));
        self
    }

    /// Adjust the MCP server's settings over what `MCP_*` says — to turn it
    /// on in code, or move it.
    ///
    /// ```no_run
    /// # use rainier_framework::Rainier;
    /// # fn wire(app: Rainier) -> Rainier {
    /// app.with_mcp_settings(|settings| rainier_framework::mcp::McpSettings {
    ///     enabled: true,
    ///     ..settings
    /// })
    /// # }
    /// ```
    #[cfg(feature = "mcp")]
    #[must_use]
    pub fn with_mcp_settings(
        mut self,
        adjust: impl FnOnce(crate::mcp::McpSettings) -> crate::mcp::McpSettings + 'static,
    ) -> Self {
        self.mcp_settings.push(Box::new(adjust));
        self
    }

    /// Who else may use the MCP server, besides the local environment and a
    /// request bearing one of `MCP_TOKENS`: whoever `allow` says yes to.
    ///
    /// The future is `'static`; take what it needs from the request first.
    #[cfg(feature = "mcp")]
    #[must_use]
    pub fn with_mcp_access(
        mut self,
        allow: impl Fn(&rainier_http::Request) -> rainier_support::BoxFuture<'static, bool>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.mcp_access = Some(Arc::new(allow));
        self
    }

    /// Build and boot the application.
    ///
    /// Compiling the router here is what makes an unknown middleware alias or
    /// a duplicate route name a **boot** failure rather than a surprise on the
    /// first request that hits it.
    pub async fn boot(mut self) -> Result<Arc<Application>> {
        // Before anything is installed, and before tracing: a `.env` the
        // process cannot read is not a state to start serving in.
        if let Some(error) = self.deferred {
            return Err(error);
        }

        // The MCP server's settings and identity, read while the environment
        // and configuration are still in hand. A bad `MCP_*` fails the boot.
        #[cfg(feature = "mcp")]
        let mcp_settings = {
            let mut settings = crate::mcp::McpSettings::from_env(&self.env)?;
            for adjust in std::mem::take(&mut self.mcp_settings) {
                settings = adjust(settings);
            }
            let name = self.config.get(keys::APP_NAME).unwrap_or_else(|| "Rainier".into());
            let version = self
                .env
                .get("APP_VERSION")
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
            (settings, name, version)
        };

        // Lookout is built before the subscriber, which carries its log
        // lines. Its store needs databases and caches that do not exist yet,
        // so it starts on a deferred one that is filled in below.
        #[cfg(feature = "lookout")]
        let lookout = {
            #[allow(unused_mut, reason = "only the `mcp` feature changes it")]
            let mut config = crate::lookout::configure(
                &self.env,
                &self.config,
                std::mem::take(&mut self.lookout),
            )?;
            // An assistant reading Lookout over MCP is not the application's
            // work, any more than browsing the dashboard is: its calls are
            // not recorded. Failures in them still are.
            #[cfg(feature = "mcp")]
            if mcp_settings.0.enabled && mcp_settings.0.lookout {
                config.scope.routes.exclude.push("mcp".to_string());
            }
            config.enabled.then(|| {
                let deferred = Arc::new(crate::lookout::DeferredStore::default());
                let store: Arc<dyn crate::lookout::Store> = deferred.clone();
                (crate::lookout::Lookout::new(config, store), deferred)
            })
        };
        #[allow(unused_mut, reason = "only the `lookout` feature adds a layer")]
        let mut layers: Vec<crate::observability::SubscriberLayer> = Vec::new();
        // Log lines on the bus, at the level Lookout asks for when it
        // subscribes. Only events reach the layer, and the spans that mark
        // Lookout's own work: every other span stays as `RUST_LOG` has it.
        #[cfg(feature = "lookout")]
        if lookout.is_some() {
            layers.push(crate::lookout::log_layer());
        }
        let has_layers = !layers.is_empty();

        let installed = self.install_tracing && install_tracing(&self.env, &self.config, layers);
        if has_layers && !installed {
            tracing::warn!(
                "lookout: the log layer is not in the tracing subscriber — one was already \
                 installed, or the application boots without tracing — so Lookout records no \
                 log lines until the application adds `rainier_events::log_layer::LogLayer` \
                 to its own (see docs/lookout.md)"
            );
        }

        let environment = self.config.get(keys::APP_ENV).unwrap_or_default().to_string();
        let app = Arc::new(Application::new(self.base_path.clone()).with_environment(&environment));

        // Installed *before* anything else runs, not at the end. A service
        // provider's `boot`, and a middleware alias factory resolved while the
        // router compiles, both legitimately reach for a facade — and both
        // happen during this call. Installing last would make them panic.
        if self.install_facades {
            rainier_container::set_facade_application(Arc::clone(&app));
        }

        let views = self.views.unwrap_or_else(|| {
            // The `@vite` resolver comes attached over `<base>/public` — the
            // PHP-framework convention (`hot` from the dev server,
            // `build/manifest.json` from a build). Costs nothing until a
            // template actually says `@vite`, which is the opt-in.
            Arc::new(
                TemplateEngine::new(self.base_path.join("resources").join("views"))
                    .with_vite(rainier_view::Vite::new(self.base_path.join("public"))),
            )
        });

        // Failures boot works around before the reporter exists, reported
        // once it does.
        let mut boot_failures: Vec<ConfigurationFailed> = Vec::new();

        let crypt = self.crypt.unwrap_or_else(|| {
            let keys = app_keys(&self.env, &mut boot_failures);

            match self.config.setting(keys::APP_CIPHER).unwrap_or_default() {
                rainier_crypt::CryptScheme::Native => Encryption::from_keys(keys),
                // A database PHP already filled. Reads and writes the PHP
                // envelope byte for byte; see `rainier_crypt::php` for why
                // this is a migration position rather than a destination.
                rainier_crypt::CryptScheme::Php => Encryption::new(
                    Arc::new(rainier_crypt::PhpEncrypter::new(keys.clone())),
                    Arc::new(rainier_crypt::HmacSigner::new(keys)),
                ),
            }
        });

        // Signed URLs, over the application's own ring where it has one. An
        // application that supplied a hand-built `Encryption` did not hand
        // over a ring, so this falls back to `APP_KEY` — the same ring in
        // every normal setup, and the honest answer when it is not.
        //
        // Bound **here** rather than beside the URL generator: a route can
        // carry `ValidateSignature`, and a route's middleware is built when
        // the router compiles, which is long before there are named routes to
        // generate links to.
        let url_signer = rainier_crypt::UrlSigner::new(
            crypt.keys().cloned().unwrap_or_else(|| app_keys(&self.env, &mut boot_failures)),
        );
        let sessions = self
            .sessions
            .unwrap_or_else(|| SessionManager::new(Arc::new(MemorySessionStore::default())));

        app.instance(self.config);
        app.instance(self.env);
        app.instance(self.events);

        // One reporter, over the same dispatcher the container hands out — so
        // a listener registered with `with_events`, by a provider, or on
        // `Event::instance()` sees every report, and a test that swaps in a
        // fake sees them too. Bound before the providers run so one of them
        // can resolve it; the kernel and the worker are handed the same one.
        let reporter = {
            let settings = app.resolve::<Config>()?;
            let name = settings.get_or(keys::APP_NAME, String::from("Rainier"));
            let environment = environment.clone();
            let mut reporter =
                Reporter::new(app.resolve::<Dispatcher>()?).with_context(move |_, meta| {
                    meta.extra.insert("app".into(), name.clone().into());
                    meta.extra.insert("environment".into(), environment.clone().into());
                });
            for configure in self.reporting {
                reporter = configure(reporter);
            }
            reporter
        };
        app.instance(reporter.clone());

        // And process-wide, for what has no handle to the application: a
        // queue driver, a cache, a failing event listener. The last
        // application booted wins, which is why an application that leaves
        // the facades alone — a test, one of several in a process — leaves
        // this alone too.
        if self.install_facades {
            rainier_events::report::install(reporter.clone());
        }

        // What boot carried on past before there was a reporter to tell.
        for failure in boot_failures.drain(..) {
            reporter.report(failure).await;
        }

        app.instance(Views::new(views));
        app.instance(crypt);
        app.instance(url_signer);
        app.instance(sessions);
        // Built from what the configuration declares, and falling back to the
        // in-process one only when it declares nothing. The version of this
        // that warned and used memory anyway *was* the failure it warned
        // about: `CACHE_DRIVER=redis` produced an unshared cache, so locks were
        // not locks and a rate limit counted to `N ×` its limit across `N`
        // replicas — with one line in a log nobody reads at boot.
        let cache = match self.cache {
            Some(cache) => cache,
            None => build_cache(
                app.resolve::<Env>()?.as_ref(),
                app.resolve::<Config>()?.as_ref(),
                &CacheResources::new(),
            )
            .await?
            .unwrap_or_else(CacheManager::memory),
        };
        // Whoever built it, so the setting means the same thing for a store
        // the application handed over as for one it declared.
        let config = app.resolve::<Config>()?;
        let cache = if config.has(keys::CACHE_FAILURE_MODE) {
            cache.on_failure(config.setting(keys::CACHE_FAILURE_MODE)?)
        } else {
            cache
        };

        // The locks behind `without_overlapping` and `on_one_server` — and
        // anything else that needs one. Bound from the same cache the
        // application uses, so "shared" means the same thing for both.
        app.instance(rainier_cache::LockManager::new(Arc::clone(cache.store())));

        // Rate-limit counters, in the same place as the locks and for the same
        // reason: a deployment decides where its shared state lives once.
        app.instance(crate::limits::RateLimits::over_cache(Arc::clone(cache.store())));

        // And the codes people type — a verification code, a second factor, an
        // email change. Cache-backed, so they expire on their own and there is
        // no purge job to write.
        app.instance(rainier_auth::Challenges::new(Arc::clone(cache.store())));
        app.instance(cache);

        // An empty schedule, so `schedule:list` and `schedule:run` work on a
        // fresh clone. An application replaces it in a provider.
        app.instance(self.schedule.unwrap_or_default());

        // Whatever the application handed over, before the providers run so
        // one of them can resolve it.
        for bind in self.instances {
            bind(&app);
        }

        // No socket routes unless the application declares some, and an
        // upgrade then falls through to the router like any other GET.
        app.instance(self.websockets.unwrap_or_default());

        // Broadcasts default to the log, for the same reason notifications do
        // — except the risk here is the reverse one: publishing a private
        // channel to a relay the application never meant to reach.
        //
        // An application that handed over a built `Broadcasting` keeps it: that
        // is the escape hatch for anything this cannot express, and for the
        // deployment that chose `build_or_log` over failing to start.
        let broadcasting = match self.broadcasting {
            Some(broadcasting) => broadcasting,
            None => match app.resolve::<Config>()?.get(keys::BROADCASTING) {
                // Declared and unbuildable is a boot failure, like a queue
                // connection or a disk. Publishing nowhere is not a lesser
                // failure than storing nowhere; it is a quieter one.
                Some(declared) => declared.build().await?,
                None => rainier_broadcast::Broadcasting::log(),
            },
        };
        app.instance(broadcasting);

        // Notifications default to the log channel. Not to mail: a default that
        // can reach a real person is a default that reaches one from staging.
        app.instance(
            self.notifier.unwrap_or_else(|| {
                rainier_notify::Notifier::new().with(rainier_notify::LogChannel)
            }),
        );
        // An explicit `with_storage` wins; otherwise the declared disks are
        // built, each from its own settings.
        let storage = match self.storage {
            Some(storage) => storage,
            None => build_storage(app.resolve::<Config>()?.as_ref(), &self.base_path).await?,
        };
        app.instance(storage);

        // An explicit `with_database` wins; otherwise the declared connections
        // are opened, each from its own settings. Both the manager and its
        // default connection are bound, because they answer different
        // questions: `Database` is "the application's database", which is all
        // most code ever needs, and `DatabaseManager` is "which of them", which
        // only a query that names one asks.
        let databases = match self.database {
            Some(database) => Some(DatabaseManager::from(database)),
            None => {
                build_databases(app.resolve::<Env>()?.as_ref(), app.resolve::<Config>()?.as_ref())
                    .await?
            }
        };
        if let Some(databases) = databases {
            // Every committed write, through whichever connection, on the
            // event bus as a `ModelChanged` — where an application, and
            // Lookout, listen for model changes. Built only when something
            // listens. Once per connection: the default is also declared by
            // name, and two subscriptions would announce each write twice.
            let events = app.resolve::<Dispatcher>()?;
            for database in databases.distinct_connections() {
                database.dispatch_changes_to(Arc::clone(&events));
            }
            app.instance(databases.default_connection().clone());
            app.instance(databases);
        }

        // Bound only when the application declared some, so nothing gains an
        // empty registry it did not ask for.
        if let Some(jobs) = &self.jobs {
            app.instance_arc(Arc::clone(jobs));
        }

        let queue = if let Some(queue) = self.queue {
            Some(queue)
        } else {
            let resources = queue_resources(&app, self.jobs.unwrap_or_default())?;
            build_queues(
                app.resolve::<Env>()?.as_ref(),
                app.resolve::<Config>()?.as_ref(),
                &resources,
            )
            .await?
        };
        if let Some(queue) = queue {
            // Given the same locks as everything else, so `unique_id` is
            // enforced against the cache the application actually shares.
            // Without this a job declaring one is dispatched anyway, with a
            // warning — degraded rather than silently broken.
            app.instance(queue.with_locks(rainier_cache::LockManager::new(Arc::clone(
                app.resolve::<CacheManager>()?.store(),
            ))));
        }
        if let Some(mailer) = self.mailer {
            app.instance(mailer);
        }

        // Lookout's real store, now that the databases and caches it may
        // live in are bound — and the recorder, bound before the providers
        // so one of them can resolve it.
        #[cfg(feature = "lookout")]
        if let Some((lookout, deferred)) = &lookout {
            let store = crate::lookout::build_store(&app, &lookout.config().store)?;
            deferred.set(Arc::clone(&store));
            lookout.identify_with(|response| {
                response
                    .extensions()
                    .get::<rainier_auth::Authenticated>()
                    .map(|who| (who.guard.clone(), Some(who.user_id.clone())))
            });
            lookout.subscribe(&app.resolve::<Dispatcher>()?);
            app.instance(store);
            app.instance(lookout.clone());
        }

        // Providers register before the router compiles, so a middleware that
        // resolves a service gets one a provider bound.
        for provider in self.providers {
            app.register_arc(provider)?;
        }

        // The application's dispatcher, now that the providers have
        // registered their listeners, as the process-wide bus: what a unit
        // of work opened without a dispatcher in hand — a job run by the
        // `sync` driver, a query outside every request — publishes on, and
        // what framework code with no handle to the application publishes
        // to. The kernel, the worker, the console and the scheduler open
        // their units on this same dispatcher directly. Like the reporter,
        // left alone by an application that leaves the facades alone.
        if self.install_facades {
            rainier_events::install(app.resolve::<Dispatcher>()?);
        }

        // The `public/` directory, if this application has one.
        //
        // Installed as the router's fallback, so a route always wins and a
        // file is only tried when nothing matched — see `crate::public` for
        // why that is the opposite of a `try_files` web server and why it does
        // not matter in practice.
        //
        // Only when the directory exists, and only when the application has
        // not set a fallback of its own: an application that declared one
        // meant it, and quietly replacing it would be the framework arguing.
        //
        // Not configurable by a path in `.env`, deliberately. A document root
        // that moves at run time is a document root somebody can be talked
        // into moving.
        let public = self.base_path.join("public");
        if !self.router.has_fallback() && public.is_dir() {
            let files = crate::public::PublicFiles::at(public);
            self.router.fallback(move |request: rainier_routing::Req| {
                let files = files.clone();
                async move { files.serve(&request).await }
            });
        }

        // The MCP server, outside every middleware group for the same reason
        // as Lookout's dashboard: a refused request's 404 must be the
        // router's own. Lookout's tools join it when both are on.
        #[cfg(feature = "mcp")]
        #[allow(unused_variables, reason = "only the `lookout` feature reads the link")]
        let mcp_link: Option<crate::mcp::DashboardLink> = {
            let (settings, name, version) = mcp_settings;
            if settings.enabled {
                #[allow(unused_mut, reason = "only the `lookout` feature adds to it here")]
                let mut server = crate::mcp::McpServer::new(name, version);
                for adjust in std::mem::take(&mut self.mcp) {
                    server = adjust(server);
                }
                #[cfg(feature = "lookout")]
                if let Some((lookout, _)) = lookout.as_ref().filter(|_| settings.lookout) {
                    server = rainier_lookout::mcp::register(
                        server,
                        Arc::clone(&*app.resolve::<Arc<dyn crate::lookout::Store>>()?),
                        Arc::new(lookout.config().clone()),
                        &environment,
                    );
                }
                // What Lookout's MCP page says: where, whether a token is
                // needed here, and what the server offers.
                #[cfg(not(feature = "lookout"))]
                let link = ();
                #[cfg(feature = "lookout")]
                let link = crate::lookout::config::McpLink {
                    path: rainier_routing::route::normalise_uri(&settings.path),
                    name: server.name().to_string(),
                    open: settings.open_locally && environment.eq_ignore_ascii_case("local"),
                    tokens: !settings.tokens.is_empty() || !settings.read_only_clients.is_empty(),
                    tools: server.tools().iter().map(|t| t.name().to_string()).collect(),
                    prompts: server.prompts().iter().map(|p| p.name().to_string()).collect(),
                };
                let server = Arc::new(server);
                app.instance(Arc::clone(&server));
                let mut gate = match self.mcp_access.take() {
                    Some(check) => crate::mcp::McpGate::from_check(check),
                    None => crate::mcp::McpGate::deny_all(),
                };
                for token in &settings.tokens {
                    gate = gate.token(token.clone());
                }
                for (name, token) in &settings.read_only_clients {
                    gate = gate.read_only_client(name.clone(), token.clone());
                }
                let mut endpoint = crate::mcp::McpEndpoint::new(server)
                    .path(settings.path.clone())
                    .gate(gate.open_locally(settings.open_locally))
                    .environment(environment.clone());
                for origin in &settings.allowed_origins {
                    endpoint = endpoint.allow_origin(origin.clone());
                }
                self.router.merge(endpoint.routes());
                Some(link)
            } else {
                None
            }
        };

        // Lookout's dashboard, outside every middleware group: its clearing
        // endpoint is a DELETE that the gate and a custom header protect, and
        // a group's middleware — a session cookie, a CSRF check — would make a
        // refused request's 404 different from a path that does not exist.
        #[cfg(feature = "lookout")]
        if let Some((lookout, _)) = &lookout {
            let config = lookout.config();
            #[allow(unused_mut, reason = "only the `mcp` feature adds the link")]
            let mut dashboard_config = config.clone();
            #[cfg(feature = "mcp")]
            {
                dashboard_config.dashboard.mcp.clone_from(&mcp_link);
            }
            let gate = match &self.lookout_viewers {
                Some(viewers) => crate::lookout::LookoutGate::from_check(viewers(
                    Arc::downgrade(&app),
                    config.dashboard.clone(),
                )),
                None => crate::lookout::LookoutGate::deny_all(),
            };
            let gate = match &self.lookout_readers {
                Some(readers) => gate.with_reader_check(Arc::clone(readers)),
                None => gate,
            };
            self.router.merge(crate::lookout::routes(
                Arc::clone(&*app.resolve::<Arc<dyn crate::lookout::Store>>()?),
                Arc::new(dashboard_config),
                gate,
                &crate::lookout::gate_environment(config.local, &environment),
            ));
        }

        // Compiled once and shared: the kernel serves it, and the container
        // holds the same table so `route:list` can describe what is actually
        // being served rather than a second compilation of it.
        //
        // This is also where every `resolved`/`deferred` middleware stage is
        // built, which is why it happens after the providers and before the
        // server starts.
        let compiled = Arc::new(self.router.compile(&app)?);
        let urls = Arc::new(
            UrlGenerator::from_routes(compiled.named_routes())
                .with_base(app.resolve::<Config>()?.get_or(keys::APP_URL, String::new())),
        );

        // Signed links, over the same key ring everything else uses — so
        // rotating a key retires the links it signed, which is correct and
        // worth knowing before rotating one.
        app.instance(crate::signed::SignedUrls::new(
            Arc::clone(&urls),
            app.resolve::<rainier_crypt::UrlSigner>()?,
        ));

        let mut global = self.middleware.global_stack(&app)?;
        let settings = app.resolve::<Config>()?;

        // Outside everything the application registered, so it compresses
        // whatever any of it produced.
        if settings.get_or(keys::SERVER_COMPRESSION, false) {
            global.insert(0, Arc::new(rainier_middleware::Compress::new()));
        }

        // Outside even that: a timeout that sits inside the throttle cannot
        // cancel time spent in the throttle.
        let timeout_secs = settings.get_or(keys::SERVER_REQUEST_TIMEOUT_SECS, 0u64);
        if timeout_secs > 0 {
            global.insert(0, Arc::new(rainier_middleware::Timeout::seconds(timeout_secs)));
        }

        // Before the kernel takes ownership of the stack, because this is the
        // one place both halves are in scope: a CORS policy is only reachable
        // by a preflight from `global`, and only *visible* as a mistake next to
        // the route table that carries it instead.
        let cors = crate::cors::warn_if_cors_cannot_answer_a_preflight(&global, &compiled);

        // Outermost of all, with the `telemetry` feature or request tagging
        // on: every log line and every span below it — the timeout and
        // compression included — joins the request's trace, and every call it
        // makes to another service carries it.
        {
            let config = app.resolve::<Config>()?;
            let env = app.resolve::<Env>()?;
            #[cfg(feature = "telemetry")]
            let settings = crate::observability::TelemetrySettings::from_config_and_env(
                config.as_ref(),
                env.as_ref(),
            );
            #[cfg(not(feature = "telemetry"))]
            let settings = crate::observability::TelemetrySettings::from_config(config.as_ref())
                .with_request_tagging_env(config.as_ref(), env.as_ref());
            // Lookout's request tracing is built on request tagging, so it
            // turns tagging on: one switch, not two.
            #[cfg(feature = "lookout")]
            let settings = crate::observability::TelemetrySettings {
                request_tagging: settings.request_tagging
                    || lookout.as_ref().is_some_and(|(l, _)| l.config().request_tracing.enabled),
                ..settings
            };
            crate::observability::install_trace_middleware(&mut global, &settings);
        }

        // Lookout just inside `Trace` — outermost after it — so it sees every
        // request, including the ones a timeout, a throttle or the
        // application's own global middleware turned away.
        #[cfg(feature = "lookout")]
        if let Some((lookout, _)) = &lookout {
            let at = global.iter().position(|stage| stage.name() == "Trace").map_or(0, |i| i + 1);
            global.insert(at, Arc::new(lookout.middleware()));
            // And innermost, after the application's `TrustProxies`: the
            // client's address as the application believes it, rather than
            // the proxy in front of it.
            if lookout.config().capture.client {
                global.push(Arc::new(lookout.client_middleware()));
            }
        }

        let settings_for_kernel = app.resolve::<Config>()?;
        let debug = settings_for_kernel.get_or(keys::APP_DEBUG, false);
        // Each request a unit of work on the application's bus, with its
        // `RequestHandled`.
        let mut kernel = Kernel::from_shared(Arc::clone(&compiled), global)
            .with_debug(debug)
            .with_reporter(reporter.clone())
            .with_events(app.resolve::<Dispatcher>()?);

        // The exception renderer, in order of preference:
        //
        //   1. whatever the application set with `with_exception_renderer`;
        //   2. the debug error page, when `APP_DEBUG` is on and the
        //      `debug-page` feature is compiled in;
        //   3. the plain one the kernel already has.
        //
        // Installed HERE rather than left to each application's bootstrap
        // because the application never holds the kernel — this builder
        // constructs it and hands over an `Application`. Without this the
        // renderer was unreachable and the feature was inert, which is exactly
        // what shipping a port with no way to plug into it produces.
        if let Some(renderer) = self.exception_renderer {
            kernel = kernel.with_renderer(renderer);
        } else {
            #[cfg(feature = "debug-page")]
            {
                // TWO gates, and the second is the framework's own.
                //
                // `APP_DEBUG` is the developer's switch. `may_leak_details()`
                // is `rainier-config`'s answer to "may a failure show its
                // internals to the client" — and it is the better guard,
                // because `AppEnv` **defaults to Production**. A process that
                // never set `APP_ENV` is production here, which is the
                // conservative direction and something a string comparison
                // inside `rainier-debug` cannot reproduce: an absent name is
                // simply not the string "production".
                let environment: rainier_config::AppEnv =
                    settings_for_kernel.get_or(keys::APP_ENV, rainier_config::AppEnv::default());

                if debug && environment.may_leak_details() {
                    let mut page = rainier_debug::DebugExceptionRenderer::new()
                        .with_disclosure_allowed(environment.may_leak_details());

                    if let Ok(editor) = std::env::var("RAINIER_DEBUG_EDITOR") {
                        if !editor.trim().is_empty() {
                            page = page.with_editor(editor);
                        }
                    }

                    // A panic's stack is discarded by `catch_unwind`, so the
                    // hook that records it has to be installed before anything
                    // can panic. Idempotent, and it chains to the previous
                    // hook rather than replacing it.
                    rainier_debug::install_panic_hook();
                    kernel = kernel.with_renderer(Arc::new(page));
                }
            }
        }

        app.instance_arc(Arc::clone(&compiled));
        app.instance_arc(urls);
        app.instance(self.middleware);
        app.instance(kernel);

        app.boot().await?;

        // After `boot`, so a `Metrics` registry a provider bound is there to
        // observe it. Anything deferred before this ran on the process-wide
        // deferrer, which shutdown drains as well.
        crate::deferred::install(&app);

        // Last, because a provider's `boot` can still add scheduled tasks. A
        // task declaring `on_one_server` over an in-process lock is a
        // guarantee that is not one, and every process gets told — but only
        // `schedule:run` refuses, because that is the one whose guarantees are
        // at stake. A web container refusing to serve HTTP over a scheduling
        // concern would be a larger outage than the one being prevented.
        let locks = crate::scheduling::warn_if_locks_are_not_shared(&app);

        // The same question one layer over: a route that rate-limits against a
        // per-process counter permits its limit once per replica, and looks
        // entirely correct while doing it.
        let limits = crate::limits::warn_if_rate_limits_are_not_shared(&app, &compiled);

        // Each of those is configuration the application is running with
        // anyway, so it goes on the bus as well as in the log.
        for failure in [cors, locks, limits].into_iter().flatten() {
            reporter.report(failure).await;
        }

        // The writer, once everything it might write to is up. Boot is async,
        // so there is a runtime; the handle lives in the container for as
        // long as the application does, and `lookout::shutdown` stops it.
        #[cfg(feature = "lookout")]
        if let Some((lookout, _)) = lookout {
            if tokio::runtime::Handle::try_current().is_ok() {
                app.instance(crate::lookout::Writer::new(lookout.start_writer()));
                // Each process's database pools, beside it (`lookout::start_pool_sampler`).
                if let Some(sampler) = crate::lookout::start_pool_sampler(&app) {
                    app.instance(sampler);
                }
            }
        }

        Ok(app)
    }
}

/// The configuration every application starts with, read from the environment.
///
/// Fails only on a driver name outside its [closed
/// set](rainier_support::Setting) — `QUEUE_DRIVER=databse` is a deployment
/// mistake, and running on the default instead of the driver somebody asked for
/// is not a recovery. Everything else here has a total parse: a `SERVER_PORT`
/// that is not a port number falls back, because the alternative is refusing to boot
/// over a trailing space.
fn default_config(env: &Env, base_path: &std::path::Path) -> Result<Config> {
    let config = Config::new();

    config.set(keys::APP_NAME, env.string("APP_NAME", "Rainier"))?;
    config.set(keys::APP_ENV, env.setting("APP_ENV")?)?;
    config.set(keys::APP_DEBUG, env.bool("APP_DEBUG", false))?;
    config.set(keys::APP_URL, env.string("APP_URL", "http://localhost:8000"))?;
    // A closed set, like the drivers: `LOG_FORMAT=jsn` on a production box
    // would otherwise log prose into something that wanted objects, and say
    // nothing.
    config.set(keys::LOG_FORMAT, env.setting("LOG_FORMAT")?)?;

    // A closed set for the same reason the drivers are: writing the wrong
    // envelope is not a preference that degrades, it is a column nothing can
    // read.
    config.set(keys::APP_CIPHER, env.setting("APP_CIPHER")?)?;
    config.set(keys::APP_BASE_PATH, base_path.to_string_lossy().into_owned())?;

    config.set(keys::SERVER_HOST, env.string("SERVER_HOST", "127.0.0.1"))?;
    config.set(keys::SERVER_PORT, u16::try_from(env.int("SERVER_PORT", 8000)).unwrap_or(8000))?;
    config.set(keys::SERVER_MAX_BODY_BYTES, env.int("SERVER_MAX_BODY", 2 * 1024 * 1024) as u64)?;
    config.set(
        keys::SERVER_REQUEST_TIMEOUT_SECS,
        env.int("SERVER_REQUEST_TIMEOUT", 0).max(0) as u64,
    )?;
    config.set(keys::SERVER_COMPRESSION, env.bool("SERVER_COMPRESSION", false))?;

    config.set(
        keys::DEFER_MAX_IN_FLIGHT,
        env.int("DEFER_MAX_IN_FLIGHT", crate::deferred::DEFAULT_MAX_IN_FLIGHT as i64).max(0) as u64,
    )?;
    config.set(keys::DEFER_TIMEOUT_SECS, env.int("DEFER_TIMEOUT", 0).max(0) as u64)?;
    config.set(
        keys::DEFER_SHUTDOWN_TIMEOUT_SECS,
        env.int("DEFER_SHUTDOWN_TIMEOUT", crate::deferred::DEFAULT_SHUTDOWN_TIMEOUT_SECS as i64)
            .max(0) as u64,
    )?;

    config.set(keys::DATABASE_URL, env.string("DATABASE_URL", "sqlite::memory:"))?;

    // One local disk, under the base path, so a fresh clone has working storage
    // without a `filesystems` section. An application declares the rest —
    // `Rainier::with_disks`, or `config.merge("filesystems", …)` — and each of
    // those disks carries its own driver, bucket, endpoint and credentials.
    //
    // The default *name* comes from the environment because which disk a
    // deployment writes to is a deployment's decision; naming one it never
    // declared fails at boot rather than falling back to this one.
    config.set(
        keys::FILESYSTEMS,
        rainier_filesystem::Disks::new(env.string("FILESYSTEM_DISK", "local")).with(
            "local",
            rainier_filesystem::DiskConfig::local(base_path.join("storage").join("app")),
        ),
    )?;

    config.set(keys::CACHE_DRIVER, env.setting("CACHE_DRIVER")?)?;
    config.set(keys::CACHE_REDIS_URL, env.string("REDIS_URL", "redis://127.0.0.1:6379/"))?;
    config.set(keys::CACHE_MEMCACHED_URL, env.string("MEMCACHED_URL", "127.0.0.1:11211"))?;
    // Only when it is said: unset has to stay distinguishable from `bypass`,
    // so it does not override what a manager built by hand chose.
    if env.get("CACHE_FAILURE_MODE").is_some() {
        config.set(keys::CACHE_FAILURE_MODE, env.setting("CACHE_FAILURE_MODE")?)?;
    }

    config.set(keys::SESSION_DRIVER, env.setting("SESSION_DRIVER")?)?;
    config.set(keys::SESSION_LIFETIME, env.int("SESSION_LIFETIME", 7200))?;
    config.set(keys::SESSION_COOKIE, env.string("SESSION_COOKIE", "rainier_session"))?;
    config.set(keys::SESSION_SECURE, env.bool("SESSION_SECURE", false))?;

    config.set(keys::QUEUE_DRIVER, env.setting("QUEUE_DRIVER")?)?;
    config.set(keys::QUEUE_DEFAULT, env.string("QUEUE_DEFAULT", "default"))?;

    config.set(keys::KAFKA_BROKERS, env.string("KAFKA_BROKERS", ""))?;
    config.set(keys::KAFKA_GROUP, env.string("KAFKA_GROUP", "rainier"))?;
    config.set(keys::KAFKA_TOPIC_PREFIX, env.string("KAFKA_TOPIC_PREFIX", ""))?;
    config.set(keys::KAFKA_BROADCAST_TOPIC, env.string("KAFKA_BROADCAST_TOPIC", "broadcasts"))?;
    config.set(keys::KAFKA_TLS, env.bool("KAFKA_TLS", false))?;
    config.set(keys::KAFKA_USERNAME, env.string("KAFKA_USERNAME", ""))?;
    config.set(keys::KAFKA_PASSWORD, env.string("KAFKA_PASSWORD", ""))?;
    config.set(keys::KAFKA_SASL_MECHANISM, env.string("KAFKA_SASL_MECHANISM", "plain"))?;

    config.set(keys::MAIL_DRIVER, env.setting("MAIL_DRIVER")?)?;
    config.set(keys::MAIL_FROM_ADDRESS, env.string("MAIL_FROM", "hello@example.com"))?;
    config.set(keys::MAIL_FROM_NAME, env.string("MAIL_FROM_NAME", "Rainier"))?;
    config.set(keys::MAIL_ALWAYS_TO, env.string("MAIL_ALWAYS_TO", ""))?;
    config.set(keys::MAIL_FILE_PATH, env.string("MAIL_FILE_PATH", "storage/mail"))?;
    config.set(keys::MAIL_HOST, env.string("MAIL_HOST", ""))?;
    config.set(keys::MAIL_PORT, env.int("MAIL_PORT", 0))?;
    config.set(keys::MAIL_USERNAME, env.string("MAIL_USERNAME", ""))?;
    config.set(keys::MAIL_PASSWORD, env.string("MAIL_PASSWORD", ""))?;
    config.set(keys::MAIL_ENCRYPTION, env.setting("MAIL_ENCRYPTION")?)?;
    config.set(keys::MAIL_TIMEOUT, env.int("MAIL_TIMEOUT", 30))?;
    config.set(keys::MAIL_POSTMARK_TOKEN, env.string("MAIL_POSTMARK_TOKEN", ""))?;
    config.set(keys::MAIL_MAILGUN_DOMAIN, env.string("MAIL_MAILGUN_DOMAIN", ""))?;
    config.set(keys::MAIL_MAILGUN_SECRET, env.string("MAIL_MAILGUN_SECRET", ""))?;
    config.set(keys::MAIL_MAILGUN_ENDPOINT, env.string("MAIL_MAILGUN_ENDPOINT", ""))?;
    config.set(keys::MAIL_SENDGRID_KEY, env.string("MAIL_SENDGRID_KEY", ""))?;
    config.set(keys::MAIL_RESEND_KEY, env.string("MAIL_RESEND_KEY", ""))?;

    Ok(config)
}

/// Build the [`Storage`] the application's `filesystems` section declares.
///
/// Every disk is built from **its own** declaration, which is the whole reason
/// this reads a section rather than a driver name and one set of connection
/// settings: two disks on two services share no endpoint and no credentials,
/// and building the second from the first's connector gives it the right bucket
/// name pointed at the wrong host. That does not raise — it reads an empty
/// prefix, which is indistinguishable from an empty bucket.
///
/// A tree with no section at all still gets a working local disk, so a `Config`
/// assembled by hand — a test, an embedded use — does not have to know this
/// section exists. A section that *is* there and does not make sense is an
/// error: `default` naming a disk nobody declared has no safe interpretation.
async fn build_storage(config: &Config, base_path: &std::path::Path) -> Result<Storage> {
    if !config.has(keys::FILESYSTEMS) {
        return Ok(Storage::local(base_path.join("storage").join("app")));
    }

    // `require` rather than `get`: `get` answers `None` for both "nothing
    // declared" and "declared, and wrong", and the second must not read as the
    // first and quietly leave every upload in a container's directory.
    config.require(keys::FILESYSTEMS)?.build().await
}

/// Open the database connections the application declared, if it declared any.
///
/// Two ways to declare them, and **never both at once**. `DATABASE_URL` is one
/// connection written as one string, which is the whole configuration for
/// nearly every application; a `databases` section is the one that can express
/// a replica or a warehouse. Each names the *default* connection, so having
/// both is two answers to one question.
///
/// This refuses to pick between them rather than applying a precedence rule,
/// and it is the loudest of the available options on purpose. Whichever
/// declaration lost would still be sitting in the configuration, read by
/// everyone who opens the file and used by nothing — so repointing the database
/// by editing the visible one would review cleanly, deploy cleanly and change
/// nothing. Then the query runs against the *other* database and **answers**:
/// rows come back, the types match, the page renders. There is no failure to
/// notice, which is what makes silently preferring one the worst outcome here
/// and a boot failure the best.
///
/// Declaring neither opens nothing. That is not a degraded mode — an
/// application without a database should not have one invented for it, and a
/// seeded `sqlite::memory:` would accept every statement, migrate cleanly and
/// answer every question about the application's own data with no rows.
async fn build_databases(env: &Env, config: &Config) -> Result<Option<DatabaseManager>> {
    let declared = config.has(keys::DATABASES);

    // The environment, not the configuration tree: `database.url` is seeded
    // with a fallback whether or not a deployment set one, and a fallback
    // nobody chose must not read as a second declaration.
    let url = env.get("DATABASE_URL").filter(|url| !url.trim().is_empty());

    match (declared, url) {
        (true, Some(_)) => Err(Error::internal(
            "`DATABASE_URL` is set and a `databases` section is declared, and both name the \
             default database connection. Rainier will not choose between them: the one that \
             lost would stay in the configuration being read by whoever changes it next, and a \
             query against the one that won comes back with rows rather than an error, so \
             nothing would ever report the mistake. Keep one — drop the section and let \
             `DATABASE_URL` declare the single connection, or unset `DATABASE_URL` and declare \
             every connection in the section. When the platform injects the variable and you \
             need more than one connection, read it while building: \
             `Databases::from_url(&builder.env().require(\"DATABASE_URL\")?)?.with(\"replica\", …)`",
        )),

        // `require` rather than `get`: `get` answers `None` for both "nothing
        // declared" and "declared, and wrong", and the second must not read as
        // the first and quietly leave the application with no database at all.
        (true, None) => Ok(Some(config.require(keys::DATABASES)?.build().await?)),

        (false, Some(url)) => {
            let databases = Databases::from_url(&url)?;

            // Written into the tree, so `config.get(keys::DATABASES)` describes
            // what was actually opened rather than answering `None` for a
            // database the application demonstrably has.
            config.set(keys::DATABASES, databases.clone())?;
            Ok(Some(databases.build().await?))
        }

        (false, None) => Ok(None),
    }
}

/// Build the cache stores the application declared, if it declared any.
///
/// The same rule as [`build_queues`], and the gap it closes was the widest of
/// the three. A cache is the one dependency an application is meant to be able
/// to lose, so everything downstream of it treats absence as normal — which is
/// exactly what makes a cache that is not the one you configured invisible. It
/// does not fail. It misses, forever, and reads as a slow application.
///
/// And when what was cached was a lock or a rate-limit counter, it is not slow.
/// A `LockManager` over a per-process store is a real lock within one process
/// and nothing at all between two.
///
/// `None` means the application declared no cache anywhere, and the caller
/// falls back to the in-process store — right for a test and for single-process
/// development, and what it has always done.
async fn build_cache(
    env: &Env,
    config: &Config,
    resources: &CacheResources,
) -> Result<Option<CacheManager>> {
    let declared = config.has(keys::CACHE_STORES);
    let driver = env.get("CACHE_DRIVER").filter(|driver| !driver.trim().is_empty());

    match (declared, driver) {
        (true, Some(_)) => Err(Error::internal(
            "`CACHE_DRIVER` is set and a `cache.stores` section is declared, and both name the \
             default cache store. Rainier will not choose between them: whichever one loses is \
             not an error anybody sees, because a read from the wrong store is a miss and a \
             miss is not a failure — so the application is merely slow, and its locks are not \
             locks. Keep one — drop the section and let `CACHE_DRIVER` declare the single \
             store, or unset `CACHE_DRIVER` and declare every store in the section",
        )),

        (true, None) => Ok(Some(config.require(keys::CACHE_STORES)?.build(resources).await?)),

        (false, Some(_)) => {
            let stores = stores_from_env(env)?;

            // Written into the tree, so `config.get(keys::CACHE_STORES)`
            // describes what was actually built rather than answering `None`
            // for a store the application demonstrably has.
            config.set(keys::CACHE_STORES, stores.clone())?;
            Ok(Some(stores.build(resources).await?))
        }

        (false, None) => Ok(None),
    }
}

/// The one store `CACHE_DRIVER` declares, named after its driver.
///
/// Named after the driver rather than something like `default` for the reason
/// [`queues_from_env`] gives: it is the one name that cannot be a lie about
/// what the store is.
///
/// Each driver reads the settings it needs from the environment beside it. No
/// **timeouts** are read from anywhere, because a framework that invented one
/// on an application's behalf would be choosing when that application fails. A
/// deployment that wants them declares the section, where they belong to a
/// store rather than to a process.
///
/// **Reconnection is not in that category, and is on.** It does not decide
/// when to fail; it decides whether to recover, and the answer without it is
/// never. A multiplexed connection does not re-open itself, so one dropped
/// socket — a restarted Redis pod, a proxy reaping an idle connection — breaks
/// the cache for the life of the process, and every clone of it: the cache's,
/// the rate limiter's, the session store's.
///
/// That is not a hypothetical cost of a tidy default. Two applications ran for
/// hours answering readiness `ok` while every cache command hung to its
/// request timeout, because their Redis pods had restarted underneath a client
/// that could not re-open a socket. Both recovered the moment they were
/// restarted by hand, which is the tell.
fn stores_from_env(env: &Env) -> Result<CacheStores> {
    let driver: CacheDriver = env.setting("CACHE_DRIVER")?;

    let store: StoreConfig = match driver {
        CacheDriver::Memory => StoreConfig::memory(),

        // The same variable and the same fallback the queue reads, because "we
        // have a Redis at this URL" is one fact about a deployment. Give the
        // queue a different database index in its own URL: flushing this cache
        // empties the whole index, and every job waiting in it goes too.
        CacheDriver::Redis => {
            RedisStore::new(env.string("REDIS_URL", "redis://127.0.0.1:6379/")).reconnect().into()
        }

        // Comma-separated, because a cluster is a seed list and one variable
        // holding all of them is how a deployment writes that down. Empties
        // dropped, so a stray trailing comma is not a seed whose host is the
        // empty string.
        CacheDriver::RedisCluster => RedisClusterStore::new(
            env.string("REDIS_URL", "redis://127.0.0.1:6379/")
                .split(',')
                .map(str::trim)
                .filter(|seed| !seed.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>(),
        )
        .reconnect()
        .into(),

        CacheDriver::Memcached => {
            MemcachedStore::new(env.string("MEMCACHED_URL", "127.0.0.1:11211")).into()
        }

        // No fallback: a table name cannot be guessed into anything but
        // somebody else's table, or one that is not there.
        CacheDriver::DynamoDb => {
            let mut store = DynamoDbStore::new(env.require("DYNAMODB_CACHE_TABLE")?);
            if let Some(region) = env.get("AWS_REGION").filter(|r| !r.trim().is_empty()) {
                store = store.region(region);
            }
            store.into()
        }

        // Its transport is a binding inside a Worker and an API client outside
        // one, and neither is a value a variable can hold. This is the one
        // store an application has to build and hand over.
        CacheDriver::Kv => {
            return Err(Error::internal(
                "`CACHE_DRIVER=kv` cannot be built from the environment: Workers KV is reached \
                 through a binding inside a Worker and an API client outside one, and neither \
                 is a value a variable can hold. Build the store and pass it to \
                 `Rainier::with_cache`",
            ))
        }
    };

    let name = driver.as_str();
    let store = match env.get("CACHE_PREFIX").filter(|prefix| !prefix.trim().is_empty()) {
        Some(prefix) => prefixed(store, prefix),
        None => store,
    };

    Ok(CacheStores::new(name).with(name, store))
}

/// Namespace a store, whichever driver it is.
///
/// Two applications caching `user:1` on one server read each other's values,
/// and the symptom is a user seeing another application's data.
fn prefixed(store: StoreConfig, prefix: String) -> StoreConfig {
    match store {
        StoreConfig::Memory(store) => store.prefix(prefix).into(),
        StoreConfig::Redis(store) => store.prefix(prefix).into(),
        StoreConfig::RedisCluster(store) => store.prefix(prefix).into(),
        StoreConfig::Memcached(store) => store.prefix(prefix).into(),
        StoreConfig::DynamoDb(store) => store.prefix(prefix).into(),
        StoreConfig::Kv(store) => store.prefix(prefix).into(),
    }
}

/// Build the queue connections the application declared, if it declared any.
///
/// The same rule as [`build_databases`], and the reason to hold it here is
/// stronger rather than weaker. A query against the wrong database at least
/// returns something a person could look at; a job pushed to the wrong backend
/// returns an id and then waits in a store no worker drains. Nothing fails, so
/// nothing is logged, and there is no failed-job row — the job never failed. It
/// was never run.
/// Apply `queue.queues` to a manager built from configuration.
///
/// Left alone when unset, so the manager falls back to the queues its
/// registered jobs declare. An application only needs this when its queue
/// names are computed at runtime — a per-environment prefix, say — where the
/// registered constants are not the names anything is dispatched to, and
/// deriving would point workers at queues nobody writes to.
fn with_worker_queues(config: &Config, manager: QueueManager) -> QueueManager {
    // An explicit list first, then the application's configured default queue.
    //
    // The second is the one that matters for correctness. `queue.default` is
    // the queue an unqualified dispatch goes to, and an application that
    // renames it — a per-environment prefix, say — would otherwise have its
    // workers drain a queue called literally `default` that nothing is
    // dispatched to. The worker starts, reports itself healthy, and processes
    // nothing.
    if let Some(declared) = config.string(keys::QUEUE_WORK_QUEUES) {
        return manager.with_default_queues(declared.split(','));
    }

    match config.string(keys::QUEUE_DEFAULT) {
        Some(default) => manager.with_default_queues([default]),
        None => manager,
    }
}

async fn build_queues(
    env: &Env,
    config: &Config,
    resources: &QueueResources,
) -> Result<Option<QueueManager>> {
    let declared = config.has(keys::QUEUES);
    let driver = env.get("QUEUE_DRIVER").filter(|driver| !driver.trim().is_empty());

    match (declared, driver) {
        (true, Some(_)) => Err(Error::internal(
            "`QUEUE_DRIVER` is set and a `queues` section is declared, and both name the default \
             queue connection. Rainier will not choose between them: a dispatch to the one that \
             lost is still accepted, still returns an id, and then waits in a store nothing \
             drains — so unlike a misconfigured database, this one reports nothing at all. Keep \
             one — drop the section and let `QUEUE_DRIVER` declare the single connection, or \
             unset `QUEUE_DRIVER` and declare every connection in the section",
        )),

        (true, None) => Ok(Some(with_worker_queues(
            config,
            config.require(keys::QUEUES)?.build(resources).await?,
        ))),

        (false, Some(_)) => {
            let queues = queues_from_env(env)?;
            config.set(keys::QUEUES, queues.clone())?;
            Ok(Some(with_worker_queues(config, queues.build(resources).await?)))
        }

        (false, None) => Ok(None),
    }
}

/// The one connection `QUEUE_DRIVER` declares, named after its driver.
///
/// Named after the driver rather than something like `default` because that is
/// already this section's convention for a connection nobody named — see
/// [`Connections`](rainier_queue::Connections) — and because it is the one name
/// that cannot be a lie about what the connection is.
///
/// Each driver reads the settings it needs from the environment beside it, and
/// nothing else: there is no shared client for a second connection to inherit,
/// because there is no second connection. A driver whose settings are missing
/// fails here, naming the variable, rather than connecting to whatever a
/// default would have pointed at.
fn queues_from_env(env: &Env) -> Result<QueueConnections> {
    let driver: QueueDriver = env.setting("QUEUE_DRIVER")?;

    let connection: ConnectionConfig = match driver {
        QueueDriver::Sync => ConnectionConfig::sync(),
        QueueDriver::Memory => ConnectionConfig::memory(),
        QueueDriver::Database => ConnectionConfig::database(),

        // The same variable and the same fallback the cache reads, because
        // "we have a Redis at this URL" is one fact about a deployment. A
        // fallback is safe to have here in a way it is not for SQS: this
        // connection is opened at boot, so a localhost Redis that is not there
        // stops the process rather than accepting jobs into nothing.
        QueueDriver::Redis => {
            RedisConnection::new(env.string("REDIS_URL", "redis://127.0.0.1:6379/")).into()
        }

        // Comma-separated seeds in the same variable, exactly as the cache
        // reads them above — "we have a Redis at these addresses" is one fact
        // about a deployment, and splitting it across two variable names is how
        // the cache and the queue end up pointed at different servers.
        QueueDriver::RedisCluster => RedisConnection::cluster(
            env.string("REDIS_URL", "redis://127.0.0.1:6379/")
                .split(',')
                .map(str::trim)
                .filter(|seed| !seed.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>(),
        )?
        .into(),

        // No fallback: an SQS queue *is* a URL, so there is nothing to guess
        // that would not be a queue in somebody else's account.
        QueueDriver::Sqs => SqsConnection::new(env.require("SQS_QUEUE_URL")?).into(),

        QueueDriver::Kafka => {
            // Empties dropped, so `KAFKA_BROKERS=` and a stray trailing comma
            // both arrive as "no brokers" and are refused as such, rather than
            // as a broker whose host is the empty string.
            let brokers: Vec<String> = env
                .string("KAFKA_BROKERS", "")
                .split(',')
                .map(str::trim)
                .filter(|broker| !broker.is_empty())
                .map(str::to_string)
                .collect();

            let mut kafka = KafkaConnection::new(brokers);
            if let Some(group) = env.get("KAFKA_GROUP").filter(|g| !g.trim().is_empty()) {
                kafka = kafka.group(group);
            }
            if let Some(prefix) = env.get("KAFKA_TOPIC_PREFIX").filter(|p| !p.trim().is_empty()) {
                kafka = kafka.topic_prefix(prefix);
            }
            kafka.into()
        }
    };

    let name = driver.as_str();
    Ok(QueueConnections::new(name).with(name, connection))
}

/// What a queue connection needs that the configuration tree cannot hold.
///
/// The registry and the container are always there. The database is there only
/// when the application has one, and a `database` connection declared without
/// one fails at boot naming the missing piece rather than becoming something
/// else. The lock store is the cache the rest of the application shares, so
/// `Job::unique_id` and Kafka's partition leases exclude whatever the
/// deployment's locks exclude — including, when that is an in-process cache,
/// nothing, which the Kafka driver refuses outright.
fn queue_resources(app: &Application, jobs: Arc<JobRegistry>) -> Result<QueueResources> {
    let mut resources = QueueResources::new(jobs, Arc::clone(app.container()))
        .with_lock_store(Arc::clone(app.resolve::<CacheManager>()?.store()));

    if let Some(database) = app.try_resolve::<Database>() {
        resources = resources.with_database(database.as_ref().clone());
    }
    Ok(resources)
}

/// The keys encryption and signing use.
///
/// `APP_KEY` is the current key; `APP_PREVIOUS_KEYS` is a comma-separated list
/// of retired ones, still needed to read what they wrote. See
/// [`rainier_crypt`].
///
/// A key that is unusable or missing is replaced with a generated one, and the
/// failure pushed onto `failures` for boot to report.
fn app_keys(env: &Env, failures: &mut Vec<ConfigurationFailed>) -> KeyRing {
    let previous: Vec<String> =
        env.get("APP_PREVIOUS_KEYS").unwrap_or_default().split(',').map(str::to_string).collect();

    if let Some(key) = env.get("APP_KEY").filter(|key| !key.trim().is_empty()) {
        match KeyRing::from_base64(&key, &previous) {
            Ok(ring) => ring,
            Err(e) => {
                // Falling back to a random key would "work" and quietly make
                // every existing encrypted value unreadable, so say plainly
                // what is wrong instead of hiding it in a decrypt failure
                // three screens later.
                let message = e.message().to_string();
                push_once(failures, ConfigurationFailed::new(e, "APP_KEY"));
                tracing::error!(
                    error = %message,
                    "APP_KEY is not usable; generating a temporary key. Encrypted values \
                     written before this boot cannot be read, and values written now cannot \
                     be read after a restart."
                );
                KeyRing::new(Key::generate())
            }
        }
    } else {
        // Not the generated key: a report travels further than a log line.
        push_once(
            failures,
            ConfigurationFailed::new(
                Exception::message(
                    ErrorKind::Internal,
                    "APP_KEY is not set; a temporary key was generated, so nothing encrypted \
                     will survive a restart",
                ),
                "APP_KEY",
            ),
        );
        tracing::warn!(
            "APP_KEY is not set; generating a temporary key. Set one with \
             `APP_KEY={}` or nothing encrypted will survive a restart.",
            Key::generate().to_base64()
        );
        KeyRing::new(Key::generate())
    }
}

/// `app_keys` runs twice when a hand-built `Encryption` has no ring; say it
/// once.
fn push_once(failures: &mut Vec<ConfigurationFailed>, failure: ConfigurationFailed) {
    if !failures.iter().any(|f| f.setting == failure.setting) {
        failures.push(failure);
    }
}

/// The middleware every application starts with.
///
/// Only the input normalisers are **global**, because they are the ones whose
/// absence produces confusing bugs rather than missing features. Everything
/// else is registered as an **alias** and opted into per route, since applying
/// CORS, throttling, sessions or authentication everywhere by default is
/// nearly always wrong.
fn default_middleware() -> MiddlewareRegistry {
    let registry = MiddlewareRegistry::new();

    // Input normalisation only. Everything else — CORS, throttling, sessions,
    // authentication — is opted into per route or per group, because applying
    // any of it everywhere by default is how an API ends up allocating session
    // rows nobody reads.
    //
    // The groups Rainier ships are functions in [`crate::groups`], not entries
    // here: there is nothing to look them up by.
    registry.global(crate::groups::normalise_input());

    registry
}

/// Install the subscriber, with `unfiltered` layers beside the log lines.
/// Whether it was installed: `false` when one already was.
fn install_tracing(
    env: &Env,
    config: &Config,
    unfiltered: Vec<crate::observability::SubscriberLayer>,
) -> bool {
    let environment = config.get(keys::APP_ENV).unwrap_or_default().to_string();

    // A second subscriber would panic, and an application that installs its
    // own should keep it — so a failure here is expected, and only matters
    // to a caller with a layer to add.
    #[cfg(not(feature = "telemetry"))]
    return crate::observability::TelemetrySettings::from_config(config).install_logging_with(
        &environment,
        &env.string("RUST_LOG", "info"),
        unfiltered,
    );

    // With the feature, the exporter rides along when an endpoint is set —
    // from the configuration or from `OTEL_EXPORTER_OTLP_ENDPOINT`.
    #[cfg(feature = "telemetry")]
    crate::observability::TelemetrySettings::from_config_and_env(config, env).install_with(
        &environment,
        &env.string("RUST_LOG", "info"),
        unfiltered,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups;
    use rainier_http::{Method, Request, StatusCode};
    use rainier_session::SessionRequestExt as _;
    use rainier_session::StartSession;

    async fn app() -> Arc<Application> {
        Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router.get("/", || async { "home" }).name("home");
                router.get("/posts/{post}", || async { "post" }).name("posts.show");
            })
            .boot()
            .await
            .expect("boots")
    }

    #[tokio::test]
    async fn booting_binds_the_core_services() {
        let app = app().await;

        assert!(app.resolve::<Config>().is_ok());
        assert!(app.resolve::<Dispatcher>().is_ok());
        assert!(app.resolve::<Views>().is_ok());
        assert!(app.resolve::<Kernel>().is_ok());
        assert!(app.resolve::<UrlGenerator>().is_ok());
        assert!(app.resolve::<MiddlewareRegistry>().is_ok());
        assert!(app.is_booted());
    }

    #[tokio::test]
    async fn the_kernel_serves_the_declared_routes() {
        let app = app().await;
        let kernel = app.resolve::<Kernel>().unwrap();

        let response =
            kernel.handle_request(Request::builder().method(Method::GET).uri("/").build()).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_request_is_a_unit_of_work_on_the_applications_dispatcher() {
        use rainier_events::{Context, UnitCompleted, UnitKind};
        use rainier_server::RequestHandled;

        let app = app().await;
        let events = app.resolve::<Dispatcher>().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (a, b) = (Arc::clone(&seen), Arc::clone(&seen));
        events
            .subscriber("test")
            .on(move |handled: &RequestHandled, cx: &Context| {
                let unit = cx.unit().map(|u| (u.id(), u.kind()));
                a.lock().unwrap().push((handled.route.clone(), unit));
                Ok(())
            })
            .on(move |done: &UnitCompleted, _| {
                b.lock().unwrap().push((None, Some((done.id, done.kind))));
                Ok(())
            })
            .start();

        let kernel = app.resolve::<Kernel>().unwrap();
        kernel.handle_request(Request::builder().method(Method::GET).uri("/posts/7").build()).await;

        for _ in 0..2000 {
            events.settled().await;
            if seen.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(seen[0].0.as_deref(), Some("/posts/{post}"));
        assert_eq!(seen[0].1.map(|u| u.1), Some(UnitKind::Request));
        assert_eq!(seen[0].1, seen[1].1, "UnitCompleted follows, for the same unit");
    }

    #[tokio::test]
    async fn named_routes_reach_the_url_generator() {
        let app = app().await;
        let urls = app.resolve::<UrlGenerator>().unwrap();

        assert_eq!(urls.route("posts.show", &[("post", "7")]).unwrap(), "/posts/7");
    }

    #[tokio::test]
    async fn the_default_config_comes_from_the_environment() {
        let app = app().await;
        let config = app.resolve::<Config>().unwrap();

        assert_eq!(config.get(keys::APP_NAME).as_deref(), Some("Rainier"));
        assert_eq!(config.get(keys::SERVER_PORT), Some(8000));
        assert_eq!(config.get(keys::APP_DEBUG), Some(false));
    }

    #[test]
    fn the_default_drivers_are_the_ones_that_need_no_infrastructure() {
        // What a fresh clone gets, and the reason `cargo run -- serve` works
        // with an empty `.env`.
        let config = default_config(&Env::new(), std::path::Path::new(".")).unwrap();

        assert_eq!(config.setting(keys::APP_ENV).unwrap(), rainier_config::AppEnv::Production);
        assert_eq!(config.setting(keys::CACHE_DRIVER).unwrap(), rainier_cache::CacheDriver::Memory);
        assert_eq!(
            config.setting(keys::SESSION_DRIVER).unwrap(),
            rainier_session::SessionDriver::Memory
        );
        assert_eq!(config.setting(keys::QUEUE_DRIVER).unwrap(), rainier_queue::QueueDriver::Sync);
        assert_eq!(config.setting(keys::MAIL_DRIVER).unwrap(), rainier_mail::MailDriver::Log);
    }

    #[test]
    fn a_driver_written_as_its_wire_spelling_reads_back_as_the_enum() {
        let env = Env::parse("CACHE_DRIVER=redis-cluster\nQUEUE_DRIVER=database\nAPP_ENV=local");
        let config = default_config(&env, std::path::Path::new(".")).unwrap();

        assert_eq!(
            config.setting(keys::CACHE_DRIVER).unwrap(),
            rainier_cache::CacheDriver::RedisCluster
        );
        assert_eq!(
            config.setting(keys::QUEUE_DRIVER).unwrap(),
            rainier_queue::QueueDriver::Database
        );
        assert!(config.setting(keys::APP_ENV).unwrap().is_developing());
    }

    #[test]
    fn a_server_port_that_is_not_a_port_falls_back() {
        for port in ["70000", "-1", "eighty"] {
            let env = Env::parse(&format!("SERVER_PORT={port}"));
            let config = default_config(&env, std::path::Path::new(".")).unwrap();
            assert_eq!(config.get(keys::SERVER_PORT), Some(8000), "{port}");
        }
    }

    #[test]
    fn the_cache_failure_setting_is_only_set_when_the_environment_says_it() {
        let read = |text: &str| default_config(&Env::parse(text), std::path::Path::new("."));

        assert!(!read("").unwrap().has(keys::CACHE_FAILURE_MODE));
        let halt = read("CACHE_FAILURE_MODE=halt").unwrap();
        assert_eq!(
            halt.setting(keys::CACHE_FAILURE_MODE).unwrap(),
            rainier_cache::OnCacheFailure::Halt
        );
        let error = read("CACHE_FAILURE_MODE=stop").unwrap_err();
        assert!(error.message().contains("CACHE_FAILURE_MODE"), "{}", error.message());
    }

    #[test]
    fn a_misspelled_driver_is_a_configuration_error_not_a_fallback() {
        // The bug this whole layer exists to prevent: `redys` used to boot on
        // an in-process cache and stay that way until someone noticed the rate
        // limiter letting through N× its limit.
        let env = Env::parse("CACHE_DRIVER=redys");
        let err = default_config(&env, std::path::Path::new(".")).unwrap_err();

        assert!(err.message().contains("CACHE_DRIVER"), "{}", err.message());
        assert!(err.message().contains("`redys`"), "{}", err.message());
        assert!(err.message().contains("`redis-cluster`"), "{}", err.message());
    }

    #[tokio::test]
    async fn a_misspelled_driver_fails_the_boot_rather_than_being_deferred_forever() {
        // `Rainier::new` cannot return a `Result`, so the error waits on the
        // builder. It must not be possible to reach a running application
        // without seeing it.
        let mut builder = Rainier::new(".").without_facades().without_tracing();
        builder.deferred = Some(Error::internal("`QUEUE_DRIVER`: nope"));

        let err = builder.boot().await.unwrap_err();
        assert!(err.message().contains("QUEUE_DRIVER"), "{}", err.message());
    }

    #[tokio::test]
    async fn configuration_can_be_adjusted_while_building() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .configure(|config| {
                config.set("app.name", "Custom").unwrap();
            })
            .boot()
            .await
            .unwrap();

        assert_eq!(app.resolve::<Config>().unwrap().string("app.name").as_deref(), Some("Custom"));
    }

    #[tokio::test]
    async fn the_default_middleware_normalises_input() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router.post("/echo", |request: rainier_routing::Req| async move {
                    request.input_or("name", "(absent)")
                });
            })
            .boot()
            .await
            .unwrap();

        let response = app
            .resolve::<Kernel>()
            .unwrap()
            .handle_request(
                Request::builder()
                    .method(Method::POST)
                    .uri("/echo")
                    .json(&serde_json::json!({ "name": "  Ada  " }))
                    .build(),
            )
            .await;

        let body = response.into_http().into_body().collect().await.unwrap();
        assert_eq!(body, "Ada", "TrimStrings should be global");
    }

    #[tokio::test]
    async fn the_shipped_groups_all_build() {
        // Each of these is a stack an application may attach without wiring
        // anything. The one that can fail is `web`, whose session stage is
        // resolved from the container — so this is really asserting that the
        // builder binds a `SessionManager` before it compiles the router.
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router.get("/a", || async { "a" }).middleware(groups::api());
                router.get("/b", || async { "b" }).middleware(groups::web());
                router.get("/c", || async { "c" }).middleware(groups::api_throttled(5));
                router.get("/d", || async { "d" }).middleware(groups::session());
                router.get("/e", || async { "e" }).middleware(groups::trust_local_proxies());
                router.get("/f", || async { "f" }).middleware(groups::normalise_input());
            })
            .boot()
            .await;

        assert!(app.is_ok(), "{:?}", app.err().map(|e| e.message().to_string()));
    }

    #[tokio::test]
    async fn booting_binds_encryption_and_sessions() {
        let app = app().await;

        assert!(app.resolve::<Encryption>().is_ok());
        assert!(app.resolve::<SessionManager>().is_ok());
        assert_eq!(app.resolve::<SessionManager>().unwrap().driver(), "memory");
    }

    #[tokio::test]
    async fn encryption_round_trips_through_the_container() {
        let app = app().await;
        let crypt = app.resolve::<Encryption>().unwrap();

        let sealed = crypt.encrypt("a secret").unwrap();
        assert_eq!(crypt.decrypt(&sealed).unwrap(), "a secret");
    }

    #[tokio::test]
    async fn an_app_key_from_the_environment_is_used() {
        let key = Key::generate();
        let sealed = Encryption::from_keys(KeyRing::new(key.clone())).encrypt("before").unwrap();

        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .configure(|_| {})
            .boot()
            .await
            .unwrap();

        // The default boot has no APP_KEY here, so it must *not* read that.
        assert!(app.resolve::<Encryption>().unwrap().decrypt(&sealed).is_err());

        // With the key on the ring, it must.
        let with_key = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_encryption(Encryption::from_keys(KeyRing::new(key)))
            .boot()
            .await
            .unwrap();

        assert_eq!(with_key.resolve::<Encryption>().unwrap().decrypt(&sealed).unwrap(), "before");
    }

    #[tokio::test]
    async fn the_session_middleware_gives_a_route_a_session() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router
                    .get("/count", |request: rainier_routing::Req| async move {
                        let session = request.session().expect("StartSession ran");
                        let seen: u64 = session.get("seen").unwrap_or(0);
                        session.put("seen", seen + 1).unwrap();
                        format!("{seen}")
                    })
                    .middleware(groups::session());
            })
            .boot()
            .await
            .unwrap();

        let kernel = app.resolve::<Kernel>().unwrap();
        let response = kernel
            .handle_request(Request::builder().method(Method::GET).uri("/count").build())
            .await;

        assert!(response.header("set-cookie").is_some(), "the session should be persisted");
        let body = response.into_http().into_body().collect().await.unwrap();
        assert_eq!(body, "0");
    }

    #[tokio::test]
    async fn a_route_without_the_session_middleware_has_no_session() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router.get("/plain", |request: rainier_routing::Req| async move {
                    format!("{}", request.session().is_some())
                });
            })
            .boot()
            .await
            .unwrap();

        let response = app
            .resolve::<Kernel>()
            .unwrap()
            .handle_request(Request::builder().method(Method::GET).uri("/plain").build())
            .await;

        let body = response.into_http().into_body().collect().await.unwrap();
        assert_eq!(body, "false");
    }

    #[tokio::test]
    async fn middleware_that_needs_an_unbound_service_fails_at_boot() {
        // The only way a route's middleware can now fail to attach. A
        // misspelled name is not on the list, because there is no name.
        struct NeverBound;

        let result = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router.get("/a", || async { "a" }).middleware(
                    rainier_middleware::MiddlewareStack::new().resolved(|_: Arc<NeverBound>| {
                        StartSession::new(Arc::new(MemorySessionStore::default()))
                    }),
                );
            })
            .boot()
            .await;

        let err = result.err().expect("boot should fail");
        assert!(err.message().contains("/a"), "{}", err.message());
        assert!(err.message().contains("NeverBound"), "{}", err.message());
    }

    #[tokio::test]
    async fn a_route_attaches_middleware_by_value() {
        // The headline of the whole design: the middleware itself, no name.
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_routes(|router| {
                router
                    .get("/guarded", || async { "ok" })
                    .middleware(rainier_middleware::AddHeaders::security_defaults());
            })
            .boot()
            .await
            .unwrap();

        let response = app
            .resolve::<Kernel>()
            .unwrap()
            .handle_request(Request::builder().method(Method::GET).uri("/guarded").build())
            .await;

        assert!(response.header("x-content-type-options").is_some());
    }

    #[tokio::test]
    async fn a_provider_registers_before_the_router_compiles() {
        struct AliasProvider;
        impl ServiceProvider for AliasProvider {
            fn register(&self, app: &Application) -> Result<()> {
                app.instance(42u32);
                Ok(())
            }
        }

        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_provider(AliasProvider)
            .boot()
            .await
            .unwrap();

        assert_eq!(*app.resolve::<u32>().unwrap(), 42);
    }

    #[tokio::test]
    async fn listeners_registered_while_building_survive_into_the_dispatcher() {
        struct Ping;

        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_events(|events| {
                events.listen(|_: Arc<Ping>| async { Ok(()) });
            })
            .boot()
            .await
            .unwrap();

        assert!(app.resolve::<Dispatcher>().unwrap().has_listeners::<Ping>());
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    use rainier_cache::CacheExt as _;
    use rainier_filesystem::{FilesystemExt as _, MemoryFilesystem};

    async fn app() -> Arc<Application> {
        Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_storage(Storage::new(Arc::new(MemoryFilesystem::new())))
            .boot()
            .await
            .expect("boots")
    }

    #[tokio::test]
    async fn booting_binds_a_cache_and_a_storage() {
        let app = app().await;

        assert_eq!(app.resolve::<CacheManager>().unwrap().driver(), "memory");
        assert_eq!(app.resolve::<Storage>().unwrap().driver(), "memory");
    }

    #[tokio::test]
    async fn the_default_storage_is_local_under_the_base_path() {
        // A fresh clone should have working storage without configuring one.
        let app = Rainier::new(".").without_facades().without_tracing().boot().await.unwrap();

        assert_eq!(app.resolve::<Storage>().unwrap().driver(), "local");
    }

    #[tokio::test]
    async fn the_cache_round_trips_through_the_container() {
        let app = app().await;
        let cache = app.resolve::<CacheManager>().unwrap();

        cache.put_string("k", "v", None).await.unwrap();
        assert_eq!(cache.get_string("k").await.unwrap().as_deref(), Some("v"));
    }

    #[tokio::test]
    async fn the_cache_failure_setting_reaches_a_store_the_application_built() {
        use rainier_cache::OnCacheFailure::{self, Bypass, Halt};

        async fn booted(set: Option<OnCacheFailure>, cache: CacheManager) -> OnCacheFailure {
            let app = Rainier::new(".")
                .without_facades()
                .without_tracing()
                .configure(|config| {
                    if let Some(setting) = set {
                        config.set(keys::CACHE_FAILURE_MODE, setting).unwrap();
                    }
                })
                .with_cache(cache)
                .boot()
                .await
                .unwrap();
            let cache = app.resolve::<CacheManager>().unwrap();
            cache.store().on_failure()
        }

        assert_eq!(booted(None, CacheManager::memory()).await, Bypass);
        assert_eq!(booted(Some(Halt), CacheManager::memory()).await, Halt);
        // Unset leaves the application's own choice; set overrides it.
        assert_eq!(booted(None, CacheManager::memory().on_failure(Halt)).await, Halt);
        assert_eq!(booted(Some(Bypass), CacheManager::memory().on_failure(Halt)).await, Bypass);
    }

    #[tokio::test]
    async fn storage_round_trips_through_the_container() {
        let app = app().await;
        let storage = app.resolve::<Storage>().unwrap();

        storage.put_string("uploads/a.txt", "hello").await.unwrap();
        assert_eq!(storage.get_string("uploads/a.txt").await.unwrap().as_deref(), Some("hello"));
    }

    #[tokio::test]
    async fn a_traversal_through_the_container_is_still_refused() {
        let storage = app().await.resolve::<Storage>().unwrap();
        assert!(storage.get("../../etc/passwd").await.is_err());
    }

    // --- disks from configuration -------------------------------------------

    #[tokio::test]
    async fn the_seeded_section_declares_the_disk_the_default_used_to_be() {
        // The default boot goes through the declarative path now, and has to
        // come out the other side with exactly what it came out with before.
        let app = Rainier::new(".").without_facades().without_tracing().boot().await.unwrap();
        let config = app.resolve::<Config>().unwrap();

        assert_eq!(config.string(keys::FILESYSTEM_DEFAULT).as_deref(), Some("local"));
        assert_eq!(app.resolve::<Storage>().unwrap().driver(), "local");
    }

    #[tokio::test]
    async fn declared_disks_are_reachable_by_name_after_boot() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_disks(
                rainier_filesystem::Disks::new("uploads")
                    .with("uploads", rainier_filesystem::DiskConfig::memory())
                    .with("archive", rainier_filesystem::DiskConfig::memory()),
            )
            .boot()
            .await
            .unwrap();

        let storage = app.resolve::<Storage>().unwrap();

        assert_eq!(storage.driver(), "memory");
        assert!(storage.disk("uploads").is_some());
        assert!(storage.disk("archive").is_some());
        // Still no falling back for one nobody declared.
        assert!(storage.disk("scratch").is_none());
    }

    #[tokio::test]
    async fn a_default_naming_an_undeclared_disk_stops_the_boot() {
        // The alternative is an application whose uploads all went to a
        // directory that goes away with the container, discovered later.
        let error = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_disks(
                rainier_filesystem::Disks::new("uploads")
                    .with("archive", rainier_filesystem::DiskConfig::memory()),
            )
            .boot()
            .await
            .err()
            .expect("the default is not declared");

        assert!(error.message().contains("`uploads`"), "{}", error.message());
    }

    #[tokio::test]
    async fn an_unreadable_section_stops_the_boot_rather_than_reading_as_no_disks() {
        let error = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .configure(|config| {
                config.set("filesystems.disks.uploads.driver", "s4").unwrap();
            })
            .boot()
            .await
            .err()
            .expect("`s4` is not a driver");

        assert!(error.message().contains("filesystems"), "{}", error.message());
    }

    #[tokio::test]
    async fn an_explicit_storage_still_wins_over_the_declared_disks() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_disks(
                rainier_filesystem::Disks::new("uploads")
                    .with("uploads", rainier_filesystem::DiskConfig::local("storage/app")),
            )
            .with_storage(Storage::new(Arc::new(MemoryFilesystem::new())))
            .boot()
            .await
            .unwrap();

        assert_eq!(app.resolve::<Storage>().unwrap().driver(), "memory");
    }
}

#[cfg(test)]
mod database_and_queue_tests {
    use super::*;
    use rainier_container::Container;
    use rainier_database::testing::{fake_database, MemoryConnection};
    use rainier_database::{Dialect, SqliteDatabase};

    /// The two things a queue connection needs that no configuration holds.
    ///
    /// Neither a database nor a lock store, so the drivers that need one say so
    /// by name — which is what the tests below assert.
    fn resources() -> QueueResources {
        QueueResources::new(Arc::new(JobRegistry::new()), Arc::new(Container::new()))
    }

    /// An environment that ignores the process's, so a `DATABASE_URL` exported
    /// in the shell running the suite cannot state a test's premise for it.
    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_map(pairs.iter().copied())
    }

    // --- declaring nothing --------------------------------------------------

    #[tokio::test]
    async fn declaring_nothing_opens_no_database_and_builds_no_queue() {
        // Not a degraded mode. An application with no database should not have
        // one invented for it: a seeded `sqlite::memory:` accepts every
        // statement, migrates cleanly, and answers every question about the
        // application's own data with no rows.
        let config = Config::new();

        assert!(build_databases(&env(&[]), &config).await.unwrap().is_none());
        assert!(build_queues(&env(&[]), &config, &resources()).await.unwrap().is_none());
    }

    // --- one scalar, which is what nearly every application has --------------

    #[tokio::test]
    async fn a_database_url_alone_still_opens_the_one_database() {
        let built =
            build_databases(&env(&[("DATABASE_URL", "sqlite::memory:")]), &Config::new()).await;

        if cfg!(feature = "sea-orm-executor") {
            let manager = built.expect("opens").expect("declared");

            // Reachable both ways, and the same handle either way — a second
            // pool for `sqlite::memory:` would be a second, empty database.
            assert!(manager.connection(rainier_database::Databases::DEFAULT_NAME).is_some());
            assert_eq!(manager.resolve(None).unwrap().dialect(), Dialect::Sqlite);
        } else {
            // Loud, and naming the fix. Never a substitution.
            let err = built.err().expect("no executor was compiled in");
            assert!(err.message().contains("sea-orm-executor"), "{}", err.message());
        }
    }

    #[tokio::test]
    async fn a_queue_driver_alone_still_builds_the_one_queue() {
        let manager =
            build_queues(&env(&[("QUEUE_DRIVER", "memory")]), &Config::new(), &resources())
                .await
                .unwrap()
                .expect("declared");

        // Named after its driver, and the default, and one backend under both.
        assert_eq!(manager.queue().name(), "memory");
        assert!(manager.connection("memory").is_some());
    }

    #[tokio::test]
    async fn what_a_scalar_declared_is_written_into_the_configuration() {
        // Otherwise `config.get(keys::QUEUES)` answers `None` for a queue the
        // application demonstrably has, and a config dump describes a
        // deployment that is not the one running.
        let config = Config::new();
        build_queues(&env(&[("QUEUE_DRIVER", "sync")]), &config, &resources()).await.unwrap();

        assert_eq!(config.string(keys::QUEUE_DEFAULT_CONNECTION).as_deref(), Some("sync"));
        assert_eq!(config.require(keys::QUEUES).unwrap().names().collect::<Vec<_>>(), vec!["sync"]);
    }

    #[test]
    fn each_driver_declares_a_connection_named_after_itself() {
        for (driver, settings) in [
            ("sync", &[][..]),
            ("memory", &[]),
            ("database", &[]),
            ("redis", &[]),
            ("sqs", &[("SQS_QUEUE_URL", "https://sqs.example.com/0/jobs")]),
            ("kafka", &[("KAFKA_BROKERS", "one:9092,two:9092")]),
        ] {
            let mut pairs = vec![("QUEUE_DRIVER", driver)];
            pairs.extend_from_slice(settings);

            let queues = queues_from_env(&env(&pairs)).expect(driver);

            assert_eq!(queues.default_name(), driver);
            assert_eq!(queues.get(driver).expect(driver).driver().as_str(), driver);
        }
    }

    #[test]
    fn an_sqs_connection_with_no_queue_url_names_the_variable() {
        // No fallback: an SQS queue *is* a URL, so anything guessed here is a
        // queue in somebody else's account that accepts every job and runs none.
        let err = queues_from_env(&env(&[("QUEUE_DRIVER", "sqs")])).unwrap_err();

        assert!(err.message().contains("SQS_QUEUE_URL"), "{}", err.message());
    }

    #[test]
    fn an_empty_broker_list_is_no_brokers_rather_than_one_empty_broker() {
        let queues = queues_from_env(&env(&[("QUEUE_DRIVER", "kafka"), ("KAFKA_BROKERS", " , ")]))
            .expect("declaring it is not what fails");

        let rendered = format!("{:?}", queues.get("kafka").unwrap());
        assert!(rendered.contains("brokers: []"), "{rendered}");
    }

    // --- a section, which is what the rest have ------------------------------

    #[tokio::test]
    async fn a_declared_queue_section_is_built_and_reachable_by_name() {
        let config = Config::new();
        config
            .set(
                keys::QUEUES,
                QueueConnections::new("primary")
                    .with("primary", ConnectionConfig::memory())
                    .with("bulk", ConnectionConfig::memory()),
            )
            .unwrap();

        let manager =
            build_queues(&env(&[]), &config, &resources()).await.unwrap().expect("declared");

        assert!(manager.connection("primary").is_some());
        assert!(manager.connection("bulk").is_some());
        // Still no falling back for one nobody declared.
        assert!(manager.connection("scratch").is_none());
    }

    #[cfg(feature = "sea-orm-executor")]
    #[tokio::test]
    async fn a_declared_database_section_is_opened_and_reachable_by_name() {
        let config = Config::new();
        config
            .set(
                keys::DATABASES,
                Databases::new("primary")
                    .with("primary", SqliteDatabase::in_memory())
                    .with("reporting", SqliteDatabase::in_memory()),
            )
            .unwrap();

        let manager = build_databases(&env(&[]), &config).await.unwrap().expect("declared");

        assert!(manager.connection("primary").is_some());
        assert!(manager.connection("reporting").is_some());
        assert!(manager.connection("reportng").is_none());
    }

    #[tokio::test]
    async fn a_database_default_naming_an_undeclared_connection_stops_the_boot() {
        // Checked before anything is opened, so it holds without an executor:
        // falling back would answer, from a database nobody named, in a way no
        // caller can tell from a correct answer.
        let config = Config::new();
        config
            .set(
                keys::DATABASES,
                Databases::new("primary").with("reporting", SqliteDatabase::in_memory()),
            )
            .unwrap();

        let err = build_databases(&env(&[]), &config).await.err().expect("`primary` is undeclared");

        assert!(err.message().contains("`primary`"), "{}", err.message());
        assert!(err.message().contains("`reporting`"), "{}", err.message());
    }

    #[tokio::test]
    async fn a_queue_default_naming_an_undeclared_connection_stops_the_boot() {
        let config = Config::new();
        config
            .set(
                keys::QUEUES,
                QueueConnections::new("primary").with("bulk", ConnectionConfig::memory()),
            )
            .unwrap();

        let err = build_queues(&env(&[]), &config, &resources())
            .await
            .err()
            .expect("`primary` is undeclared");

        assert!(err.message().contains("`primary`"), "{}", err.message());
        assert!(err.message().contains("`bulk`"), "{}", err.message());
    }

    // --- both, which is the one that has no safe reading ---------------------

    #[tokio::test]
    async fn a_database_url_beside_a_declared_section_is_refused_rather_than_resolved() {
        // The loudest available answer, and the reason is that every quieter
        // one is invisible: the losing declaration stays in the file being
        // read, and the query that runs against the winner answers with rows.
        let config = Config::new();
        config
            .set(
                keys::DATABASES,
                Databases::new("primary").with("primary", SqliteDatabase::in_memory()),
            )
            .unwrap();

        let err = build_databases(&env(&[("DATABASE_URL", "sqlite::memory:")]), &config)
            .await
            .err()
            .expect("two declarations of the default connection");

        assert!(err.message().contains("DATABASE_URL"), "{}", err.message());
        assert!(err.message().contains("databases"), "{}", err.message());
    }

    // --- the cache ----------------------------------------------------------

    #[tokio::test]
    async fn declaring_no_cache_anywhere_builds_none_and_the_caller_falls_back() {
        // The one path that has to stay exactly as it was: a test, or
        // single-process development, gets the in-process store and no attempt
        // to reach anything.
        let built = build_cache(&env(&[]), &Config::new(), &CacheResources::new()).await.unwrap();

        assert!(built.is_none());
    }

    #[tokio::test]
    async fn a_cache_driver_builds_the_store_it_names_rather_than_warning_about_it() {
        // The defect this closes. `CACHE_DRIVER=redis` used to produce an
        // in-process cache and a log line: locks that were not locks, and a
        // rate limit that counted to `N ×` its limit across `N` replicas.
        let config = Config::new();

        let cache =
            build_cache(&env(&[("CACHE_DRIVER", "memory")]), &config, &CacheResources::new())
                .await
                .unwrap()
                .expect("`CACHE_DRIVER` names a store");

        assert_eq!(cache.driver(), "memory");
        assert!(cache.has_store("memory"), "and it is reachable by name");
    }

    #[tokio::test]
    async fn what_was_built_is_written_back_into_the_tree() {
        // Otherwise `config.get(keys::CACHE_STORES)` answers `None` for a store
        // the application demonstrably has.
        let config = Config::new();
        build_cache(&env(&[("CACHE_DRIVER", "memory")]), &config, &CacheResources::new())
            .await
            .unwrap();

        let stores = config.require(keys::CACHE_STORES).unwrap();
        assert_eq!(stores.names().collect::<Vec<_>>(), vec!["memory"]);
    }

    #[tokio::test]
    async fn a_declared_section_is_built_as_declared() {
        let config = Config::new();
        config
            .set(
                keys::CACHE_STORES,
                CacheStores::new("scratch")
                    .with("scratch", StoreConfig::memory())
                    .with("other", StoreConfig::memory()),
            )
            .unwrap();

        let cache = build_cache(&env(&[]), &config, &CacheResources::new())
            .await
            .unwrap()
            .expect("declared");

        assert!(cache.has_store("scratch"));
        assert!(cache.has_store("other"));
    }

    #[tokio::test]
    async fn a_cache_driver_beside_a_declared_section_is_refused_rather_than_resolved() {
        let config = Config::new();
        config
            .set(
                keys::CACHE_STORES,
                CacheStores::new("scratch").with("scratch", StoreConfig::memory()),
            )
            .unwrap();

        let err = build_cache(&env(&[("CACHE_DRIVER", "memory")]), &config, &CacheResources::new())
            .await
            .err()
            .expect("two declarations of the default store");

        assert!(err.message().contains("CACHE_DRIVER"), "{}", err.message());
        assert!(err.message().contains("cache.stores"), "{}", err.message());
    }

    #[test]
    fn each_driver_reads_the_settings_beside_it() {
        for (driver, pairs) in [
            ("memory", vec![]),
            ("redis", vec![("REDIS_URL", "redis://127.0.0.1:6379/2")]),
            ("redis-cluster", vec![("REDIS_URL", "redis://10.0.0.1:6379,redis://10.0.0.2:6379")]),
            ("memcached", vec![("MEMCACHED_URL", "127.0.0.1:11211")]),
            ("dynamodb", vec![("DYNAMODB_CACHE_TABLE", "cache")]),
        ] {
            let mut pairs = pairs;
            pairs.push(("CACHE_DRIVER", driver));

            let stores = stores_from_env(&env(&pairs)).expect(driver);
            assert_eq!(stores.default_name(), driver);
            assert_eq!(stores.get(driver).unwrap().driver().as_str(), driver);
        }
    }

    #[test]
    fn a_redis_store_declared_by_env_reconnects() {
        // The incident this pins: a multiplexed connection does not re-open
        // itself, so when the Redis pods restarted underneath two running
        // applications every cache command hung to its request timeout, and
        // both stayed broken until somebody restarted them by hand.
        //
        // Timeouts are still not invented here -- those decide when an
        // application fails, and that is its own call. Reconnection decides
        // whether it recovers, and the answer without it is never.
        for (driver, pairs) in [
            ("redis", vec![("REDIS_URL", "redis://127.0.0.1:6379/2")]),
            ("redis-cluster", vec![("REDIS_URL", "redis://10.0.0.1:6379")]),
        ] {
            let mut pairs = pairs;
            pairs.push(("CACHE_DRIVER", driver));

            let stores = stores_from_env(&env(&pairs)).expect(driver);

            let reconnects = match stores.get(driver).unwrap() {
                StoreConfig::Redis(store) => store.reconnects(),
                StoreConfig::RedisCluster(store) => store.reconnects(),
                _ => panic!("{driver} declared as a redis store"),
            };

            assert!(reconnects, "`{driver}` from the env shorthand must reconnect");
        }
    }

    #[test]
    fn a_cluster_seed_list_is_one_variable_and_a_stray_comma_is_not_a_seed() {
        let stores = stores_from_env(&env(&[
            ("CACHE_DRIVER", "redis-cluster"),
            ("REDIS_URL", "redis://10.0.0.1:6379, , redis://10.0.0.2:6379,"),
        ]))
        .unwrap();

        let StoreConfig::RedisCluster(cluster) = stores.get("redis-cluster").unwrap() else {
            panic!("declared as a cluster")
        };
        assert_eq!(cluster.seed_count(), 2);
    }

    #[test]
    fn a_table_name_is_required_rather_than_guessed() {
        // A guess is somebody else's table, or one that is not there.
        let err = stores_from_env(&env(&[("CACHE_DRIVER", "dynamodb")])).unwrap_err();

        assert!(err.message().contains("DYNAMODB_CACHE_TABLE"), "{}", err.message());
    }

    #[test]
    fn the_kv_driver_says_it_cannot_come_from_the_environment() {
        // Its transport is a binding or an API client, and neither is a value a
        // variable can hold. Better than a store that builds and cannot reach
        // anything.
        let err = stores_from_env(&env(&[("CACHE_DRIVER", "kv")])).unwrap_err();

        assert!(err.message().contains("with_cache"), "{}", err.message());
    }

    #[test]
    fn a_prefix_reaches_whichever_driver_was_named() {
        // Two applications caching `user:1` on one server read each other's
        // values, and the prefix is what stops it — so it cannot be a setting
        // that only some drivers honour.
        for driver in ["memory", "redis", "memcached"] {
            let stores = stores_from_env(&env(&[
                ("CACHE_DRIVER", driver),
                ("CACHE_PREFIX", "billing"),
                ("REDIS_URL", "redis://127.0.0.1:6379/2"),
                ("MEMCACHED_URL", "127.0.0.1:11211"),
            ]))
            .expect(driver);

            assert_eq!(stores.get(driver).unwrap().prefix(), Some("billing"), "{driver}");
        }
    }

    #[tokio::test]
    async fn no_rendering_of_a_built_section_discloses_a_password() {
        // A configuration dump at boot must not put the Redis password in the
        // log of every process that started.
        let config = Config::new();
        build_cache(
            &env(&[
                ("CACHE_DRIVER", "memory"),
                ("REDIS_URL", "redis://default:hunter2@cache.internal:6379/1"),
            ]),
            &config,
            &CacheResources::new(),
        )
        .await
        .unwrap();

        let stores: CacheStores = config.require(keys::CACHE_STORES).unwrap();
        assert!(!format!("{stores:?}").contains("hunter2"), "{stores:?}");
    }

    #[tokio::test]
    async fn a_queue_driver_beside_a_declared_section_is_refused_rather_than_resolved() {
        let config = Config::new();
        config
            .set(
                keys::QUEUES,
                QueueConnections::new("primary").with("primary", ConnectionConfig::memory()),
            )
            .unwrap();

        let err = build_queues(&env(&[("QUEUE_DRIVER", "memory")]), &config, &resources())
            .await
            .err()
            .expect("two declarations of the default connection");

        assert!(err.message().contains("QUEUE_DRIVER"), "{}", err.message());
        assert!(err.message().contains("queues"), "{}", err.message());
    }

    #[tokio::test]
    async fn an_empty_scalar_is_not_a_declaration() {
        // A platform that sets the variable to nothing has not named a
        // database, and refusing the boot over it would be a conflict with
        // something that declares no connection at all.
        let config = Config::new();
        config
            .set(
                keys::DATABASES,
                Databases::new("primary").with("primary", SqliteDatabase::in_memory()),
            )
            .unwrap();

        let built = build_databases(&env(&[("DATABASE_URL", "  ")]), &config).await;

        if cfg!(feature = "sea-orm-executor") {
            assert!(built.unwrap().is_some());
        } else {
            assert!(built.unwrap_err().message().contains("sea-orm-executor"));
        }
    }

    // --- through the builder -------------------------------------------------

    #[tokio::test]
    async fn a_handed_over_database_is_bound_as_both_the_handle_and_the_manager() {
        // The single-database application, unchanged: `with_database` binds a
        // `Database`, which is what every repository and the `DB` facade take.
        let (database, _) = fake_database(MemoryConnection::new(Dialect::MySql));

        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_database(database)
            .boot()
            .await
            .unwrap();

        assert_eq!(app.resolve::<Database>().unwrap().dialect(), Dialect::MySql);
        // …and the manager over it, with no names, because there is nothing to
        // distinguish.
        assert_eq!(app.resolve::<DatabaseManager>().unwrap().connection_names().count(), 0);
    }

    #[tokio::test]
    async fn every_write_is_a_model_change_on_the_bus() {
        use rainier_database::{EntityRepository, ModelAction, ModelChanged, Repository};

        #[derive(rainier_orm::Entity, Clone, Debug)]
        #[orm(table = "posts")]
        struct Post {
            #[orm(pk)]
            id: u64,
            title: String,
        }
        impl rainier_database::Model for Post {}

        let (database, _) = fake_database(MemoryConnection::new(Dialect::Sqlite));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&heard);
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_database(database)
            .with_events(move |events| {
                events.listen(move |change: Arc<ModelChanged>| {
                    sink.lock().unwrap().push((change.model.clone(), change.action));
                    async { Ok(()) }
                });
            })
            .boot()
            .await
            .unwrap();

        // A plain repository over the bound handle: no `with_events`.
        let posts =
            EntityRepository::<Post>::new(app.resolve::<Database>().unwrap().as_ref().clone());
        posts.create(Post { id: 1, title: "Hello".into() }).await.unwrap();

        // Published, not awaited: the listener runs on its own thread.
        app.resolve::<rainier_events::Dispatcher>().unwrap().settled().await;
        assert_eq!(*heard.lock().unwrap(), [("Post".to_string(), ModelAction::Created)]);
    }

    #[tokio::test]
    async fn a_handed_over_queue_is_still_the_one_that_is_bound() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_queue(QueueManager::fake())
            .boot()
            .await
            .unwrap();

        assert!(app.resolve::<QueueManager>().unwrap().is_faking());
    }

    #[tokio::test]
    async fn declared_queues_are_reachable_by_name_after_boot() {
        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_queues(
                QueueConnections::new("primary")
                    .with("primary", ConnectionConfig::memory())
                    .with("bulk", ConnectionConfig::memory()),
            )
            .boot()
            .await
            .unwrap();

        let manager = app.resolve::<QueueManager>().unwrap();

        assert!(manager.connection("primary").is_some());
        assert!(manager.connection("bulk").is_some());
        assert!(manager.connection("scratch").is_none());
    }

    #[tokio::test]
    async fn a_declared_database_default_nobody_declared_fails_the_boot() {
        let err = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_databases(
                Databases::new("primary").with("reporting", SqliteDatabase::in_memory()),
            )
            .boot()
            .await
            .err()
            .expect("the default is not declared");

        assert!(err.message().contains("`primary`"), "{}", err.message());
    }

    #[tokio::test]
    async fn a_declared_job_registry_reaches_the_queue_the_framework_builds() {
        // Without it the framework's own queue could dispatch nothing: a job
        // travels as a name, and an empty registry maps no name back to code.
        use rainier_queue::{Job, JobContext};
        use serde::{Deserialize, Serialize};

        #[derive(Serialize, Deserialize)]
        struct Ping;

        #[async_trait::async_trait]
        impl Job for Ping {
            const NAME: &'static str = "test.bootstrap-ping";
            async fn handle(&self, _: &JobContext) -> Result<()> {
                Ok(())
            }
        }

        let app = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_jobs(JobRegistry::new().with::<Ping>())
            .with_queues(
                QueueConnections::new("primary").with("primary", ConnectionConfig::memory()),
            )
            .boot()
            .await
            .unwrap();

        let manager = app.resolve::<QueueManager>().unwrap();
        manager.dispatch(Ping).await.unwrap();

        assert_eq!(manager.connection("primary").unwrap().size("default").await.unwrap(), 1);
        assert!(app.resolve::<JobRegistry>().unwrap().names().contains(&"test.bootstrap-ping"));
    }

    #[tokio::test]
    async fn a_database_queue_connection_without_a_database_names_what_is_missing() {
        // The one resource a `queues` section cannot declare for itself, and a
        // connection that quietly became something else would accept every job.
        let err = Rainier::new(".")
            .without_facades()
            .without_tracing()
            .with_queues(
                QueueConnections::new("primary").with("primary", ConnectionConfig::database()),
            )
            .boot()
            .await
            .err()
            .expect("no database was declared");

        assert!(err.message().contains("`primary`"), "{}", err.message());
        assert!(err.message().contains("database"), "{}", err.message());
    }
}
