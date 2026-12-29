use std::fmt::Debug;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rainier_http_client::transport::{OutboundRequest, RawResponse, Transport};
use rainier_http_client::{Backoff, Http};
use rainier_support::{BoxFuture, Error, Result};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

const URL: &str = "https://reader:swordfish@api.example.test/v1/things?api_key=secret";

#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = write!(self.0, " {field}={value:?}");
    }
}

impl Subscriber for Lines {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0);
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

struct Unreachable;

impl Transport for Unreachable {
    fn send(&self, _: OutboundRequest) -> BoxFuture<'_, Result<RawResponse>> {
        Box::pin(async { Err(Error::service_unavailable("nobody answered")) })
    }

    fn name(&self) -> &str {
        "unreachable"
    }
}

struct Busy;

impl Transport for Busy {
    fn send(&self, _: OutboundRequest) -> BoxFuture<'_, Result<RawResponse>> {
        Box::pin(async {
            Ok(RawResponse { status: 503, headers: Default::default(), body: Vec::new() })
        })
    }

    fn name(&self) -> &str {
        "busy"
    }
}

#[tokio::test]
async fn neither_a_retry_nor_debug_shows_the_credentials_or_the_query() {
    let lines = Lines::default();
    tracing::subscriber::set_global_default(lines.clone()).unwrap();

    let transports: [Arc<dyn Transport>; 2] = [Arc::new(Busy), Arc::new(Unreachable)];
    for transport in transports {
        let _ =
            Http::get(URL).retry(2, Backoff::fixed(Duration::ZERO)).through(transport).send().await;
    }

    let mut shown: Vec<String> =
        lines.0.lock().unwrap().iter().filter(|line| line.contains("retrying")).cloned().collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
    shown.push(format!("{:?}", Http::get(URL)));
    for line in &shown {
        assert!(line.contains("https://api.example.test/v1/things"), "{line}");
        assert!(!line.contains("swordfish") && !line.contains("secret"), "{line}");
    }

    for (url, host) in [
        ("https://registry.example.com/@scope/name", "registry.example.com"),
        ("https://social.example/@handle", "social.example"),
        ("https://api.example/users/person@example.test/keys", "api.example"),
    ] {
        lines.0.lock().unwrap().clear();
        let _ = Http::get(url)
            .retry(2, Backoff::fixed(Duration::ZERO))
            .through(Arc::new(Busy))
            .send()
            .await;

        let retries: Vec<String> = lines
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("retrying"))
            .cloned()
            .collect();
        assert_eq!(retries.len(), 1, "{retries:?}");
        assert!(retries[0].contains(&format!("https://{host}/<redacted>")), "{}", retries[0]);
        assert!(!retries[0].contains("scope") && !retries[0].contains("handle"), "{}", retries[0]);
        assert!(!retries[0].contains("person"), "{}", retries[0]);
    }
}
