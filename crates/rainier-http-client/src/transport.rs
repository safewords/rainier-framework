//! The bytes-on-the-wire half — [`Transport`].
//!
//! The same split the D1 executor and the KV cache use: the client owns the
//! ergonomics, the retries and the recording, and a transport owns the socket.
//! Keeping them apart is what lets [`FakeTransport`](crate::FakeTransport)
//! exist without pretending to be a web server.

use std::collections::BTreeMap;
use std::time::Duration;

use rainier_support::{BoxFuture, Result};

/// One outbound request, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundRequest {
    /// `GET`, `POST`, …
    pub method: String,
    /// The full URL.
    pub url: String,
    /// Headers, lowercased.
    pub headers: BTreeMap<String, String>,
    /// The body, if there is one.
    pub body: Option<Vec<u8>>,
    /// How long to wait before giving up.
    pub timeout: Option<Duration>,
}

impl OutboundRequest {
    /// A header's value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }

    /// The body as text.
    #[must_use]
    pub fn body_string(&self) -> String {
        self.body.as_ref().map_or_default(|body| String::from_utf8_lossy(body).into_owned())
    }

    /// The body, parsed as JSON.
    ///
    /// `None` when there is no body or it is not JSON — a test asserting on a
    /// field wants to say so rather than unwrap two levels.
    #[must_use]
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(self.body.as_ref()?).ok()
    }
}

/// What actually sends a request.
pub trait Transport: Send + Sync + 'static {
    /// Send it.
    ///
    /// A transport reports **transport** failures — a refused connection, a
    /// DNS failure, a timeout. A `500` from the other end is a successful
    /// send of a request that got an unhappy answer, and comes back as `Ok`;
    /// see [`HttpResponse::error_for_status`](crate::HttpResponse::error_for_status).
    fn send(&self, request: OutboundRequest) -> BoxFuture<'_, Result<RawResponse>>;

    /// A label, for diagnostics.
    fn name(&self) -> &str;
}

/// What came back.
#[derive(Debug, Clone)]
pub struct RawResponse {
    /// The status.
    pub status: u16,
    /// Headers, lowercased.
    pub headers: BTreeMap<String, String>,
    /// The body.
    pub body: Vec<u8>,
}

#[cfg(feature = "reqwest-transport")]
mod real {
    use super::{BoxFuture, OutboundRequest, RawResponse, Result, Transport};
    use rainier_support::Error;

