//! Metrics, tracing and the OpenAPI document, built from
//! [configuration](crate::keys).
//!
//! The three share a shape: **off unless configured on**, each reading one
//! section of `config/`. Nothing here decides for the application; it reads
//! what the application decided and builds it.
//!
//! ```ignore
//! // config/metrics.rs
//! config.set(keys::METRICS_ENABLED, env.bool("METRICS_ENABLED", false))?;
//! config.set(keys::METRICS_PATH, env.string("METRICS_PATH", "/metrics"))?;
//! ```
//!
//! # Why off by default
//!
//! Each costs something a request pays for — a lock and a timer, a span, a
//! document rendered at boot — and more importantly each **exposes
//! something**. A metrics endpoint tells a reader your traffic shape and every
//! route you serve; an OpenAPI document is a map of your API. Both are things
//! to turn on deliberately, on a path you have thought about.

use std::sync::Arc;

use rainier_config::{Config, Env};
use rainier_metrics::Metrics;
use rainier_openapi::{OpenApi, Rendered};
use rainier_otel::LogFormat;
use rainier_request_tagging::Trace;
use rainier_routing::CompiledRouter;
use rainier_support::Result;

use crate::keys;

/// What the configuration says about metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricsSettings {
    /// Whether to record anything at all.
    pub enabled: bool,
    /// Where the scrape endpoint lives.
    pub path: String,
}

impl MetricsSettings {
    /// Read them from `config`.
    pub fn from_config(config: &Config) -> Self {
        Self {
            enabled: config.get(keys::METRICS_ENABLED).unwrap_or(false),
            path: config.get(keys::METRICS_PATH).unwrap_or_else(|| "/metrics".to_string()),
        }
    }

    /// A registry, or `None` when metrics are off.
    ///
    /// `None` rather than a registry nobody scrapes, so
    /// [`RecordMetrics`](rainier_metrics::RecordMetrics) is not installed
    /// either — a timer on every request that nothing reads is pure cost.
    #[must_use]
    pub fn registry(&self) -> Option<Arc<Metrics>> {
        self.enabled.then(|| Arc::new(Metrics::new()))
    }
}

/// What the configuration says about tracing.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySettings {
    /// Whether to join and propagate trace context.
    pub enabled: bool,
    /// The OTLP collector, if spans should be exported.
    pub endpoint: Option<String>,
    /// What this service calls itself.
    pub service_name: String,
    /// What fraction of locally started traces to record.
    pub sample_ratio: f64,
    /// The shape of a log line.
    pub log_format: LogFormat,
    /// Whether requests are tagged and the tag carried across services,
    /// without exporting anything — request tagging. `enabled` implies it.
    pub request_tagging: bool,
    /// The header a frontend may start a trace with.
    pub request_id_header: Option<String>,
}

impl TelemetrySettings {
    /// Read them from `config`.
    pub fn from_config(config: &Config) -> Self {
        Self {
            enabled: config.get(keys::TELEMETRY_ENABLED).unwrap_or(false),
            endpoint: config.get(keys::TELEMETRY_ENDPOINT),
            service_name: config
                .get(keys::TELEMETRY_SERVICE_NAME)
                .or_else(|| config.get(keys::APP_NAME))
                .unwrap_or_else(|| "rainier".to_string()),
            sample_ratio: config.get(keys::TELEMETRY_SAMPLE_RATIO).unwrap_or(1.0),
            log_format: config.setting(keys::LOG_FORMAT).unwrap_or_default(),
            request_tagging: config.get(keys::REQUEST_TAGGING_ENABLED).unwrap_or(false),
            request_id_header: config.get(keys::REQUEST_TAGGING_HEADER),
        }
    }

    /// The middleware, or `None` when neither tracing nor request tagging is
    /// on.
    #[must_use]
    pub fn middleware(&self) -> Option<Trace> {
        (self.enabled || self.request_tagging).then(|| {
            let trace = Trace::new().sampling(self.sample_ratio > 0.0);
            match &self.request_id_header {
                Some(header) => trace.request_id_header(header.clone()),
                None => trace,
            }
        })
    }

    /// Request tagging from the environment — `REQUEST_TAGGING_ENABLED` and
    /// `REQUEST_TAGGING_HEADER` — for whatever the configuration left unset.
    #[must_use]
    pub fn with_request_tagging_env(mut self, config: &Config, env: &Env) -> Self {
        if config.get(keys::REQUEST_TAGGING_ENABLED).is_none() {
            self.request_tagging = env.bool("REQUEST_TAGGING_ENABLED", false);
        }
        if self.request_id_header.is_none() {
            self.request_id_header =
                env.get("REQUEST_TAGGING_HEADER").filter(|value| !value.trim().is_empty());
        }
        self
    }

