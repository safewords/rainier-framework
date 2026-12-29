//! The HTTP [`Kernel`] — global middleware, dispatch, error rendering and
//! exception reporting.
//!
//! The kernel is where the global middleware stack lives and
//! where an exception becomes a response. It is one seam: everything
//! between "a request exists" and "a response exists", with the transport on
//! one side and the router on the other.
//!
//! A failure is handled twice, for two audiences. The [`ExceptionRenderer`]
//! decides what the *client* sees. A [`Reporter`], when one is set with
//! [`Kernel::with_reporter`], decides whether *operators* hear about it: the
//! kernel hands it every error response and every caught panic, and the
//! reporter puts each on the event bus as an [`HttpRequestFailed`] (and an
//! [`ExceptionReported`](rainier_events::ExceptionReported)). Everything is
//! reported by default, client errors included; the reporter's
//! [`dont_report`](Reporter::dont_report) and [`ignore`](Reporter::ignore)
//! are the only filters.

use std::sync::Arc;

use rainier_events::report::HttpRequestFailed;
use rainier_events::{Dispatcher, Exception, Failure, Reporter, UnitKind};
use rainier_http::{http, OriginalError, RenderedError, Request, Response, StatusCode};
use rainier_middleware::{Destination, Middleware, MiddlewareRegistry, Pipeline, ReadyPipeline};
use rainier_routing::{CompiledRouter, MatchedRoute};
use rainier_support::{BoxedFuture, Error, Result};

/// Turns an error into the response a client sees.
///
/// A port, because the right answer differs per application: an API returns
/// JSON, a monolith returns a styled error page, and both want to decide for
/// themselves what a 500 discloses.
pub trait ExceptionRenderer: Send + Sync + 'static {
    /// Render `error` for `request`.
    fn render(&self, request: &Request, error: &RenderedError, debug: bool) -> Response;
}

/// The renderer Rainier ships: JSON for API clients, a plain HTML page for
/// browsers.
#[derive(Debug, Default)]
pub struct DefaultExceptionRenderer;

impl ExceptionRenderer for DefaultExceptionRenderer {
    fn render(&self, request: &Request, error: &RenderedError, debug: bool) -> Response {
        let status =
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);

        // A 5xx message routinely contains a connection string, a file path or
        // a query. Outside debug mode the client gets a generic sentence and
        // the real one goes to the log.
        let message = if error.disclosable || debug {
            error.message.clone()
        } else {
            "Server Error".to_string()
        };

        if request.expects_json() {
            let mut payload = serde_json::Map::new();
            payload.insert("message".into(), serde_json::Value::String(message));
            if let Some(details) = &error.details {
                payload.insert("errors".into(), details.clone());
            }
            return Response::json(&serde_json::Value::Object(payload)).with_status(status);
        }

        let reason = status.canonical_reason().unwrap_or("Error");
        let body = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\">\
             <title>{status} {reason}</title></head>\
             <body style=\"font-family:system-ui,sans-serif;margin:4rem auto;max-width:40rem\">\
             <h1>{status} {reason}</h1><p>{}</p></body></html>",
            rainier_view_escape(&message)
        );
        Response::html(body).with_status(status)
    }
}

/// Escape the characters that could break out of the error page's markup.
///
/// A local copy rather than a dependency on the view crate: the kernel must be
/// able to render an error even in an application that has no view layer.
fn rainier_view_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Dispatches into the compiled router. The pipeline's terminus.
struct RouterDestination(Arc<CompiledRouter>);

impl Destination for RouterDestination {
    fn call(&self, request: Request) -> BoxedFuture<Response> {
        let router = Arc::clone(&self.0);
        Box::pin(async move { router.dispatch(request).await })
    }
}

/// Marks a response the kernel rendered from a caught panic, which it has
/// already reported — so [`Kernel::handle_request`] does not report it a
/// second time should a custom renderer have attached a [`RenderedError`].
#[derive(Debug, Clone, Copy)]
struct PanicReported;

/// The HTTP kernel.
///
/// Runs the global middleware and the router, catches panics, renders errors
/// through its [`ExceptionRenderer`], and — with a [`Reporter`] set — reports
/// them.
pub struct Kernel {
    pipeline: ReadyPipeline,
    renderer: Arc<dyn ExceptionRenderer>,
    reporter: Option<Reporter>,
    /// The bus each request's unit of work publishes on.
    events: Option<Arc<Dispatcher>>,
    debug: bool,
}

impl Kernel {
    /// A kernel serving `router`, with no global middleware.
    #[must_use]
    pub fn new(router: CompiledRouter) -> Self {
        Self::with_middleware(router, Vec::new())
    }

    /// A kernel serving `router` behind `global` middleware, outermost first.
    #[must_use]
    pub fn with_middleware(router: CompiledRouter, global: Vec<Arc<dyn Middleware>>) -> Self {
        Self::from_shared(Arc::new(router), global)
    }

