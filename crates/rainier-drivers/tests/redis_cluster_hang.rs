//! A cluster node that hangs must not wedge the client for good.
//!
//! What happened to identity on 2026-11-30: a Kubernetes node hung with two
//! Valkey cluster members on it. The node did not close its sockets; it just
//! stopped answering. The cluster client had no response timeout, so every
//! command to it — and, through the cluster client's slot-refresh lock, every
//! command behind those — waited for an answer that never came. Five identity
//! replicas stayed wedged after Valkey had failed over, until somebody
//! restarted them.
//!
//! The fake node here speaks just enough RESP to be a one-node cluster that
//! owns every slot, and can be told to go silent, the way the hung node did.
//! Run with `cargo test -p rainier-drivers --features redis-cluster`.

#![cfg(feature = "redis-cluster")]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rainier_drivers::{RedisClient, RedisConnector, RedisSettings};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// A one-node cluster on 127.0.0.1 that can be made to stop answering.
struct FakeNode {
    url: String,
    silent: Arc<AtomicBool>,
    connections: Arc<AtomicUsize>,
    serving: tokio::task::JoinHandle<()>,
}

impl FakeNode {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let silent = Arc::new(AtomicBool::new(false));
        let connections = Arc::new(AtomicUsize::new(0));

        let serving = {
            let silent = Arc::clone(&silent);
            let connections = Arc::clone(&connections);
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    connections.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(serve(socket, port, Arc::clone(&silent)));
                }
            })
        };

        Self { url: format!("redis://127.0.0.1:{port}/"), silent, connections, serving }
    }

    fn go_silent(&self) {
        self.silent.store(true, Ordering::SeqCst);
    }

    fn answer_again(&self) {
        self.silent.store(false, Ordering::SeqCst);
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

impl Drop for FakeNode {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

/// Read one RESP command: `*n`, then `n` bulk strings.
async fn read_command<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Option<Vec<String>> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        if let Some(count) = line.trim().strip_prefix('*').and_then(|n| n.parse::<usize>().ok()) {
            let mut arguments = Vec::with_capacity(count);
            for _ in 0..count {
                line.clear();
                reader.read_line(&mut line).await.ok()?;
                let len: usize = line.trim().strip_prefix('$')?.parse().ok()?;
                let mut payload = vec![0; len + 2];
                reader.read_exact(&mut payload).await.ok()?;
                payload.truncate(len);
                arguments.push(String::from_utf8_lossy(&payload).into_owned());
            }
            return Some(arguments);
        }
    }
}

/// Every slot on this one node; `GET k` answers `k`, so a reply that arrived
/// for a different command would show.
async fn serve(socket: tokio::net::TcpStream, port: u16, silent: Arc<AtomicBool>) {
    let (reading, mut writing) = socket.into_split();
    let mut reader = BufReader::new(reading);

    while let Some(command) = read_command(&mut reader).await {
        // Hung: read everything, say nothing. The socket stays open, which is
        // the case a refused connection would not have exercised.
        if silent.load(Ordering::SeqCst) {
            continue;
        }

        let name = command.first().map(|c| c.to_ascii_uppercase()).unwrap_or_default();
        let reply = match name.as_str() {
            "CLUSTER" if command.get(1).is_some_and(|s| s.eq_ignore_ascii_case("SLOTS")) => {
                format!("*1\r\n*3\r\n:0\r\n:16383\r\n*2\r\n$9\r\n127.0.0.1\r\n:{port}\r\n")
            }
            "PING" => "+PONG\r\n".to_string(),
            "GET" => {
                let key = command.get(1).cloned().unwrap_or_default();
                format!("${}\r\n{key}\r\n", key.len())
            }
            _ => "+OK\r\n".to_string(),
        };
        if writing.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// What identity declares, less the response timeout: the point is that the
/// deadline holds even where the client's own timeout was never set, which
/// was the case in production.
fn settings() -> RedisSettings {
    RedisSettings::new()
        .connect_timeout(Duration::from_millis(250))
        .command_deadline(Duration::from_millis(400))
}

async fn get(client: &RedisClient, key: &str) -> rainier_support::Result<Option<Vec<u8>>> {
    // A backstop well beyond the deadline, so a regression fails the test
    // rather than hanging it.
    tokio::time::timeout(Duration::from_secs(10), client.get(key))
        .await
        .expect("a call must fail at its deadline, not hang")
}

#[tokio::test]
async fn a_node_that_stops_answering_fails_calls_fast_and_is_recovered_from() {
    let node = FakeNode::start().await;
    let connector = RedisConnector::open_cluster_with([node.url.clone()], settings()).unwrap();
    let client = RedisClient::connect(&connector).await.unwrap();

    assert_eq!(get(&client, "before").await.unwrap(), Some(b"before".to_vec()));
    let opened_before = node.connections();

    // The node hangs. Every call fails, and fails at the deadline.
    node.go_silent();
    for _ in 0..3 {
        let started = Instant::now();
        let err = get(&client, "during").await.expect_err("a silent node cannot answer");
        assert_eq!(err.status(), 503, "{}", err.message());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "took {:?}: {}",
            started.elapsed(),
            err.message()
        );
    }

    // It comes back — as Valkey did, three primaries serving every slot. The
    // client must find that out by itself, with no restart: by replacing the
    // connection the hung calls were stuck on.
    node.answer_again();
    let recovered = async {
        loop {
            if let Ok(value) = client.get("after").await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let value = tokio::time::timeout(Duration::from_secs(10), recovered)
        .await
        .expect("the client should recover once the node answers again");
    assert_eq!(value, Some(b"after".to_vec()));

    assert!(
        node.connections() > opened_before,
        "recovery should have opened a fresh connection rather than reusing the wedged one"
    );
}

#[tokio::test]
async fn a_cluster_that_never_answers_fails_the_open_at_the_deadline() {
    let node = FakeNode::start().await;
    node.go_silent();

    let connector = RedisConnector::open_cluster_with([node.url.clone()], settings()).unwrap();
    let started = Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(10), RedisClient::connect(&connector))
        .await
        .expect("opening must fail at the deadline, not hang")
        .expect_err("a silent seed cannot be connected to");
    assert_eq!(err.status(), 503, "{}", err.message());
    assert!(started.elapsed() < Duration::from_secs(3), "took {:?}", started.elapsed());
}