    /// Whether spans should be exported, as opposed to only propagated.
    ///
    /// Propagating without exporting is a perfectly good configuration — the
    /// trace id reaches every log line, which is most of the value — so an
    /// endpoint is what distinguishes the two.
    #[must_use]
    pub fn exports(&self) -> bool {
        self.enabled && self.endpoint.is_some()
    }
}

/// Put [`Trace`] outermost in `global`, unless it is off or already there.
///
/// Outermost so that every log line — including the ones from middleware that
/// rejected the request — carries the trace id, and so that the outbound
/// calls and jobs a request causes inherit its trace.
pub fn install_trace_middleware(
    global: &mut Vec<Arc<dyn rainier_middleware::Middleware>>,
    settings: &TelemetrySettings,
) {
    let Some(trace) = settings.middleware() else { return };

    // By its label: an application that registered its own `Trace` — with its
    // own sampling or header choices — keeps exactly that one.
    if global.iter().any(|stage| stage.name() == "Trace") {
        return;
    }

    global.insert(0, Arc::new(trace));
}

/// A layer of the framework's subscriber, boxed so layers of different types
/// sit in one list.
pub type SubscriberLayer =
    Box<dyn tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync>;

impl TelemetrySettings {
    /// Install a global subscriber in this format.
    ///
    /// Returns whether it installed one. `false` means a subscriber was
    /// already set — by the application, or by an earlier boot in the same
    /// test binary — and that one is left alone, because replacing somebody
    /// else's logging configuration is worse than not installing yours.
    ///
    /// `filter` is an `EnvFilter` directive, usually `RUST_LOG`. One that does
    /// not parse falls back to `info` rather than refusing to log at all.
    #[allow(clippy::must_use_candidate, reason = "called for its effect; the answer is optional")]
    pub fn install_logging(&self, environment: &str, filter: &str) -> bool {
        self.install_logging_with(environment, filter, Vec::new())
    }

    /// [`install_logging`](Self::install_logging), with `unfiltered` layers
    /// beside the log lines — layers that must see every span whatever
    /// `RUST_LOG` says, such as Lookout's recorder.
    #[allow(clippy::must_use_candidate, reason = "called for its effect; the answer is optional")]
    pub fn install_logging_with(
        &self,
        environment: &str,
        filter: &str,
        unfiltered: Vec<SubscriberLayer>,
    ) -> bool {
        use tracing_subscriber::util::SubscriberInitExt as _;

        if tracing::dispatcher::has_been_set() {
            return false;
        }
        self.subscriber(environment, filter, None, unfiltered).try_init().is_ok()
    }

    /// The subscriber the framework installs, without installing it.
    ///
    /// Three kinds of layer over one registry:
    ///
    /// - **the log lines**, in [`log_format`](Self::log_format), behind
    ///   `filter`;
    /// - **the exporter**, when one is given, behind its own copy of
    ///   `filter` — `RUST_LOG=warn` has always meant "and export no `info`
    ///   spans", and it still does;
    /// - **`unfiltered`**, which see everything.
    ///
    /// The filter is a *per-layer* filter rather than one over the whole
    /// subscriber. A global `EnvFilter` decides for every layer at once, so
    /// with `RUST_LOG=warn` the `info`-level `db.query` and request spans
    /// would never be created at all, and a recorder beside the log lines
    /// would see nothing. Per layer, the log lines are exactly what they
    /// were, and a span nobody but the recorder wants is created for the
    /// recorder alone. With no unfiltered layer, a callsite every filter
    /// rejects is still disabled outright, so the default build pays nothing
    /// for the change.
    #[must_use]
    pub fn subscriber(
        &self,
        environment: &str,
        filter: &str,
        exporter: Option<SubscriberLayer>,
        unfiltered: Vec<SubscriberLayer>,
    ) -> impl tracing::Subscriber + Send + Sync + 'static {
        use tracing_subscriber::layer::SubscriberExt as _;
        use tracing_subscriber::{fmt, EnvFilter, Layer};

        let parse =
            || EnvFilter::try_new(filter).unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));

        let lines: SubscriberLayer = match self.log_format.resolve(environment) {
            // `flatten_event` puts the message and its fields at the top
            // level, where every aggregator's default parser looks for them;
            // nested under `fields` they are one query deeper forever.
            LogFormat::Json => fmt::layer()
                .json()
                .flatten_event(true)
                .with_current_span(true)
                .with_filter(parse())
                .boxed(),
            LogFormat::Compact => fmt::layer().compact().with_filter(parse()).boxed(),
            // `Auto` cannot reach here — `resolve` has answered it.
            LogFormat::Pretty | LogFormat::Auto => fmt::layer().with_filter(parse()).boxed(),
        };

        let mut layers = vec![lines];
        if let Some(exporter) = exporter {
            layers.push(exporter.with_filter(parse()).boxed());
        }
        layers.extend(unfiltered);

        tracing_subscriber::registry().with(layers)
    }
}

