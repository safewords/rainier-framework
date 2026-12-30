//! A cluster node that comes back at another address must be left behind.
//!
//! Restarted elsewhere, a node keeps its name in the cluster and changes its
//! address. The client learns the new one from the first command that is
//! redirected, but it went on dialling the old one about once a second for the
//! life of the process, for two reasons: it repairs a lost connection for as
//! long as its slot map names the address, and the slot map is read again only
//! when a command goes wrong. And a [`RedisClient`] that had replaced its
//! connection still held the first one, which did the same with nobody using
//! it. Nothing failed, but the log said a node could not be reached for hours.
//!
//! Run with `cargo test -p rainier-drivers --features redis-cluster`.

#![cfg(feature = "redis-cluster")]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rainier_drivers::{RedisClient, RedisConnector, RedisSettings};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// The ports of each shard, its primary first: what every node answers
/// `CLUSTER SLOTS` with.
type Topology = Arc<Mutex<[Vec<u16>; 2]>>;

/// The first slot of the second shard. `a` is in slot 15495 and `b` in 3300, so
/// each shard has one of them.
const SPLIT: u16 = 8192;

/// One node: its address, who is connected, and whether it answers.
struct Node {
    port: u16,
    dials: Arc<AtomicUsize>,
    open: Arc<AtomicUsize>,
    silent: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
    dropping: tokio::sync::watch::Sender<bool>,
}

impl Node {
    async fn start(shard: usize, topology: &Topology) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (dropping, dropped) = tokio::sync::watch::channel(false);
        let node = Self {
            port: listener.local_addr().unwrap().port(),
            dials: Arc::default(),
            open: Arc::default(),
            silent: Arc::default(),
            gone: Arc::default(),
            dropping,
        };
        let (dials, open) = (Arc::clone(&node.dials), Arc::clone(&node.open));
        let (silent, gone) = (Arc::clone(&node.silent), Arc::clone(&node.gone));
        let topology = Arc::clone(topology);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                dials.fetch_add(1, Ordering::SeqCst);
                if gone.load(Ordering::SeqCst) {
                    continue;
                }
                let (open, silent) = (Arc::clone(&open), Arc::clone(&silent));
                let (topology, mut dropped) = (Arc::clone(&topology), dropped.clone());
                tokio::spawn(async move {
                    open.fetch_add(1, Ordering::SeqCst);
                    tokio::select! {
                        () = serve(socket, shard, topology, silent) => {}
                        _ = dropped.wait_for(|gone| *gone) => {}
                    }
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        node
    }

    /// Its sockets close and nothing answers here again. The port stays taken,
    /// so every later attempt is counted.
    fn leave(&self) {
        self.gone.store(true, Ordering::SeqCst);
        self.dropping.send(true).unwrap();
    }

    fn dials(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }

    fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }
}

/// Read one RESP command: `*n`, then `n` bulk strings.
async fn read_command<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Option<Vec<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line).await.ok()? == 0 {
        return None;
    }
    let count: usize = line.trim().strip_prefix('*')?.parse().ok()?;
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
    Some(arguments)
}

/// `GET a` belongs to the second shard and any other key to the first; the
/// wrong node answers with where to go, as a cluster does.
async fn serve(
    socket: tokio::net::TcpStream,
    shard: usize,
    topology: Topology,
    silent: Arc<AtomicBool>,
) {
    let (reading, mut writing) = socket.into_split();
    let mut reader = BufReader::new(reading);
    while let Some(command) = read_command(&mut reader).await {
        if silent.load(Ordering::SeqCst) {
            continue;
        }
        let shards = topology.lock().unwrap().clone();
        let reply = match command[0].to_ascii_uppercase().as_str() {
            "CLUSTER" => {
                use std::fmt::Write as _;
                let mut slots = "*2\r\n".to_string();
                for (nodes, (from, to)) in shards.iter().zip([(0, SPLIT - 1), (SPLIT, 16383)]) {
                    let _ = write!(slots, "*{}\r\n:{from}\r\n:{to}\r\n", 2 + nodes.len());
                    for port in nodes {
                        let _ = write!(slots, "*2\r\n$9\r\n127.0.0.1\r\n:{port}\r\n");
                    }
                }
                slots
            }
            "PING" => "+PONG\r\n".to_string(),
            "GET" => {
                let (key, owner, slot) = match command[1].as_str() {
                    "a" => ("a", 1, 15495),
                    _ => ("b", 0, 3300),
                };
                if owner == shard {
                    format!("$1\r\n{key}\r\n")
                } else {
                    format!("-MOVED {slot} 127.0.0.1:{}\r\n", shards[owner][0])
                }
            }
            _ => "+OK\r\n".to_string(),
        };
        if writing.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
    }
}