    /// A kernel over a router that is already shared.
    ///
    /// `CompiledRouter` is not `Clone` — it owns each route's pipeline — so
    /// this is how the kernel and the container hold the *same* table rather
    /// than the application compiling it twice.
    #[must_use]
    pub fn from_shared(router: Arc<CompiledRouter>, global: Vec<Arc<dyn Middleware>>) -> Self {
        let destination: Arc<dyn Destination> = Arc::new(RouterDestination(router));
        Self {
            pipeline: Pipeline::new().through_all(global).then_arc(destination),
            renderer: Arc::new(DefaultExceptionRenderer),
            reporter: None,
            events: None,
            debug: false,
        }
    }

    /// A kernel taking its global middleware from a registry.
    ///
    /// Fallible because a global stage may be
    /// [resolved from the container](rainier_middleware::MiddlewareStack::resolved),
    /// and middleware that runs on every request is not something to carry on
    /// without.
    pub fn from_registry(
        router: CompiledRouter,
        registry: &MiddlewareRegistry,
        container: &rainier_container::Container,
    ) -> rainier_support::Result<Self> {
        Ok(Self::with_middleware(router, registry.global_stack(container)?))
    }

    /// Render errors with `renderer`.
    #[must_use]
    pub fn with_renderer(mut self, renderer: Arc<dyn ExceptionRenderer>) -> Self {
        self.renderer = renderer;
        self
    }

    /// Report failures through `reporter`.
    ///
    /// Every error response [`handle_request`](Self::handle_request) sees and
    /// every panic [`handle`](Self::handle) catches is offered to the
    /// reporter as an [`HttpRequestFailed`] naming the method, the path (never
    /// the query string) and the matched route's pattern. Everything is
    /// reported by default — a `404` included — unless the reporter was told
    /// to [`dont_report`](Reporter::dont_report) that kind; a listener that
    /// fails never changes the response.
    ///
    /// Without one, failures go to the process-wide reporter
    /// ([`rainier_events::report::install`]), if one is installed — and are
    /// only logged otherwise.
    #[must_use]
    pub fn with_reporter(mut self, reporter: Reporter) -> Self {
        self.reporter = Some(reporter);
        self
    }

    /// Open each request's unit of work on `events`, the application's
    /// dispatcher: what the request's activities — [`RequestHandled`]
    /// included — are published on, and where
    /// [`UnitCompleted`](rainier_events::UnitCompleted) follows.
    ///
    /// Without one, a request's unit publishes on the process-wide bus
    /// ([`rainier_events::install`]), when one is installed.
    ///
    /// [`RequestHandled`]: crate::events::RequestHandled
    #[must_use]
    pub fn with_events(mut self, events: Arc<Dispatcher>) -> Self {
        self.events = Some(events);
        self
    }

    /// The reporter failures are reported through, if one is set.
    #[must_use]
    pub fn reporter(&self) -> Option<&Reporter> {
        self.reporter.as_ref()
    }

    /// Disclose internal error messages and panic details to the client.
    ///
    /// Never in production: the messages this reveals are exactly the ones an
    /// attacker would like to read.
    #[must_use]
    pub fn with_debug(mut self, debug: bool) -> Self {
        self.debug = debug;
        self
    }

    /// Whether debug mode is on.
    #[must_use]
    pub fn is_debug(&self) -> bool {
        self.debug
    }

    /// Handle one request.
    ///
    /// A panic in a handler is caught here and becomes a `500`. One request
    /// bringing down the process — or, worse, poisoning a shared lock and
    /// taking every later request with it — is not an acceptable failure mode
    /// for a web framework.
    ///
    /// The panic is reported here, with a [reporter](Self::with_reporter) set.
    /// A returned error is not: that is reported by
    /// [`handle_request`](Self::handle_request), which the server calls.
    pub async fn handle(&self, request: Request) -> Response {
        #[cfg(feature = "telemetry")]
        {
            let span = server_span(&request);
            let response =
                tracing::Instrument::instrument(self.handle_untraced(request), span.clone()).await;
            record_status(&span, response.status().as_u16());
            response
        }

        #[cfg(not(feature = "telemetry"))]
        self.handle_untraced(request).await
    }