/// What to log when `RUST_LOG` is unset or unparseable.
const DEFAULT_LOG_FILTER: &str = "info";

/// What the configuration says about the OpenAPI document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiSettings {
    /// Whether to serve it.
    pub enabled: bool,
    /// Where.
    pub path: String,
    /// The document's title.
    pub title: String,
    /// The API's version.
    pub version: String,
    /// The base URL to advertise, if any.
    pub server: Option<String>,
}

impl OpenApiSettings {
    /// Read them from `config`.
    pub fn from_config(config: &Config) -> Self {
        Self {
            enabled: config.get(keys::OPENAPI_ENABLED).unwrap_or(false),
            path: config.get(keys::OPENAPI_PATH).unwrap_or_else(|| "/openapi.json".to_string()),
            title: config
                .get(keys::OPENAPI_TITLE)
                .or_else(|| config.get(keys::APP_NAME))
                .unwrap_or_else(|| "API".to_string()),
            version: config.get(keys::OPENAPI_VERSION).unwrap_or_else(|| "1.0.0".to_string()),
            server: config.get(keys::OPENAPI_SERVER),
        }
    }

    /// Apply the configured title, version and server to `document`.
    ///
    /// The application declares the endpoints; the configuration decides what
    /// the document calls itself, because a title and a version are deployment
    /// facts rather than code.
    #[must_use]
    pub fn apply(&self, document: OpenApi) -> OpenApi {
        let document = document.titled(&self.title, &self.version);

        match &self.server {
            Some(url) => document.server(url),
            None => document,
        }
    }

    /// Render it against `router`, or `None` when it is off.
    #[must_use]
    pub fn render(&self, document: OpenApi, router: &CompiledRouter) -> Option<Arc<Rendered>> {
        self.enabled.then(|| Arc::new(Rendered::new(&self.apply(document), router)))
    }
}

/// `GET /metrics` — the scrape endpoint, reading the bound registry.
///
/// The crate-level [`rainier_metrics::endpoint`] takes the registry off the
/// request; this one resolves it from the container, which is what an
/// application wants because that is where boot put it.
#[allow(clippy::unused_async, reason = "a route handler is async")]
pub async fn metrics_endpoint(_request: rainier_routing::Req) -> rainier_http::Response {
    let Ok(metrics) = rainier_container::facade_application().resolve::<Metrics>() else {
        return rainier_http::Response::new(rainier_http::StatusCode::NOT_FOUND);
    };

    rainier_http::Response::ok(metrics.render())
        .with_header("content-type", "text/plain; version=0.0.4; charset=utf-8")
}

/// `GET /openapi.json` — the document, reading what boot rendered.
///
/// A `404` when nothing is bound, so an application with the feature off looks
/// like one that has no such endpoint rather than one serving an empty
/// document a client would try to use.
#[allow(clippy::unused_async, reason = "a route handler is async")]
pub async fn openapi_endpoint(_request: rainier_routing::Req) -> rainier_http::Response {
    let Ok(document) = rainier_container::facade_application().resolve::<Rendered>() else {
        return rainier_http::Response::new(rainier_http::StatusCode::NOT_FOUND);
    };

    rainier_http::Response::ok(document.json().to_string())
        .with_header("content-type", "application/json; charset=utf-8")
}