async fn both_shards_answer(client: &RedisClient) {
    for key in ["a", "b"] {
        tokio::time::timeout(Duration::from_secs(10), async {
            while client.get(key).await.ok().flatten().as_deref() != Some(key.as_bytes()) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("`{key}` should be answered without a restart"));
    }
}

/// The shard keeps answering through its other member, so no command is ever
/// redirected and the client has no reason to read the slot map again.
#[tokio::test]
async fn the_old_address_of_a_node_that_moved_is_given_up_on() {
    let topology: Topology = Arc::default();
    let first = Node::start(0, &topology).await;
    let moving = Node::start(1, &topology).await;
    let replica = Node::start(1, &topology).await;
    *topology.lock().unwrap() = [vec![first.port], vec![moving.port, replica.port]];

    let connector =
        RedisConnector::open_cluster([format!("redis://127.0.0.1:{}/", first.port)]).unwrap();
    let client = RedisClient::connect(&connector).await.unwrap();
    both_shards_answer(&client).await;

    // The replica takes over, and the node comes back somewhere else.
    let moved = Node::start(1, &topology).await;
    *topology.lock().unwrap() = [vec![first.port], vec![replica.port, moved.port]];
    moving.leave();
    both_shards_answer(&client).await;

    // Two dials a second apart are the client still trying.
    let quiet = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let before = moving.dials();
            tokio::time::sleep(Duration::from_millis(2500)).await;
            if moving.dials() == before {
                return;
            }
        }
    });
    quiet.await.expect("the address the node left must not be dialled for ever");
    both_shards_answer(&client).await;
}

/// The only member of a shard moves: the commands have to follow it.
#[tokio::test]
async fn commands_follow_a_node_to_its_new_address() {
    let topology: Topology = Arc::default();
    let first = Node::start(0, &topology).await;
    let moving = Node::start(1, &topology).await;
    *topology.lock().unwrap() = [vec![first.port], vec![moving.port]];

    let connector =
        RedisConnector::open_cluster([format!("redis://127.0.0.1:{}/", first.port)]).unwrap();
    let client = RedisClient::connect(&connector).await.unwrap();
    both_shards_answer(&client).await;

    moving.leave();
    // Longer than the client goes on trying the old address, with commands
    // failing all the while.
    let _ = tokio::time::timeout(Duration::from_secs(9), async {
        loop {
            let _ = client.get("a").await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;

    let moved = Node::start(1, &topology).await;
    topology.lock().unwrap()[1] = vec![moved.port];
    both_shards_answer(&client).await;
}

/// The connection a client opened first is let go once it is replaced.
#[tokio::test]
async fn a_replaced_connection_is_closed() {
    let topology: Topology = Arc::default();
    let only = Node::start(0, &topology).await;
    *topology.lock().unwrap() = [vec![only.port], vec![only.port]];

    let connector = RedisConnector::open_cluster_with(
        [format!("redis://127.0.0.1:{}/", only.port)],
        RedisSettings::new().command_deadline(Duration::from_millis(300)),
    )
    .unwrap();
    let client = RedisClient::connect(&connector).await.unwrap();
    client.get("b").await.unwrap();
    let held = only.open();

    // Older than a connection a failure is too soon to replace.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    only.silent.store(true, Ordering::SeqCst);
    client.get("b").await.expect_err("a silent node cannot answer");
    only.silent.store(false, Ordering::SeqCst);
    let dials = only.dials();
    client.get("b").await.unwrap();
    assert!(only.dials() > dials, "a fresh connection was opened");

    tokio::time::timeout(Duration::from_secs(5), async {
        while only.open() > held {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the first connection should be closed, not kept beside the new one");
}

/// While no connection is open, the one a caller takes is opened by its first
/// command and is the client's from then on.
#[tokio::test]
async fn a_connection_taken_while_none_is_open_opens_itself() {
    let topology: Topology = Arc::default();
    let only = Node::start(0, &topology).await;
    *topology.lock().unwrap() = [vec![only.port], vec![only.port]];
    let connector = RedisConnector::open_cluster_with(
        [format!("redis://127.0.0.1:{}/", only.port)],
        RedisSettings::new().command_deadline(Duration::from_millis(300)),
    )
    .unwrap();
    let client = RedisClient::connect(&connector).await.unwrap();

    tokio::time::sleep(Duration::from_millis(1100)).await;
    only.silent.store(true, Ordering::SeqCst);
    client.get("b").await.expect_err("a silent node cannot answer");
    only.silent.store(false, Ordering::SeqCst);

    let mut get = rainier_drivers::redis_client::cmd("GET");
    get.arg("b");
    let answer: Option<String> = client.connection().query(&get).await.unwrap();
    assert_eq!(answer.as_deref(), Some("b"));
    let dials = only.dials();
    client.get("b").await.unwrap();
    assert_eq!(only.dials(), dials, "the client goes on with that connection");
}
