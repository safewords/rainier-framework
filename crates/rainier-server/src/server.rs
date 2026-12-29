//! The [`Server`] — hyper on one side, the [`Kernel`] on the other.

use std::net::SocketAddr;
use std::sync::Arc;

use hyper::body::Incoming;
use hyper::service::service_fn;
use rainier_websocket::WebSocketRoutes;

use crate::upgrade;
use hyper_util::rt::TokioIo;
use rainier_container::{with_facade_application, Application};
use rainier_events::report::{HttpRequestFailed, ServerFailed};
use rainier_events::Exception;
use rainier_http::{
    AbandonReason, Abandonment, ClientIp, IntoResponse, OriginalError, Request, Response,
};
use rainier_support::{Error, Result};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::kernel::{read_body, Kernel};

/// How the server behaves.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Where to listen.
    pub address: SocketAddr,
    /// The largest request body to accept, in bytes.
    pub max_body_bytes: usize,
    /// Whether to trust `X-Forwarded-For` for the client address.
    ///
    /// Off by default, and it must stay off unless a proxy you control sets
    /// the header — a client can send whatever it likes, so trusting it
    /// without a proxy in front lets anyone forge their own IP and defeat
    /// rate limiting.
    pub trust_forwarded_for: bool,
    /// How long a request's body may take to arrive, whole. A minute by
    /// default; `None` waits for ever.
    ///
    /// Without it a client that declares a body and sends a byte of it now
    /// and then holds a connection, a task and a buffer for as long as it
    /// likes, and enough of them hold all there are.
    pub body_read_timeout: Option<std::time::Duration>,
    /// How long a connection may take to send a request's headers, and how
    /// long it may sit idle between requests. Off by default.
    ///
    /// Off, because hyper runs one clock for both: set, it also closes a
    /// kept-alive connection that has been quiet this long. Behind a proxy
    /// that reuses connections, choose it **longer** than the proxy's own
    /// idle timeout (nginx: 60 s; Traefik: 90 s), or the proxy will now and
    /// then send a request down a connection this server has just closed,
    /// and answer `502`. Facing clients directly, thirty seconds is right.
    pub header_read_timeout: Option<std::time::Duration>,
    /// How long a shutdown waits for the requests still being answered. Five
    /// seconds by default; zero does not wait.
    ///
    /// Bounded, because a streamed response may never end. Keep it, and what
    /// runs after the server stops, inside the time the process is given
    /// between being asked to stop and being killed.
    pub shutdown_timeout: std::time::Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            address: SocketAddr::from(([127, 0, 0, 1], 8000)),
            max_body_bytes: 2 * 1024 * 1024,
            trust_forwarded_for: false,
            body_read_timeout: Some(std::time::Duration::from_secs(60)),
            header_read_timeout: None,
            shutdown_timeout: std::time::Duration::from_secs(5),
        }
    }
}

impl ServerOptions {
    /// Listen on `address`.
    #[must_use]
    pub fn bind(mut self, address: SocketAddr) -> Self {
        self.address = address;
        self
    }

    /// Listen on `host:port`.
    pub fn bind_to(mut self, host: &str, port: u16) -> Result<Self> {
        let address = format!("{host}:{port}")
            .parse()
            .map_err(|e| Error::internal(format!("`{host}:{port}` is not an address: {e}")))?;
        self.address = address;
        Ok(self)
    }

    /// Set the body-size limit.
    #[must_use]
    pub fn max_body_bytes(mut self, bytes: usize) -> Self {
        self.max_body_bytes = bytes;
        self
    }

    /// How long a body may take to arrive; `None` for no limit.
    #[must_use]
    pub fn body_read_timeout(mut self, timeout: Option<std::time::Duration>) -> Self {
        self.body_read_timeout = timeout;
        self
    }

    /// How long headers may take and a kept-alive connection may idle. See
    /// [the field](Self::header_read_timeout) before setting it behind a
    /// proxy.
    #[must_use]
    pub fn header_read_timeout(mut self, timeout: Option<std::time::Duration>) -> Self {
        self.header_read_timeout = timeout;
        self
    }

    /// How long a shutdown waits for the requests still being answered.
    #[must_use]
    pub fn shutdown_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Trust `X-Forwarded-For`. Only behind a proxy you control.
    #[must_use]
    pub fn trust_forwarded_for(mut self, trust: bool) -> Self {
        self.trust_forwarded_for = trust;
        self
    }
}