/// Read all three, for a boot that wants to report what it turned on.
pub fn settings(config: &Config) -> Result<(MetricsSettings, TelemetrySettings, OpenApiSettings)> {
    Ok((
        MetricsSettings::from_config(config),
        TelemetrySettings::from_config(config),
        OpenApiSettings::from_config(config),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::new()
    }

    #[test]
    fn request_tagging_stands_on_its_own_without_opentelemetry() {
        let env = Env::from_map(
            [("REQUEST_TAGGING_ENABLED", "true"), ("REQUEST_TAGGING_HEADER", "x-request-id")]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string())),
        )
        .isolated();
        let settings =
            TelemetrySettings::from_config(&config()).with_request_tagging_env(&config(), &env);
        assert!(!settings.enabled && !settings.exports(), "no OpenTelemetry");

        let mut global: Vec<Arc<dyn rainier_middleware::Middleware>> = Vec::new();
        install_trace_middleware(&mut global, &settings);
        assert_eq!(global.len(), 1);
        assert_eq!(global[0].name(), "Trace");

        let mut off = Vec::new();
        install_trace_middleware(&mut off, &TelemetrySettings::from_config(&config()));
        assert!(off.is_empty(), "off unless asked for");
    }

    #[test]
    fn everything_is_off_when_nothing_is_configured() {
        // The default an application gets by not having thought about it.
        let config = config();

        assert!(!MetricsSettings::from_config(&config).enabled);
        assert!(!TelemetrySettings::from_config(&config).enabled);
        assert!(!OpenApiSettings::from_config(&config).enabled);
    }

    #[test]
    fn metrics_off_means_no_registry_and_so_no_timer() {
        let settings = MetricsSettings::from_config(&config());
        assert!(settings.registry().is_none());

        let config = config();
        config.set(keys::METRICS_ENABLED, true).unwrap();
        assert!(MetricsSettings::from_config(&config).registry().is_some());
    }

    #[test]
    fn the_paths_have_defaults_worth_having() {
        assert_eq!(MetricsSettings::from_config(&config()).path, "/metrics");
        assert_eq!(OpenApiSettings::from_config(&config()).path, "/openapi.json");
    }

    #[test]
    fn a_configured_path_wins() {
        let config = config();
        config.set(keys::METRICS_PATH, "/internal/metrics".to_string()).unwrap();

        assert_eq!(MetricsSettings::from_config(&config).path, "/internal/metrics");
    }

    #[test]
    fn tracing_can_propagate_without_exporting() {
        // The configuration worth having by default: trace ids on every log
        // line, and no collector to run.
        let config = config();
        config.set(keys::TELEMETRY_ENABLED, true).unwrap();

        let settings = TelemetrySettings::from_config(&config);

        assert!(settings.enabled);
        assert!(!settings.exports(), "no endpoint, so nothing is sent");
        assert!(settings.middleware().is_some());
    }

    #[test]
    fn an_endpoint_turns_exporting_on() {
        let config = config();
        config.set(keys::TELEMETRY_ENABLED, true).unwrap();
        config.set(keys::TELEMETRY_ENDPOINT, "http://localhost:4317".to_string()).unwrap();

        assert!(TelemetrySettings::from_config(&config).exports());
    }

    #[test]
    fn an_endpoint_alone_does_nothing_while_telemetry_is_off() {
        // Otherwise setting a collector's address in an env file would turn
        // tracing on for a deployment that never asked.
        let config = config();
        config.set(keys::TELEMETRY_ENDPOINT, "http://localhost:4317".to_string()).unwrap();

        let settings = TelemetrySettings::from_config(&config);
        assert!(!settings.exports());
        assert!(settings.middleware().is_none());
    }

    #[test]
    fn the_service_name_falls_back_to_the_application_name() {
        let config = config();
        config.set(keys::APP_NAME, "Rainier Sample".to_string()).unwrap();

        assert_eq!(TelemetrySettings::from_config(&config).service_name, "Rainier Sample");

        config.set(keys::TELEMETRY_SERVICE_NAME, "api".to_string()).unwrap();
        assert_eq!(TelemetrySettings::from_config(&config).service_name, "api");
    }

    #[test]
    fn the_document_title_falls_back_to_the_application_name() {
        let config = config();
        config.set(keys::APP_NAME, "Rainier Sample".to_string()).unwrap();

        assert_eq!(OpenApiSettings::from_config(&config).title, "Rainier Sample");
    }

    #[test]
    fn the_log_format_defaults_to_auto_and_follows_the_environment() {
        let config = Config::new();
        assert_eq!(TelemetrySettings::from_config(&config).log_format, LogFormat::Auto);

        // Which is what makes it useful: nothing to set, and production still
        // gets machine-readable lines.
        assert_eq!(LogFormat::Auto.resolve("production"), LogFormat::Json);
    }

    #[test]
    fn the_log_format_is_read_from_configuration() {
        let config = Config::new();
        config.set(keys::LOG_FORMAT.path(), "compact").unwrap();

        assert_eq!(TelemetrySettings::from_config(&config).log_format, LogFormat::Compact);
    }

    #[test]
    fn a_log_format_nobody_can_spell_falls_back_rather_than_silencing_the_logs() {
        // `LOG_FORMAT=jsonn` in the environment is refused at boot, where the
        // error can be read. A tree built by hand cannot be, so this reader
        // falls back — logging is the thing that would report the problem, and
        // must not be the thing that breaks over it.
        let config = Config::new();
        config.set(keys::LOG_FORMAT.path(), "jsonn").unwrap();

        assert_eq!(TelemetrySettings::from_config(&config).log_format, LogFormat::Auto);
    }
}