    /// Make aws-lc-rs the process-level rustls provider, if nothing has chosen one.
    ///
    /// reqwest is built with `rustls-no-provider`, so a client uses whatever
    /// provider the process has installed — and fails to build if there is
    /// none. aws-lc-rs, like the SMTP and Kafka drivers and the AWS SDK: it has
    /// post-quantum key exchange, which ring does not. A dependency can still
    /// compile ring in beside it, and rustls will not guess between two.
    /// Idempotent; if something already installed a provider, that one stands.
    ///
    /// Call it before building your own `reqwest::Client` to hand to
    /// [`ReqwestTransport::with_client`].
    pub fn install_tls_provider() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }

    /// The real one, over `reqwest` with rustls.
    pub struct ReqwestTransport {
        client: reqwest::Client,
    }

    impl ReqwestTransport {
        /// A transport over a default client.
        ///
        /// # Panics
        ///
        /// If the TLS backend cannot be initialised, which is a build problem
        /// rather than a runtime one.
        #[must_use]
        pub fn new() -> Self {
            install_tls_provider();
            Self { client: reqwest::Client::new() }
        }

        /// A transport over a client you configured — a proxy, a custom root
        /// store, a connection pool sized for your traffic.
        ///
        /// Build that client after [`install_tls_provider`], or it has no
        /// crypto provider to build with.
        #[must_use]
        pub fn with_client(client: reqwest::Client) -> Self {
            install_tls_provider();
            Self { client }
        }

        /// The client underneath, for whatever this crate does not wrap.
        #[must_use]
        pub fn client(&self) -> &reqwest::Client {
            &self.client
        }
    }

    impl Default for ReqwestTransport {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Transport for ReqwestTransport {
        fn send(&self, request: OutboundRequest) -> BoxFuture<'_, Result<RawResponse>> {
            crate::telemetry::instrument(request, move |request| self.wire(request))
        }

        fn name(&self) -> &str {
            "reqwest"
        }
    }

    impl ReqwestTransport {
        fn wire(&self, request: OutboundRequest) -> BoxFuture<'_, Result<RawResponse>> {
            Box::pin(async move {
                let method =
                    reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|_| {
                        Error::internal(format!("`{}` is not a method", request.method))
                    })?;

                let mut building = self.client.request(method, &request.url);

                for (name, value) in &request.headers {
                    building = building.header(name, value);
                }
                if let Some(body) = request.body {
                    building = building.body(body);
                }
                if let Some(timeout) = request.timeout {
                    building = building.timeout(timeout);
                }

                let response = building.send().await.map_err(|e| {
                    // The address is in the message on purpose: "connection
                    // refused" with none is the least useful line in any log.
                    // Without its query string or userinfo, though: the
                    // message travels to logs and health documents, and a
                    // webhook's token or an API key rides in exactly those.
                    // reqwest's own error names the URL too, so it goes
                    // without it.
                    let target = crate::telemetry::Target::parse(&request.url).redacted;
                    Error::service_unavailable(format!(
                        "could not reach {target}: {}",
                        e.without_url()
                    ))
                })?;

                let status = response.status().as_u16();
                let headers = response
                    .headers()
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((name.as_str().to_ascii_lowercase(), value.to_str().ok()?.to_string()))
                    })
                    .collect();

                let body = response
                    .bytes()
                    .await
                    .map_err(|e| {
                        Error::service_unavailable(format!("could not read the response body: {e}"))
                    })?
                    .to_vec();

                Ok(RawResponse { status, headers, body })
            })
        }
    }
}

#[cfg(feature = "reqwest-transport")]
pub use real::{install_tls_provider, ReqwestTransport};

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> OutboundRequest {
        OutboundRequest {
            method: "POST".into(),
            url: "https://hooks.example.com/user-updated".into(),
            headers: [("content-type".to_string(), "application/json".to_string())]
                .into_iter()
                .collect(),
            body: Some(br#"{"id":42}"#.to_vec()),
            timeout: None,
        }
    }

    #[test]
    fn headers_are_found_whatever_case_they_are_asked_for_in() {
        let request = request();

        assert_eq!(request.header("Content-Type"), Some("application/json"));
        assert_eq!(request.header("content-type"), Some("application/json"));
        assert_eq!(request.header("x-missing"), None);
    }

    #[test]
    fn the_body_reads_as_text_and_as_json() {
        let request = request();

        assert_eq!(request.body_string(), r#"{"id":42}"#);
        assert_eq!(request.json().unwrap()["id"], 42);
    }

    #[test]
    fn a_body_that_is_not_json_is_none_rather_than_an_error() {
        // A test asserting on a field should say `is_none()`, not unwrap two
        // levels of Result to find out.
        let mut request = request();
        request.body = Some(b"not json".to_vec());

        assert!(request.json().is_none());
        assert_eq!(request.body_string(), "not json");
    }

    #[test]
    fn no_body_is_an_empty_string_and_no_json() {
        let mut request = request();
        request.body = None;

        assert_eq!(request.body_string(), "");
        assert!(request.json().is_none());
    }

    #[cfg(feature = "reqwest-transport")]
    #[test]
    fn the_installed_provider_offers_post_quantum_key_exchange() {
        // The reason the framework is on aws-lc-rs: ring has no ML-KEM. If
        // another test in this binary installed a provider first it was this
        // same function, so the default is ours either way.
        install_tls_provider();

        let provider = rustls::crypto::CryptoProvider::get_default().expect("a provider");
        let groups: Vec<_> = provider.kx_groups.iter().map(|group| group.name()).collect();

        assert_eq!(
            groups.first(),
            Some(&rustls::NamedGroup::X25519MLKEM768),
            "the hybrid group should be offered first, got {groups:?}"
        );
    }
}