/// Serves a [`Kernel`] over HTTP/1.1.
pub struct Server {
    kernel: Arc<Kernel>,
    options: ServerOptions,
    websockets: Option<Arc<WebSocketRoutes>>,
    /// Scoped around each connection, so a handler's facades resolve through
    /// *this* application. See [`Server::for_application`].
    application: Option<Arc<Application>>,
}

impl Server {
    /// A server for `kernel`, listening on the default address.
    #[must_use]
    pub fn new(kernel: Kernel) -> Self {
        Self::from_arc(Arc::new(kernel))
    }

    /// A server for a kernel that is already shared — how a console command
    /// serves the same kernel the container holds.
    #[must_use]
    pub fn from_arc(kernel: Arc<Kernel>) -> Self {
        Self { kernel, options: ServerOptions::default(), websockets: None, application: None }
    }

    /// Resolve facades through `app` while serving.
    ///
    /// Every connection is served in a spawned task, and a spawned task
    /// inherits neither the thread scope nor the task scope of whoever started
    /// the server — so without this a handler's facades resolve through
    /// whatever was installed process-wide.
    ///
    /// For a single application that is the same object and nothing changes.
    /// It matters when there is more than one: two servers in one process, or
    /// a test that booted its own application and then started a real listener
    /// to drive it.
    #[must_use]
    pub fn for_application(mut self, app: Arc<Application>) -> Self {
        self.application = Some(app);
        self
    }

    /// Configure it.
    #[must_use]
    pub fn with_options(mut self, options: ServerOptions) -> Self {
        self.options = options;
        self
    }

    /// Serve these WebSocket routes as well.
    ///
    /// On the **same listener and the same port**: a socket connection starts
    /// as an HTTP `GET` asking to upgrade, so there is nothing to run
    /// separately. Without this, an upgrade request falls through to the
    /// router and gets whatever an ordinary `GET` of that path would.
    #[must_use]
    pub fn with_websockets(mut self, routes: Arc<WebSocketRoutes>) -> Self {
        self.websockets = Some(routes);
        self
    }

    /// The WebSocket routes it will serve, if any.
    #[must_use]
    pub fn websockets(&self) -> Option<&Arc<WebSocketRoutes>> {
        self.websockets.as_ref()
    }