    async fn handle_untraced(&self, request: Request) -> Response {
        let expects_json = request.expects_json();
        let method = request.method().as_str().to_string();
        let path = request.path().to_string();

        let outcome = std::panic::AssertUnwindSafe(self.pipeline.run(request));
        let response = match futures_catch_unwind(outcome).await {
            Ok(response) => response,
            Err(panic) => {
                let detail = panic_message(&panic);
                tracing::error!(path = %path, panic = %detail, "a handler panicked");

                // Taken from the thread-local a panic hook filled in at the
                // `panic!` site. `catch_unwind` gives us the payload and
                // nothing else — by the time we are here the stack has
                // already unwound, so without the hook this is `None` and
                // the error page shows a panic with no stack.
                //
                // Same thread: `catch_unwind` returns on the thread that
                // panicked. See `rainier_support::panic_backtrace`.
                //
                // Taken once — taking clears it — and shared by the report and
                // the rendered error.
                let backtrace =
                    rainier_support::panic_backtrace::take_panic_backtrace().map(|b| b.to_string());

                // The route is unknown: the router's `MatchedRoute` would have
                // ridden out on the response, and there is no response.
                self.report(
                    Exception::panic(detail.clone(), backtrace.clone()),
                    method,
                    path,
                    None,
                )
                .await;

                let error = RenderedError {
                    status: 500,
                    message: if self.debug {
                        format!("panic: {detail}")
                    } else {
                        "Server Error".to_string()
                    },
                    details: None,
                    disclosable: false,
                    kind: Some("Panic".to_string()),
                    backtrace,
                };
                // The request was consumed by the pipeline, so render against
                // a stand-in that preserves only what the renderer needs.
                let stand_in = if expects_json {
                    Request::builder().header("accept", "application/json").build()
                } else {
                    Request::builder().build()
                };
                let mut rendered = self.renderer.render(&stand_in, &error, self.debug);
                rendered.extensions_mut().insert(PanicReported);
                return rendered;
            }
        };

        response
    }

    /// Handle a request, re-rendering framework errors through the renderer.
    ///
    /// Split from [`handle`](Self::handle) because the re-render needs the
    /// request, which the pipeline consumed. The server calls this one.
    ///
    /// Every error response is offered to the [reporter](Self::with_reporter)
    /// here — whether or not its message is disclosable, since which errors
    /// are worth reporting is the reporter's policy, not the renderer's.
    pub async fn handle_request(&self, request: Request) -> Response {
        // The request's unit of work: what everything published while it is
        // handled — by middleware, the handler, deferred work — names as its
        // request. Its trace is known now when a caller sent one; otherwise
        // the `Trace` middleware records the one it starts.
        let path = request.path().to_string();
        let unit = crate::events::open_unit(
            self.events.as_ref(),
            UnitKind::Request,
            None,
            Some(path.clone()),
        );
        let Some(unit) = unit else { return self.handle_published(request, path).await };
        if let Some(traceparent) =
            request.header("traceparent").filter(|h| crate::events::is_traceparent(h))
        {
            unit.set_trace(None, Some(traceparent));
        }
        unit.scope(self.handle_published(request, path)).await
    }

    /// [`handle_request`](Self::handle_request) inside the request's unit,
    /// publishing [`RequestHandled`](crate::events::RequestHandled) when the
    /// response is ready.
    async fn handle_published(&self, request: Request, path: String) -> Response {
        let started = std::time::Instant::now();
        // Gathered only for a listener: nothing is copied for nobody.
        let user_agent =
            rainier_events::activity::has_activity_subscribers::<crate::events::RequestHandled>()
                .then(|| request.header("user-agent").map(str::to_string))
                .flatten();
        let method = request.method().as_str().to_string();
        let response = self.handle_rendered(request, &method, &path).await;

        rainier_events::activity::publish_activity_with(|| {
            let matched = response.extensions().get::<MatchedRoute>();
            crate::events::RequestHandled {
                method,
                path,
                route: matched.map(|m| m.uri.clone()),
                route_name: matched.and_then(|m| m.name.clone()),
                status: response.status().as_u16(),
                user_agent,
                trace_id: rainier_events::Context::current_unit()
                    .and_then(|unit| unit.trace_id().map(str::to_string)),
                duration: started.elapsed(),
            }
        });
        response
    }

    async fn handle_rendered(&self, request: Request, method: &str, path: &str) -> Response {
        // Snapshot what the renderer and the reporter need before the
        // pipeline takes the request.
        let expects_json = request.expects_json();
        let response = self.handle(request).await;

        let Some(error) = response.extensions().get::<RenderedError>().cloned() else {
            return response;
        };

        // `handle` already reported a panic.
        if response.extensions().get::<PanicReported>().is_none() {
            let exception = match response.extensions().get::<OriginalError>() {
                Some(OriginalError(original)) => Exception::from_shared(Arc::clone(original)),
                None => exception_from_rendered(&error),
            };
            let route =
                response.extensions().get::<MatchedRoute>().map(|matched| matched.uri.clone());
            self.report(exception, method.to_string(), path.to_string(), route).await;
        }

        if error.disclosable && expects_json {
            // Already JSON, already safe to show: nothing to re-render.
            return response;
        }

        let stand_in = if expects_json {
            Request::builder().header("accept", "application/json").build()
        } else {
            Request::builder().build()
        };

        if !error.disclosable {
            tracing::error!(status = error.status, error = %error.message, "server error");
        }

        let mut rendered = self.renderer.render(&stand_in, &error, self.debug);
        // The route rides on, for what reads it after the kernel — the
        // request's `RequestHandled`.
        if let Some(matched) = response.extensions().get::<MatchedRoute>() {
            if rendered.extensions().get::<MatchedRoute>().is_none() {
                rendered.extensions_mut().insert(matched.clone());
            }
        }
        carry_over_headers(&response, rendered)
    }