    /// The address it will bind to.
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.options.address
    }

    /// Serve until the process is asked to stop.
    ///
    /// Shuts down on Ctrl-C, and on `SIGTERM` where the platform has one — the
    /// signal a container runtime sends before it kills you.
    pub async fn run(self) -> Result<()> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        tokio::spawn(async move {
            wait_for_shutdown_signal().await;
            tracing::info!("shutdown signal received; finishing in-flight requests");
            let _ = shutdown_tx.send(true);
        });

        self.run_until(shutdown_rx).await
    }

    /// Serve until `shutdown` turns true.
    ///
    /// In-flight requests are allowed to finish, for up to
    /// [`shutdown_timeout`](ServerOptions::shutdown_timeout); new connections
    /// are not accepted. An open WebSocket is not waited for.
    pub async fn run_until(self, shutdown: watch::Receiver<bool>) -> Result<()> {
        let listener = TcpListener::bind(self.options.address).await.map_err(|e| {
            Error::internal(format!("could not bind {}: {e}", self.options.address))
        })?;

        self.run_on(listener, shutdown).await
    }

    /// [`run_until`](Self::run_until) on a listener that is already bound; the
    /// address in the options is not used.
    ///
    /// For a test: bind port 0, read the address off the listener and hand it
    /// over. A connection made before the server first accepts waits in the
    /// listener's queue, so there is nothing to poll for. Choosing a free port
    /// and letting it go for the server to bind again leaves a moment in which
    /// something else can take it.
    pub async fn run_on(
        self,
        listener: TcpListener,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<()> {
        let bound = listener.local_addr().unwrap_or(self.options.address);
        tracing::info!(address = %bound, "Rainier is listening");

        let stopping = watch::Sender::new(false);

        loop {
            let accepted = tokio::select! {
                accepted = listener.accept() => accepted,
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                    continue;
                }
            };

            let (stream, peer) = match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    // One bad accept (a fd limit, a client that hung up during
                    // the handshake) must not stop the server.
                    tracing::warn!(error = %e, "failed to accept a connection");
                    self.kernel
                        .report_failure(ServerFailed::new(Exception::from_std(&e), "accept"))
                        .await;
                    continue;
                }
            };

            // Nagle's algorithm holds a small write back until the previous
            // one is acknowledged, and the client's delayed ACK can sit on that
            // acknowledgement for tens of milliseconds. A response written in
            // more than one piece — a streamed body, a chunked one — would wait
            // on it. A server answering requests wants every write on the wire
            // at once.
            if let Err(e) = stream.set_nodelay(true) {
                tracing::debug!(error = %e, "could not disable Nagle on an accepted connection");
            }

            let kernel = Arc::clone(&self.kernel);
            let options = self.options.clone();
            let header_read_timeout = options.header_read_timeout;
            let websockets = self.websockets.clone();
            let application = self.application.clone();
            let reporting = Arc::clone(&self.kernel);
            let told_to_stop = stopping.subscribe();

            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let service = service_fn(move |request: hyper::Request<Incoming>| {
                    let kernel = Arc::clone(&kernel);
                    let options = options.clone();
                    let websockets = websockets.clone();
                    async move { serve_one(kernel, options, websockets, request, peer.ip()).await }
                });

                // `with_upgrades`, or hyper closes the connection after the
                // 101 instead of handing it over — which is what makes a
                // WebSocket share this accept loop rather than needing a
                // second listener.
                let mut http = hyper::server::conn::http1::Builder::new();
                // A timer only when asked for one: given a timer and nothing
                // else, hyper applies its own thirty-second header timeout.
                if let Some(timeout) = header_read_timeout {
                    http.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(timeout);
                }
                let connection = finish_when_told(
                    http.serve_connection(io, service).with_upgrades(),
                    told_to_stop,
                );

                // Scoped **inside** the spawn, not around it: a task local set
                // by the accept loop would not have followed the task here.
                let served = match application {
                    Some(app) => with_facade_application(app, connection).await,
                    None => connection.await,
                };

                if let Err(e) = served {
                    // A browser tab closing, a cancelled request, or a
                    // load balancer dropping an idle keep-alive. The debug
                    // line is the record; reporting it counts every hang-up
                    // as an exception.
                    tracing::debug!(error = %e, "connection closed");
                    if !client_went_away(&e) {
                        reporting
                            .report_failure(ServerFailed::new(
                                Exception::from_std(&e),
                                "serve_connection",
                            ))
                            .await;
                    }
                }
            });
        }

        drop(listener);
        tracing::info!("Rainier has stopped accepting connections");

        stopping.send_replace(true);
        let limit = self.options.shutdown_timeout;
        if tokio::time::timeout(limit, stopping.closed()).await.is_err() {
            tracing::warn!(
                connections = stopping.receiver_count(),
                waited = ?limit,
                "stopped with requests still being answered"
            );
        }
        Ok(())
    }
}

type HttpConnection<S> = hyper::server::conn::http1::UpgradeableConnection<TokioIo<TcpStream>, S>;

/// Serve `connection`, and once told to stop, close it after the answer it is
/// giving. Holds `told_to_stop` until then, which is what a shutdown counts.
async fn finish_when_told<S>(
    connection: HttpConnection<S>,
    mut told_to_stop: watch::Receiver<bool>,
) -> hyper::Result<()>
where
    S: hyper::service::HttpService<Incoming, ResBody = rainier_http::Body>,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let mut connection = std::pin::pin!(connection);
    tokio::select! {
        served = connection.as_mut() => return served,
        Ok(_) = told_to_stop.wait_for(|stop| *stop) => {}
    }
    connection.as_mut().graceful_shutdown();
    connection.await
}

/// A client that hung up, rather than a failure of the server.
///
/// `is_incomplete_message` is hyper's own name for a request or response that
/// ended before its body did. The I/O kinds are the same close seen one layer
/// down: the peer reset the socket, the write found it gone, or the read
/// ended early.
fn client_went_away(error: &hyper::Error) -> bool {
    if error.is_incomplete_message() {
        return true;
    }
    let mut source = std::error::Error::source(error);
    while let Some(next) = source {
        if let Some(io) = next.downcast_ref::<std::io::Error>() {
            match io.kind() {
                std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof => return true,
                _ => {}
            }
        }
        source = next.source();
    }
    false
}