    /// Offer a failed request to the reporter.
    async fn report(
        &self,
        exception: Exception,
        method: String,
        path: String,
        route: Option<String>,
    ) {
        self.report_failure(HttpRequestFailed::new(exception, method, path, route)).await;
    }

    /// Report any failure through the kernel's reporter, or the process-wide
    /// one when the kernel has none. The server reports through this too —
    /// accept failures, unreadable bodies — so they reach the same bus.
    pub(crate) async fn report_failure(&self, failure: impl Into<Failure>) {
        match &self.reporter {
            Some(reporter) => {
                reporter.report(failure).await;
            }
            None => {
                rainier_events::report::report(failure).await;
            }
        }
    }
}

/// An [`Exception`] from the rendering snapshot alone, for an error response
/// that carries no [`OriginalError`] — one a handler built by hand.
///
/// The kind is lost: [`RenderedError::kind`] is a display label, not
/// something to parse back, so [`Reporter::dont_report`] cannot filter it
/// (a [`Reporter::ignore`] of the whole kind still can).
fn exception_from_rendered(error: &RenderedError) -> Exception {
    Exception {
        kind: None,
        status: error.status,
        message: error.message.clone(),
        details: error.details.clone(),
        sources: Vec::new(),
        backtrace: error.backtrace.clone(),
        panic: false,
        error: None,
    }
}

/// The span every request is handled inside, with the `telemetry` feature.
///
/// Named and attributed after the OpenTelemetry HTTP server conventions.
/// `http.route` and the span's display name are left empty here and filled in
/// by the router once it has matched — the **pattern**, `/posts/{post}`, never
/// the path, because a span name is a dimension and `/posts/1` … `/posts/9999`
/// would be ten thousand of them.
///
/// `url.path` is recorded; the query string is not. A query is where a client
/// puts a token, an email address or a search somebody would rather keep.
#[cfg(feature = "telemetry")]
fn server_span(request: &Request) -> tracing::Span {
    use tracing::field::Empty;

    let method = request.method().as_str().to_string();
    let span = rainier_support::span!(
        "http.server.request",
        otel.name = %method,
        otel.kind = "server",
        http.request.method = %method,
        url.path = %request.path(),
        url.scheme = "http",
        user_agent.original = request.header("user-agent").unwrap_or_default(),
        http.route = Empty,
        rainier.route.name = Empty,
        http.response.status_code = Empty,
        trace_id = Empty,
    );

    // Before the span is first entered: OpenTelemetry fixes a span's parent
    // when it starts, and an incoming `traceparent` is that parent.
    if let Some(traceparent) = request.header("traceparent") {
        rainier_otel::adopt(&span, traceparent);
    }

    span
}

/// The status, and the error marker for a 5xx.
///
/// A 4xx is the client's mistake and leaves the server span unmarked, which is
/// the convention: an error rate full of 404s from scanners is an error rate
/// nobody looks at.
#[cfg(feature = "telemetry")]
fn record_status(span: &tracing::Span, status: u16) {
    span.record("http.response.status_code", status);
    if status >= 500 {
        span.record("otel.status_code", "ERROR");
        span.record("error.type", status.to_string().as_str());
    }
}

/// Copy headers from the original error response onto the re-rendered one,
/// without overwriting anything the renderer set.
///
/// Re-rendering replaces the whole response, and some headers are part of the
/// error's *meaning* rather than its body: a `405` is required to carry
/// `Allow`, and a throttled `429` is useless without `Retry-After`. Dropping
/// them would turn a correct response into a subtly broken one.
fn carry_over_headers(original: &Response, mut rendered: Response) -> Response {
    for (name, value) in original.headers() {
        // The renderer decides the body, so it decides these.
        if name == http::header::CONTENT_TYPE || name == http::header::CONTENT_LENGTH {
            continue;
        }
        if rendered.headers().contains_key(name) {
            continue;
        }
        rendered.headers_mut().append(name.clone(), value.clone());
    }
    rendered
}

impl std::fmt::Debug for Kernel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kernel")
            .field("middleware", &self.pipeline.stage_names())
            .field("reporter", &self.reporter)
            .field("debug", &self.debug)
            .finish_non_exhaustive()
    }
}

/// `catch_unwind` for a future.
///
/// `std::panic::catch_unwind` wraps a closure, not a future, so a panic after
/// the first `await` would escape it. Polling inside the guard is what makes
/// the whole future covered.
async fn futures_catch_unwind<F>(
    future: F,
) -> std::result::Result<F::Output, Box<dyn std::any::Any + Send>>
where
    F: std::future::Future,
{
    use std::pin::pin;
    use std::task::Poll;

    let mut future = pin!(future);
    std::future::poll_fn(move |context| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            future.as_mut().poll(context)
        })) {
            Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(panic) => Poll::Ready(Err(panic)),
        }
    })
    .await
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        return (*message).to_string();
    }
    if let Some(message) = panic.downcast_ref::<String>() {
        return message.clone();
    }
    "a handler panicked".to_string()
}