/// Turn one hyper request into one hyper response.
async fn serve_one(
    kernel: Arc<Kernel>,
    options: ServerOptions,
    websockets: Option<Arc<WebSocketRoutes>>,
    request: hyper::Request<Incoming>,
    peer: std::net::IpAddr,
) -> std::result::Result<hyper::Response<rainier_http::Body>, std::convert::Infallible> {
    // An upgrade is handled before the body is read, and it has to be: reading
    // the body consumes the request, and `hyper::upgrade::on` needs the
    // original. A `GET` asking to upgrade has no body to lose.
    if let Some(routes) = websockets {
        if upgrade::is_websocket_upgrade(request.headers()) {
            let parsed = headers_only(&request, options.trust_forwarded_for, peer);
            return Ok(upgrade::handle_upgrade(routes, request, parsed).await);
        }
    }

    let (parts, body) = request.into_parts();

    let reading = read_body(body, options.max_body_bytes);
    let read = match options.body_read_timeout {
        Some(limit) => tokio::time::timeout(limit, reading).await.unwrap_or_else(|_| {
            Err(Error::request_timeout("the request body took too long to arrive"))
        }),
        None => reading.await,
    };
    let bytes = match read {
        Ok(bytes) => bytes,
        // A body we could not read (too large, or a broken stream) never
        // reaches a route: there is nothing for a handler to act on. It never
        // reaches the kernel either, so it is reported here.
        Err(e) => {
            let exception = Exception::message(e.kind(), e.message());
            let response = e.into_response();
            // The rendered response keeps the whole error; report that one.
            let exception = match response.extensions().get::<OriginalError>() {
                Some(OriginalError(original)) => Exception::from_shared(Arc::clone(original)),
                None => exception,
            };
            kernel
                .report_failure(HttpRequestFailed::new(
                    exception,
                    parts.method.as_str(),
                    parts.uri.path(),
                    None,
                ))
                .await;
            return Ok(response.into_http());
        }
    };

    let mut request = Request::from_http(hyper::Request::from_parts(parts, bytes));

    let client_ip =
        if options.trust_forwarded_for { forwarded_for(&request).unwrap_or(peer) } else { peer };
    request.extensions_mut().insert(ClientIp(client_ip));

    // The request's work runs in a task of its own, with this future only
    // waiting on it. hyper drops this future when the client hangs up; the
    // guard marks the request abandoned as it goes, and the task carries on
    // or stops as the matched route's `AbandonPolicy` says — finishing, by
    // default, rather than stopping between two writes.
    let abandonment = Abandonment::new();
    request.extensions_mut().insert(abandonment.clone());
    let mut hang_up = HangUp { abandonment, answered: false };

    let task =
        rainier_container::spawn_with_facades(async move { kernel.handle_request(request).await });
    let response: Response = match task.await {
        Ok(response) => response,
        // The kernel catches a handler's panic and renders it; one here is a
        // panic in the kernel itself, which had nothing to report it to.
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => Error::new(
            rainier_support::ErrorKind::ServiceUnavailable,
            "The server is shutting down.",
        )
        .into_response(),
    };
    hang_up.answered = true;
    Ok(response.into_http())
}

/// Marks a request abandoned by its client when hyper drops the future serving
/// it before it was answered — the one sign of a hang-up a handler's future
/// gets.
struct HangUp {
    abandonment: Abandonment,
    answered: bool,
}

impl Drop for HangUp {
    fn drop(&mut self) {
        if !self.answered {
            self.abandonment.abandon(AbandonReason::ClientGone);
        }
    }
}

/// A `Request` carrying everything but the body, for a handshake to inspect.
///
/// The real request cannot be consumed — the upgrade needs it — so this is a
/// copy of the head. A socket handler gets the same headers, cookies and
/// client IP an HTTP handler would, which is what
/// [`authorize`](rainier_websocket::WebSocketHandler::authorize) reads.
fn headers_only(
    request: &hyper::Request<Incoming>,
    trust_forwarded_for: bool,
    peer: std::net::IpAddr,
) -> Request {
    let mut builder = hyper::Request::builder().method(request.method()).uri(request.uri());
    if let Some(headers) = builder.headers_mut() {
        headers.clone_from(request.headers());
    }

    let mut parsed = Request::from_http(
        builder.body(bytes::Bytes::new()).expect("a head with no body is always valid"),
    );

    let client_ip = if trust_forwarded_for { forwarded_for(&parsed).unwrap_or(peer) } else { peer };
    parsed.extensions_mut().insert(ClientIp(client_ip));
    parsed
}

/// The last address in `X-Forwarded-For`: the one the proxy in front of this
/// process saw connect to it, and appended.
///
/// Everything before it arrived in the request, so the client wrote it. A
/// proxy that appends (nginx's `$proxy_add_x_forwarded_for`) passes a
/// client's own `X-Forwarded-For: 1.2.3.4` through as `1.2.3.4, <real>`, and
/// believing the first entry would let every request name its own address.
/// Behind more than one proxy, use `TrustProxies`, which is told which hops
/// are yours and walks back past them.
fn forwarded_for(request: &Request) -> Option<std::net::IpAddr> {
    request.header("x-forwarded-for")?.rsplit(',').next()?.trim().parse().ok()
}

/// Resolve when the process is asked to stop.
async fn wait_for_shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            // Without SIGTERM we still have Ctrl-C; never returning here lets
            // the select fall through to it.
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {},
        () = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rainier_routing::Router;

    fn kernel() -> Kernel {
        let mut router = Router::new();
        router.get("/hello", || async { "world" });
        router.post("/echo", |request: rainier_routing::Req| async move { request.body_string() });
        router.get("/ip", |request: rainier_routing::Req| async move {
            request.ip().map_or_else(|| "none".into(), |ip| ip.to_string())
        });

        Kernel::new(router.compile(&rainier_container::Container::new()).expect("compiles"))
    }

    /// Start a server on an ephemeral port and return its address plus a
    /// shutdown handle.
    async fn start() -> (SocketAddr, watch::Sender<bool>) {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let address = listener.local_addr().unwrap();

        let (tx, rx) = watch::channel(false);
        let server =
            Server::new(kernel()).with_options(ServerOptions::default().max_body_bytes(64));

        tokio::spawn(async move {
            let _ = server.run_on(listener, rx).await;
        });

        (address, tx)
    }

    /// A minimal HTTP/1.1 client: enough to drive the server without pulling
    /// in a client library.
    async fn request(address: SocketAddr, raw: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(raw.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();

        let mut response = Vec::new();
        // The server closes the connection after responding to `Connection:
        // close`, which is how we know the body is complete.
        stream.read_to_end(&mut response).await.unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    fn get(path: &str) -> String {
        format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    }

    #[tokio::test]
    async fn run_until_binds_the_address_it_was_given() {
        // Port 0, and told to stop before it starts: it binds, then returns.
        let (shutdown, rx) = watch::channel(false);
        shutdown.send(true).unwrap();
        let options = ServerOptions::default().bind(SocketAddr::from(([127, 0, 0, 1], 0)));
        Server::new(kernel()).with_options(options).run_until(rx).await.unwrap();

        // An address somebody holds is an error that names it.
        let held = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let address = held.local_addr().unwrap();
        let (_shutdown, rx) = watch::channel(false);
        let options = ServerOptions::default().bind(address);
        let error = Server::new(kernel()).with_options(options).run_until(rx).await.unwrap_err();
        assert!(error.message().contains(&address.to_string()), "{}", error.message());
    }

    #[tokio::test]
    async fn serves_a_route_over_a_real_socket() {
        let (address, shutdown) = start().await;

        let response = request(address, &get("/hello")).await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("world"), "{response}");

        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn back_to_back_responses_are_not_held_back_by_nagle() {
        // A guard on the setting, not a proof of it: five round trips on
        // loopback should take a few milliseconds, and a Nagle stall on any of
        // them costs tens.
        let (address, shutdown) = start().await;
        let started = std::time::Instant::now();
        for _ in 0..5 {
            let response = request(address, &get("/hello")).await;
            assert!(response.ends_with("world"), "{response}");
        }
        assert!(
            started.elapsed() < std::time::Duration::from_millis(150),
            "{:?}",
            started.elapsed()
        );
        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn an_unmatched_path_is_a_404() {
        let (address, shutdown) = start().await;

        let response = request(address, &get("/nope")).await;
        assert!(response.starts_with("HTTP/1.1 404"), "{response}");

        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn a_request_body_reaches_the_handler() {
        let (address, shutdown) = start().await;

        let response = request(
            address,
            "POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Length: 5\r\n\r\nhello",
        )
        .await;

        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.ends_with("hello"), "{response}");

        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn an_oversized_body_is_refused_with_a_413() {
        let (address, shutdown) = start().await;
        let oversized = "x".repeat(200); // the test server's limit is 64

        let response = request(
            address,
            &format!(
                "POST /echo HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{oversized}",
                oversized.len()
            ),
        )
        .await;

        assert!(response.starts_with("HTTP/1.1 413"), "{response}");

        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn an_unreadable_body_never_reaches_the_kernel_but_is_still_reported() {
        use rainier_events::report::{capture, Failure};

        let capture = capture();
        let (address, shutdown) = start().await;
        // A path of its own: the other oversized-body test runs in parallel
        // and reports into this capture too. The body is refused before
        // routing, so the path needs no route.
        let oversized = "x".repeat(300);
        request(
            address,
            &format!(
                "POST /unreadable-body-test HTTP/1.1\r\nHost: localhost\r\n\
                 Connection: close\r\nContent-Length: {}\r\n\r\n{oversized}",
                oversized.len()
            ),
        )
        .await;
        let _ = shutdown.send(true);

        let ours: Vec<_> = capture
            .reports()
            .into_iter()
            .filter_map(|reported| match reported.failure {
                Failure::HttpRequest(failed)
                    if failed.path == "/unreadable-body-test" && failed.exception.status == 413 =>
                {
                    Some(failed)
                }
                _ => None,
            })
            .collect();
        assert_eq!(ours.len(), 1, "{ours:?}");
        assert_eq!(ours[0].method, "POST");
        assert!(ours[0].exception.error.is_some(), "the original error rides along");
    }

    #[tokio::test]
    async fn the_client_address_reaches_the_request() {
        let (address, shutdown) = start().await;

        let response = request(address, &get("/ip")).await;
        assert!(response.contains("127.0.0.1"), "{response}");

        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn the_server_stops_when_asked() {
        let (address, shutdown) = start().await;
        assert!(request(address, &get("/hello")).await.contains("200"));

        let _ = shutdown.send(true);

        // Give the accept loop a moment to notice, then confirm it is gone.
        for _ in 0..100 {
            if tokio::net::TcpStream::connect(address).await.is_err() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the server was still accepting connections after shutdown");
    }

    /// Serve `kernel` on an ephemeral port.
    async fn start_kernel(kernel: Kernel) -> (SocketAddr, watch::Sender<bool>) {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let address = listener.local_addr().unwrap();

        let (tx, rx) = watch::channel(false);
        let server = Server::new(kernel);
        tokio::spawn(async move {
            let _ = server.run_on(listener, rx).await;
        });
        (address, tx)
    }

    /// Send a request, then hang up before the answer comes.
    async fn hang_up_on(address: SocketAddr, path: &str) {
        use tokio::io::AsyncWriteExt;
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .await
            .unwrap();
        stream.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        drop(stream);
    }

    /// A route that sleeps, then records that it got to the end — and whether
    /// it saw its request abandoned on the way.
    fn slow_route<'r>(
        router: &'r mut Router,
        path: &str,
        finished: Arc<std::sync::atomic::AtomicBool>,
        saw: Arc<std::sync::Mutex<Option<rainier_http::AbandonReason>>>,
    ) -> &'r mut rainier_routing::Route {
        router.get(path, move |request: rainier_routing::Req| {
            let finished = Arc::clone(&finished);
            let saw = Arc::clone(&saw);
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                *saw.lock().unwrap() = request.abandonment().reason();
                finished.store(true, std::sync::atomic::Ordering::SeqCst);
                "done"
            }
        })
    }

    fn flags() -> (
        Arc<std::sync::atomic::AtomicBool>,
        Arc<std::sync::Mutex<Option<rainier_http::AbandonReason>>>,
    ) {
        (Arc::new(std::sync::atomic::AtomicBool::new(false)), Arc::new(std::sync::Mutex::new(None)))
    }

    #[tokio::test]
    async fn by_default_a_hang_up_lets_the_work_finish() {
        let (finished, saw) = flags();
        let mut router = Router::new();
        slow_route(&mut router, "/slow", Arc::clone(&finished), Arc::clone(&saw));
        let kernel =
            Kernel::new(router.compile(&rainier_container::Container::new()).expect("compiles"));
        let (address, shutdown) = start_kernel(kernel).await;

        hang_up_on(address, "/slow").await;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        assert!(finished.load(std::sync::atomic::Ordering::SeqCst), "the work was cancelled");
        assert_eq!(*saw.lock().unwrap(), Some(rainier_http::AbandonReason::ClientGone));
        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn a_route_that_cancels_on_hang_up_stops() {
        let (finished, saw) = flags();
        let mut router = Router::new();
        slow_route(&mut router, "/slow", Arc::clone(&finished), saw)
            .when_abandoned(rainier_http::AbandonPolicy::cancel());
        let kernel =
            Kernel::new(router.compile(&rainier_container::Container::new()).expect("compiles"));
        let (address, shutdown) = start_kernel(kernel).await;

        hang_up_on(address, "/slow").await;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        assert!(!finished.load(std::sync::atomic::Ordering::SeqCst), "the work ran on");
        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn a_group_policy_reaches_its_routes() {
        let (finished, saw) = flags();
        let mut router = Router::new();
        router.group(
            rainier_routing::GroupAttributes::new()
                .when_abandoned(rainier_http::AbandonPolicy::cancel()),
            |router| {
                slow_route(router, "/slow", Arc::clone(&finished), Arc::clone(&saw));
            },
        );
        let kernel =
            Kernel::new(router.compile(&rainier_container::Container::new()).expect("compiles"));
        let (address, shutdown) = start_kernel(kernel).await;

        hang_up_on(address, "/slow").await;
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;

        assert!(!finished.load(std::sync::atomic::Ordering::SeqCst), "the work ran on");
        let _ = shutdown.send(true);
    }

    fn with_global_timeout(router: Router) -> Kernel {
        Kernel::with_middleware(
            router.compile(&rainier_container::Container::new()).expect("compiles"),
            vec![Arc::new(rainier_middleware::Timeout::millis(50))],
        )
    }

    #[tokio::test]
    async fn by_default_a_global_timeout_cancels_the_work() {
        let (finished, saw) = flags();
        let mut router = Router::new();
        slow_route(&mut router, "/slow", Arc::clone(&finished), saw);
        let (address, shutdown) = start_kernel(with_global_timeout(router)).await;

        let response = request(address, &get("/slow")).await;
        assert!(response.starts_with("HTTP/1.1 408"), "{response}");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        assert!(!finished.load(std::sync::atomic::Ordering::SeqCst), "the work ran on");
        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn a_route_that_finishes_on_timeout_outlives_a_global_timeout() {
        let (finished, saw) = flags();
        let mut router = Router::new();
        slow_route(&mut router, "/slow", Arc::clone(&finished), Arc::clone(&saw)).when_abandoned(
            rainier_http::AbandonPolicy::new().on_timeout(rainier_http::OnAbandon::Finish),
        );
        let (address, shutdown) = start_kernel(with_global_timeout(router)).await;

        let response = request(address, &get("/slow")).await;
        assert!(response.starts_with("HTTP/1.1 408"), "{response}");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        assert!(finished.load(std::sync::atomic::Ordering::SeqCst), "the work was cancelled");
        assert_eq!(*saw.lock().unwrap(), Some(rainier_http::AbandonReason::TimedOut));
        let _ = shutdown.send(true);
    }

    #[tokio::test]
    async fn a_body_that_dribbles_in_is_given_up_on() {
        // A client that declares a body and never finishes sending it.
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
        let address = listener.local_addr().unwrap();
        let options =
            ServerOptions::default().body_read_timeout(Some(std::time::Duration::from_millis(100)));
        let (shutdown, stopped) = watch::channel(false);
        let server = Server::new(kernel()).with_options(options);
        tokio::spawn(async move {
            let _ = server.run_on(listener, stopped).await;
        });

        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"POST /x HTTP/1.1\r\nHost: x\r\nContent-Length: 1000\r\n\r\nab")
            .await
            .unwrap();
        let mut answer = vec![0u8; 64];
        let read =
            tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut answer))
                .await
                .expect("answered rather than waiting for the rest")
                .unwrap();
        assert!(String::from_utf8_lossy(&answer[..read]).starts_with("HTTP/1.1 408"));
        let _ = shutdown.send(true);
    }

    #[test]
    fn forwarded_for_is_not_trusted_by_default() {
        // A client can send whatever it likes; trusting it without a proxy in
        // front would let anyone forge their own address.
        assert!(!ServerOptions::default().trust_forwarded_for);
    }

    #[test]
    fn forwarded_for_reads_what_the_proxy_appended_not_what_the_client_sent() {
        let request =
            Request::builder().header("x-forwarded-for", "203.0.113.7, 198.51.100.1").build();

        assert_eq!(
            forwarded_for(&request).map(|ip| ip.to_string()).as_deref(),
            Some("198.51.100.1")
        );
        let alone = Request::builder().header("x-forwarded-for", "203.0.113.7").build();
        assert_eq!(forwarded_for(&alone).map(|ip| ip.to_string()).as_deref(), Some("203.0.113.7"));
        assert!(forwarded_for(&Request::builder().build()).is_none());
        assert!(
            forwarded_for(&Request::builder().header("x-forwarded-for", "junk").build()).is_none()
        );
    }

    #[test]
    fn options_parse_a_host_and_port() {
        let options = ServerOptions::default().bind_to("0.0.0.0", 3000).unwrap();
        assert_eq!(options.address.to_string(), "0.0.0.0:3000");
        assert!(ServerOptions::default().bind_to("not a host", 1).is_err());
    }

    struct Stoppable {
        address: SocketAddr,
        shutdown: watch::Sender<bool>,
        stopped: tokio::task::JoinHandle<Result<()>>,
    }

    impl Stoppable {
        async fn start(router: Router, options: ServerOptions) -> Self {
            let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await.unwrap();
            let address = listener.local_addr().unwrap();
            let kernel = Kernel::new(
                router.compile(&rainier_container::Container::new()).expect("compiles"),
            );
            let (shutdown, rx) = watch::channel(false);
            let server = Server::new(kernel).with_options(options);
            let stopped = tokio::spawn(server.run_on(listener, rx));
            Self { address, shutdown, stopped }
        }

        async fn stop(self) -> std::time::Duration {
            let asked = std::time::Instant::now();
            self.shutdown.send(true).unwrap();
            self.stopped.await.unwrap().unwrap();
            asked.elapsed()
        }
    }

    #[tokio::test]
    async fn a_request_in_flight_at_shutdown_is_answered_before_the_server_stops() {
        let (finished, saw) = flags();
        let mut router = Router::new();
        slow_route(&mut router, "/slow", Arc::clone(&finished), saw);
        let server = Stoppable::start(router, ServerOptions::default()).await;

        let asking = tokio::spawn(request_kept_alive(server.address, "/slow"));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        server.stop().await;

        assert!(
            finished.load(std::sync::atomic::Ordering::SeqCst),
            "the server stopped with a request still being answered"
        );
        let response = asking.await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("done"), "{response}");
    }

    async fn request_kept_alive(address: SocketAddr, path: &str) -> String {
        request(address, &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n")).await
    }

    #[tokio::test]
    async fn idle_connections_do_not_hold_a_shutdown_up() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut router = Router::new();
        router.get("/hello", || async { "world" });
        let server = Stoppable::start(router, ServerOptions::default()).await;

        let _never_used = tokio::net::TcpStream::connect(server.address).await.unwrap();
        let mut kept_alive = tokio::net::TcpStream::connect(server.address).await.unwrap();
        kept_alive.write_all(b"GET /hello HTTP/1.1\r\nHost: localhost\r\n\r\n").await.unwrap();
        let mut answer = [0; 512];
        assert!(kept_alive.read(&mut answer).await.unwrap() > 0);

        let took = server.stop().await;
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    }

    #[tokio::test]
    async fn a_response_that_never_ends_holds_a_shutdown_up_only_for_the_timeout() {
        let mut router = Router::new();
        router.get("/forever", || async {
            Response::stream(futures_util::stream::unfold((), |()| async {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                Some((Ok::<_, Error>(bytes::Bytes::from_static(b"tick")), ()))
            }))
        });
        let limit = std::time::Duration::from_millis(400);
        let server =
            Stoppable::start(router, ServerOptions::default().shutdown_timeout(limit)).await;

        let listening = tokio::spawn(request_kept_alive(server.address, "/forever"));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let took = server.stop().await;
        listening.abort();

        assert!(took >= limit, "{took:?}");
        assert!(took < limit * 4, "{took:?}");
    }
}