/// Read a request body into memory, refusing anything over `limit`.
///
/// The limit is the only thing standing between the server and a client that
/// streams gigabytes at it, because request bodies are buffered (see
/// [`rainier_http::body`]).
///
/// A declared `Content-Length` over the cap is rejected before any read. A
/// chunked body has no trustworthy length, so the read itself stops at
/// `limit` instead of buffering the stream and checking afterwards.
pub async fn read_body<B>(body: B, limit: usize) -> Result<bytes::Bytes>
where
    B: hyper::body::Body,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    use http_body_util::BodyExt;

    let hint = body.size_hint();
    if hint.lower() > limit as u64 {
        return Err(Error::new(
            rainier_support::ErrorKind::PayloadTooLarge,
            format!("the request body exceeds the {limit}-byte limit"),
        ));
    }

    let collected = http_body_util::Limited::new(body, limit).collect().await.map_err(|e| {
        if e.downcast_ref::<http_body_util::LengthLimitError>().is_some() {
            Error::new(
                rainier_support::ErrorKind::PayloadTooLarge,
                format!("the request body exceeds the {limit}-byte limit"),
            )
        } else {
            Error::bad_request(format!("could not read the request body: {e}"))
        }
    })?;
    Ok(collected.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rainier_http::Method;
    use rainier_middleware::Next;
    use rainier_routing::Router;

    async fn body_of(response: Response) -> String {
        String::from_utf8(response.into_http().into_body().collect().await.unwrap().to_vec())
            .unwrap()
    }

    fn kernel_for(router: Router) -> Kernel {
        Kernel::new(router.compile(&rainier_container::Container::new()).expect("compiles"))
    }

    fn get(uri: &str) -> Request {
        Request::builder().method(Method::GET).uri(uri).build()
    }

    fn api_get(uri: &str) -> Request {
        Request::builder().method(Method::GET).uri(uri).header("accept", "application/json").build()
    }

    #[cfg(feature = "telemetry")]
    #[tokio::test]
    async fn every_request_is_a_server_span_named_by_its_route_pattern() {
        use rainier_support::telemetry::testing::Recorder;

        let mut router = Router::new();
        router.get("/posts/{post}", || async { "post" }).name("posts.show");
        router.get("/boom", || async {
            Err::<Response, _>(rainier_support::Error::internal("db password is hunter2"))
        });
        let kernel = kernel_for(router);

        let recorder = Recorder::new();
        let _guard = recorder.install();
        kernel.handle(get("/posts/42?token=secret")).await;
        kernel.handle(get("/boom")).await;

        let spans = recorder.named("http.server.request");
        let ok = &spans[0];
        assert_eq!(ok.field("otel.kind"), Some("server"));
        assert_eq!(ok.field("http.request.method"), Some("GET"));
        assert_eq!(ok.field("http.route"), Some("/posts/{post}"));
        assert_eq!(ok.field("otel.name"), Some("GET /posts/{post}"));
        assert_eq!(ok.field("rainier.route.name"), Some("posts.show"));
        assert_eq!(ok.field("url.path"), Some("/posts/42"));
        assert_eq!(ok.field("http.response.status_code"), Some("200"));
        assert_eq!(ok.field("otel.status_code"), None);

        let failed = &spans[1];
        assert_eq!(failed.field("http.response.status_code"), Some("500"));
        assert_eq!(failed.field("otel.status_code"), Some("ERROR"));
        assert_eq!(failed.field("error.type"), Some("500"));

        let everything = recorder.everything();
        assert!(!everything.contains("token=secret"), "the query string is not recorded");
        assert!(!everything.contains("hunter2"), "nor an error's message");
    }

    #[tokio::test]
    async fn dispatches_to_a_route() {
        let mut router = Router::new();
        router.get("/hello", || async { "world" });

        let response = kernel_for(router).handle_request(get("/hello")).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_of(response).await, "world");
    }

    #[tokio::test]
    async fn global_middleware_wraps_every_route() {
        struct Tag;
        #[async_trait::async_trait]
        impl Middleware for Tag {
            async fn handle(&self, request: Request, next: Next) -> Response {
                next.run(request).await.with_header("x-global", "1")
            }
        }

        let mut router = Router::new();
        router.get("/a", || async { "a" });
        let compiled = router.compile(&rainier_container::Container::new()).unwrap();

        let kernel = Kernel::with_middleware(compiled, vec![Arc::new(Tag)]);
        assert_eq!(kernel.handle_request(get("/a")).await.header("x-global"), Some("1"));
    }

    #[tokio::test]
    async fn a_missing_route_renders_html_for_a_browser() {
        let response = kernel_for(Router::new()).handle_request(get("/nope")).await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.header("content-type"), Some("text/html; charset=utf-8"));
        assert!(body_of(response).await.contains("404"));
    }

    #[tokio::test]
    async fn a_missing_route_renders_json_for_an_api_client() {
        let response = kernel_for(Router::new()).handle_request(api_get("/nope")).await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(response.header("content-type"), Some("application/json; charset=utf-8"));
        let body: serde_json::Value = serde_json::from_str(&body_of(response).await).unwrap();
        assert!(body["message"].as_str().unwrap().contains("/nope"));
    }

    #[tokio::test]
    async fn an_internal_error_does_not_leak_its_message() {
        let mut router = Router::new();
        router.get("/boom", || async {
            Err::<&'static str, Error>(Error::internal(
                "postgres://user:hunter2@db.internal/app is unreachable",
            ))
        });

        let response = kernel_for(router).handle_request(api_get("/boom")).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let body = body_of(response).await;
        assert!(!body.contains("hunter2"), "the connection string leaked: {body}");
        assert!(body.contains("Server Error"), "{body}");
    }

    #[tokio::test]
    async fn debug_mode_discloses_the_internal_message() {
        let mut router = Router::new();
        router.get("/boom", || async {
            Err::<&'static str, Error>(Error::internal("the real reason"))
        });

        let kernel = kernel_for(router).with_debug(true);
        let body = body_of(kernel.handle_request(api_get("/boom")).await).await;
        assert!(body.contains("the real reason"), "{body}");
    }

    #[tokio::test]
    async fn a_client_error_message_is_always_shown() {
        // A 4xx says what the *client* did wrong; hiding it helps nobody.
        let mut router = Router::new();
        router.get("/bad", || async {
            Err::<&'static str, Error>(Error::bad_request("the `page` parameter must be a number"))
        });

        let body = body_of(kernel_for(router).handle_request(api_get("/bad")).await).await;
        assert!(body.contains("must be a number"), "{body}");
    }

    #[tokio::test]
    async fn validation_details_survive_the_re_render() {
        let mut router = Router::new();
        router.get("/form", || async {
            Err::<&'static str, Error>(Error::validation(
                serde_json::json!({ "email": ["is required"] }),
            ))
        });

        let response = kernel_for(router).handle_request(api_get("/form")).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let body: serde_json::Value = serde_json::from_str(&body_of(response).await).unwrap();
        assert_eq!(body["errors"]["email"][0], "is required");
    }

    // Named functions with explicit return types: an `async` block whose body
    // only diverges has output type `!`, which cannot satisfy `IntoResponse`.
    async fn panics_immediately() -> &'static str {
        panic!("something went very wrong")
    }

    async fn panics_after_awaiting() -> &'static str {
        tokio::task::yield_now().await;
        panic!("after the await")
    }

    #[tokio::test]
    async fn a_panicking_handler_becomes_a_500_rather_than_taking_the_process_down() {
        let mut router = Router::new();
        router.get("/panic", panics_immediately);

        // Silence the default panic output so the test log stays readable.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let response = kernel_for(router).handle_request(api_get("/panic")).await;
        std::panic::set_hook(previous);

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_of(response).await;
        assert!(!body.contains("very wrong"), "a panic message must not leak: {body}");
    }

    #[tokio::test]
    async fn a_panic_after_an_await_is_still_caught() {
        // The reason `catch_unwind` has to wrap each poll rather than the
        // whole call: a panic after the first suspension point would otherwise
        // escape it entirely.
        let mut router = Router::new();
        router.get("/panic", panics_after_awaiting);

        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let response = kernel_for(router).handle_request(api_get("/panic")).await;
        std::panic::set_hook(previous);

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn re_rendering_an_error_keeps_the_headers_that_carry_its_meaning() {
        // Regression guard: a 405 is required to carry `Allow`, and the
        // re-render used to replace the whole response and lose it.
        let mut router = Router::new();
        router.post("/login", || async { "ok" });

        let request = Request::builder().method(Method::DELETE).uri("/login").build();
        let response = kernel_for(router).handle_request(request).await;

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(
            response.header("allow").is_some_and(|allow| allow.contains("POST")),
            "the Allow header must survive the re-render"
        );
    }

    #[tokio::test]
    async fn the_renderer_still_decides_the_content_type() {
        let mut router = Router::new();
        router.get("/bad", || async { Err::<&'static str, Error>(Error::bad_request("nope")) });

        // The error response was JSON; a browser must still get HTML.
        let response = kernel_for(router).handle_request(get("/bad")).await;
        assert_eq!(response.header("content-type"), Some("text/html; charset=utf-8"));
    }

    #[tokio::test]
    async fn a_successful_response_passes_through_untouched() {
        let mut router = Router::new();
        router.get("/ok", || async { Response::json(&serde_json::json!({ "a": 1 })) });

        let response = kernel_for(router).handle_request(api_get("/ok")).await;
        assert_eq!(body_of(response).await, r#"{"a":1}"#);
    }

    #[tokio::test]
    async fn a_custom_renderer_takes_over() {
        struct Terse;
        impl ExceptionRenderer for Terse {
            fn render(&self, _: &Request, error: &RenderedError, _: bool) -> Response {
                Response::text(format!("oops {}", error.status))
                    .with_status(StatusCode::from_u16(error.status).unwrap())
            }
        }

        let kernel = kernel_for(Router::new()).with_renderer(Arc::new(Terse));
        assert_eq!(body_of(kernel.handle_request(get("/nope")).await).await, "oops 404");
    }

    #[tokio::test]
    async fn html_error_pages_escape_their_message() {
        let mut router = Router::new();
        router.get("/bad", || async {
            Err::<&'static str, Error>(Error::bad_request("<script>alert(1)</script>"))
        });

        let body = body_of(kernel_for(router).handle_request(get("/bad")).await).await;
        assert!(!body.contains("<script>"), "{body}");
        assert!(body.contains("&lt;script&gt;"), "{body}");
    }

    // --- exception reporting ----------------------------------------------

    use rainier_events::{Dispatcher, ExceptionReported};
    use rainier_support::ErrorKind;
    use std::sync::Mutex;

    type Seen = Arc<Mutex<Vec<ExceptionReported>>>;

    /// The `index`th report, which must be a failed request.
    fn request_failure(seen: &[ExceptionReported], index: usize) -> HttpRequestFailed {
        match &seen[index].failure {
            Failure::HttpRequest(failed) => failed.clone(),
            other => panic!("expected a failed request, got {other:?}"),
        }
    }

    /// A real dispatcher with a listener that collects every report.
    fn collecting() -> (Arc<Dispatcher>, Seen) {
        let events = Arc::new(Dispatcher::new());
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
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

    fn failing_router() -> Router {
        let mut router = Router::new();
        router
            .get("/posts/{post}", || async {
                Err::<&'static str, Error>(
                    Error::internal("db password is hunter2")
                        .with_source(std::io::Error::other("connection refused")),
                )
            })
            .name("posts.show");
        router
    }

    #[tokio::test]
    async fn a_server_error_is_reported_with_its_origin_and_real_message() {
        let (events, seen) = collecting();
        let kernel = kernel_for(failing_router()).with_reporter(Reporter::new(events));
        assert!(kernel.reporter().is_some());

        let response = kernel.handle_request(api_get("/posts/42?token=secret")).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_of(response).await;
        assert!(!body.contains("hunter2"), "reporting must not change what the client sees");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let reported = request_failure(&seen, 0);
        assert_eq!(reported.exception.message, "db password is hunter2");
        assert_eq!(reported.exception.kind, Some(ErrorKind::Internal));
        assert_eq!(reported.exception.status, 500);
        assert_eq!(reported.exception.sources, vec!["connection refused"]);
        assert!(!reported.exception.panic);
        assert!(reported.exception.error.is_some(), "the original error rides along");
        assert_eq!(reported.method, "GET");
        assert_eq!(reported.path, "/posts/42", "never the query string");
        assert_eq!(reported.route.as_deref(), Some("/posts/{post}"));
        assert!(!reported.meta.id.is_empty(), "stamped by the reporter");
    }

    #[tokio::test]
    async fn a_server_error_rendered_as_html_is_reported_too() {
        let (events, seen) = collecting();
        let kernel = kernel_for(failing_router()).with_reporter(Reporter::new(events));

        kernel.handle_request(get("/posts/1")).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_client_error_is_reported_by_default() {
        let (events, seen) = collecting();

        // Disclosable JSON — the early-return path in `handle_request` — and
        // HTML, the re-rendering path.
        let kernel = kernel_for(Router::new()).with_reporter(Reporter::new(events));
        let response = kernel.handle_request(api_get("/nope")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        kernel.handle_request(get("/nope")).await;

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "a 404 is reported by default");
        let reported = request_failure(&seen, 0);
        assert_eq!(reported.exception.kind, Some(ErrorKind::NotFound));
        assert_eq!(reported.exception.status, 404);
        assert_eq!(reported.method, "GET");
        assert_eq!(reported.path, "/nope");
        assert_eq!(reported.route, None);
    }

    #[tokio::test]
    async fn dont_report_silences_a_client_error() {
        let (events, seen) = collecting();
        let kernel = kernel_for(Router::new())
            .with_reporter(Reporter::new(events).dont_report(ErrorKind::NotFound));

        let response = kernel.handle_request(api_get("/nope")).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "the response is unchanged");
        kernel.handle_request(get("/nope")).await;
        assert!(seen.lock().unwrap().is_empty(), "{:?}", seen.lock().unwrap());
    }

    #[tokio::test]
    async fn a_panic_is_reported_exactly_once() {
        let (events, seen) = collecting();
        let mut router = Router::new();
        router.get("/panic", panics_immediately);
        let kernel = kernel_for(router).with_reporter(Reporter::new(events));

        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let response = kernel.handle_request(api_get("/panic")).await;
        std::panic::set_hook(previous);

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let reported = request_failure(&seen, 0);
        assert!(reported.exception.panic);
        assert_eq!(reported.exception.message, "something went very wrong");
        assert_eq!(reported.exception.status, 500);
        assert_eq!(reported.method, "GET");
        assert_eq!(reported.path, "/panic");
        assert_eq!(reported.route, None);
    }

    #[tokio::test]
    async fn a_panic_is_reported_once_even_when_the_renderer_marks_it_as_an_error() {
        // A renderer that renders through `Error::into_response` leaves a
        // `RenderedError` on the panic response; that must not be reported as
        // a second failure.
        struct ViaError;
        impl ExceptionRenderer for ViaError {
            fn render(&self, _: &Request, error: &RenderedError, _: bool) -> Response {
                use rainier_http::IntoResponse;
                Error::internal(error.message.clone()).into_response()
            }
        }

        let (events, seen) = collecting();
        let mut router = Router::new();
        router.get("/panic", panics_after_awaiting);
        let kernel = kernel_for(router)
            .with_renderer(Arc::new(ViaError))
            .with_reporter(Reporter::new(events));

        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        kernel.handle_request(api_get("/panic")).await;
        std::panic::set_hook(previous);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].exception().panic);
    }

    #[tokio::test]
    async fn handle_called_directly_still_reports_a_panic() {
        let (events, seen) = collecting();
        let mut router = Router::new();
        router.get("/panic", panics_immediately);
        let kernel = kernel_for(router).with_reporter(Reporter::new(events));

        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        kernel.handle(get("/panic")).await;
        std::panic::set_hook(previous);

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].exception().panic);
    }

    #[tokio::test]
    async fn a_failing_reporting_listener_does_not_change_the_response() {
        let (events, seen) = collecting();
        events.listen(|_: Arc<ExceptionReported>| async { Err(Error::internal("tracker down")) });

        let plain = kernel_for(failing_router());
        let reporting = kernel_for(failing_router()).with_reporter(Reporter::new(events));

        let expected = plain.handle_request(api_get("/posts/1")).await;
        let actual = reporting.handle_request(api_get("/posts/1")).await;
        assert_eq!(actual.status(), expected.status());
        assert_eq!(actual.header("content-type"), expected.header("content-type"));
        assert_eq!(body_of(actual).await, body_of(expected).await);
        assert_eq!(seen.lock().unwrap().len(), 1, "the other listener still ran");
    }

    #[tokio::test]
    async fn without_a_reporter_nothing_changes() {
        let kernel = kernel_for(failing_router());
        assert!(kernel.reporter().is_none());

        let response = kernel.handle_request(api_get("/posts/1")).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(body_of(response).await.contains("Server Error"));
    }

    #[tokio::test]
    async fn a_hand_built_error_response_is_reported_from_its_snapshot() {
        let (events, seen) = collecting();
        let mut router = Router::new();
        router.get("/manual", || async {
            let mut response = Response::text("nope").with_status(StatusCode::BAD_GATEWAY);
            response.extensions_mut().insert(RenderedError {
                status: 502,
                message: "upstream said no".into(),
                details: None,
                disclosable: false,
                kind: Some("Status(502)".into()),
                backtrace: None,
            });
            response
        });
        let kernel = kernel_for(router).with_reporter(Reporter::new(events));

        kernel.handle_request(get("/manual")).await;

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let reported = request_failure(&seen, 0);
        assert_eq!(reported.exception.message, "upstream said no");
        assert_eq!(reported.exception.status, 502);
        assert_eq!(reported.exception.kind, None);
        assert!(reported.exception.error.is_none());
        assert_eq!(reported.route.as_deref(), Some("/manual"));
    }

    // --- body reading ------------------------------------------------------

    fn full_body(bytes: &'static str) -> http_body_util::Full<bytes::Bytes> {
        http_body_util::Full::new(bytes::Bytes::from_static(bytes.as_bytes()))
    }

    #[tokio::test]
    async fn reads_a_body_within_the_limit() {
        let bytes = read_body(full_body("hello"), 1024).await.unwrap();
        assert_eq!(bytes, bytes::Bytes::from("hello"));
    }

    #[tokio::test]
    async fn refuses_a_body_over_the_limit() {
        let err = read_body(full_body("hello world"), 4).await.unwrap_err();
        assert_eq!(err.status(), 413);
        assert!(err.message().contains("limit"), "{}", err.message());
    }

    #[tokio::test]
    async fn an_empty_body_is_fine() {
        assert!(read_body(full_body(""), 1024).await.unwrap().is_empty());
    }
}
