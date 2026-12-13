use super::*;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::{Response, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use std::{
    collections::BTreeSet,
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{net::TcpListener, sync::Notify};
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
struct FakeCore {
    messages: Mutex<BTreeMap<String, String>>,
    started: Notify,
    release: Notify,
    replied: AtomicBool,
    waiting: Notify,
    reply_ready: Notify,
}
impl Owner for FakeCore {
    async fn call(&self, args: &[&str], input: Option<&str>) -> Result<Value> {
        Ok(match args {
            ["status"] => json!({"operation_epoch":"fixture.0"}),
            [
                "--operation-id",
                id,
                "message",
                "ask",
                "--thread",
                "thread-1",
                "--text-stdin",
            ] => {
                assert!(id.starts_with("fixture.0:slack-"));
                assert_eq!(input, Some("fixture request"));
                let new = self
                    .messages
                    .lock()
                    .unwrap()
                    .insert((*id).into(), "message-1".into())
                    .is_none();
                if new {
                    self.started.notify_one();
                    self.release.notified().await;
                    // The owner saved the message but its first receipt did not reach the bridge.
                    return Err("Fixture lost first receipt");
                }
                json!({"message_id":"message-1"})
            }
            ["wait", "--conditions-stdin", "--timeout-ms", timeout] => {
                assert!(timeout.parse::<u64>().unwrap() > 0);
                let ids: Value = serde_json::from_str(input.unwrap()).unwrap();
                assert_eq!(
                    ids,
                    json!([{"type":"reply_received","message_id":"message-1"}])
                );
                self.waiting.notify_one();
                while !self.replied.load(Ordering::Acquire) {
                    self.reply_ready.notified().await;
                }
                json!({"status":"satisfied", "matched":ids, "snapshot":{"conditions":[
                    {"type":"reply", "message_id":"message-1", "state":"replied", "reply_node_id":"answer-1"}
                ]}})
            }
            ["history", "read", "--node", "answer-1", "--limit-bytes", _] => {
                assert!(self.replied.load(Ordering::Acquire));
                json!({"text":"fixture answer"})
            }
            _ => panic!("Unexpected Core command: {args:?}"),
        })
    }
}

async fn api(listener: TcpListener, socket: String, posts: mpsc::UnboundedSender<Value>) {
    while let Ok((connection, _)) = listener.accept().await {
        let socket = socket.clone();
        let posts = posts.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req: hyper::Request<Incoming>| {
                let socket = socket.clone();
                let posts = posts.clone();
                async move {
                    let body = match req.uri().path() {
                        "/api/apps.connections.open" => {
                            assert_eq!(req.headers()["authorization"], "Bearer xapp-fixture");
                            json!({"ok":true,"url":socket})
                        }
                        "/api/chat.postMessage" => {
                            assert_eq!(req.headers()["authorization"], "Bearer xoxb-fixture");
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            posts.send(serde_json::from_slice(&bytes).unwrap()).unwrap();
                            json!({"ok":true})
                        }
                        other => panic!("Unexpected path: {other}"),
                    };
                    Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(body.to_string()))))
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(connection), service)
                .await;
        });
    }
}

#[tokio::test]
async fn socket_redelivery_after_route_removal_recovers_and_posts_saved_reply() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let state = tempfile::tempdir().unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = UrlForTest::http(&listener);
        let (posts, mut posted) = mpsc::unbounded_channel();
        let api = tokio::spawn(api(listener, format!("ws://{}/", socket.local_addr().unwrap()), posts));
        let core = Arc::new(FakeCore::default());
        let start = |channels| {
        let cfg = Config { core:PathBuf::new(), data_dir:PathBuf::new(), core_config:PathBuf::new(), state_dir:state.path().into(), app_token_file:PathBuf::new(), bot_token_file:PathBuf::new(), team:"T1".into(),replay_window_hours:25,channels };
            let (core, base) = (core.clone(),base.clone());
            tokio::spawn(async move {
                let slack = slack::Slack::new("xapp-fixture".into(),"xoxb-fixture".into()).unwrap().with_fake_origin(base);
                bridge(&cfg,&slack,&*core,Store::open(&cfg.state_dir).unwrap()).await.unwrap();
            })
        };
        let first = start(BTreeMap::from([("C1".into(),"thread-1".into())]));
        let mut ws = tokio_tungstenite::accept_async(socket.accept().await.unwrap().0).await.unwrap();
        let created = format!("{}.002", state::now().unwrap());
        let event = |id, ts: &str| Message::Text(json!({"type":"events_api","envelope_id":id,"payload":{"type":"event_callback","team_id":"T1","event":{"type":"app_mention","user":"U1","channel":"C1","ts":ts,"thread_ts":"100.001","text":"fixture request"}}}).to_string().into());
        ws.send(event("first", &created)).await.unwrap();
        core.started.notified().await;
        ws.send(event("while-pending", &created)).await.unwrap();
        // Ping after redelivery proves the service read the frames while the ask is pending.
        ws.send(Message::Ping(Bytes::from_static(b"during-ask"))).await.unwrap();
        assert_eq!(ws.next().await.unwrap().unwrap(),Message::Pong(Bytes::from_static(b"during-ask")));
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        drop(ws);
        let second = start(BTreeMap::from([("C2".into(),"thread-2".into())]));
        let mut ws = tokio_tungstenite::accept_async(socket.accept().await.unwrap().0).await.unwrap();
        ws.send(event("new", &created.replace(".002", ".003"))).await.unwrap();
        let Message::Text(ack) = ws.next().await.unwrap().unwrap() else { panic!("missing ACK") };
        assert_eq!(serde_json::from_str::<Value>(&ack).unwrap(),json!({"envelope_id":"new"}));
        ws.send(event("retry", &created)).await.unwrap();
        let Message::Text(ack) = ws.next().await.unwrap().unwrap() else { panic!("missing ACK") };
        assert_eq!(serde_json::from_str::<Value>(&ack).unwrap(),json!({"envelope_id":"retry"}));
        core.waiting.notified().await;
        core.replied.store(true,Ordering::Release);
        core.reply_ready.notify_one();
        let post = posted.recv().await.unwrap();
        assert_eq!(post["channel"],"C1");
        assert_eq!(post["thread_ts"],"100.001");
        assert_eq!(post["text"],"fixture answer");
        assert_eq!(core.messages.lock().unwrap().len(),1);
        let snapshot = std::fs::read_to_string(state.path().join("chat.json")).unwrap();
        assert!(!snapshot.contains("fixture request") && !snapshot.contains("fixture answer"));
        second.abort();
        let _ = second.await;
        api.abort();
    }).await.expect("loopback Slack scenario must finish");
}

type HeldWait = (BTreeSet<String>, oneshot::Sender<Result<Value>>);
struct BatchCore(mpsc::UnboundedSender<HeldWait>);

impl Owner for BatchCore {
    async fn call(&self, args: &[&str], stdin: Option<&str>) -> Result<Value> {
        match args {
            ["wait", "--conditions-stdin", "--timeout-ms", timeout] => {
                assert!(timeout.parse::<u64>().unwrap() > 0);
                let conditions: Vec<Value> = serde_json::from_str(stdin.unwrap()).unwrap();
                let ids: BTreeSet<_> = conditions
                    .iter()
                    .map(|condition| {
                        assert_eq!(condition["type"], "reply_received");
                        condition["message_id"].as_str().unwrap().to_owned()
                    })
                    .collect();
                assert_eq!(ids.len(), conditions.len(), "duplicate Ask IDs");
                let (send, receive) = oneshot::channel();
                self.0.send((ids, send)).unwrap();
                receive.await.unwrap()
            }
            ["status"] => Ok(json!({"operation_epoch":"fixture.0"})),
            [
                "--operation-id",
                "fixture.0:slack-new",
                "message",
                "ask",
                "--thread",
                "thread-1",
                "--text-stdin",
            ] => Ok(json!({"message_id":"new-message"})),
            _ => panic!("Unexpected Core command: {args:?}"),
        }
    }
}

struct NoPost;
impl ReplyEdge for NoPost {
    type Prepared = ();
    async fn prepare_reply(&self, _: &Entry, _: &str) -> Result<()> {
        panic!("a non-reply settlement must not prepare a post")
    }
    async fn post_reply(&self, _: ()) -> Result<()> {
        panic!("a non-reply settlement must not post")
    }
}

fn waiting_entry(message: String) -> Entry {
    Entry {
        created: state::now().unwrap(),
        thread: "thread-1".into(),
        operation: format!("fixture.0:{message}"),
        channel: "C1".into(),
        parent: "100.001".into(),
        phase: Phase::Waiting { message },
    }
}

#[tokio::test]
async fn admission_replaces_one_restored_batch_and_wait_error_stops_the_worker() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    // Cross the former 64-condition shard boundary using durable checkpoints.
    let old_ids: BTreeSet<_> = (0..65).map(|i| format!("saved-{i:02}")).collect();
    for id in &old_ids {
        store.set(id.clone(), waiting_entry(id.clone())).unwrap();
    }
    let (waits, mut waiting) = mpsc::unbounded_channel::<HeldWait>();
    let (send, receive) = mpsc::channel(1);
    let driver = async {
        let (ids, mut held) = waiting.recv().await.unwrap();
        assert_eq!(ids, old_ids);
        let (ack, confirmed) = oneshot::channel();
        send.send(Event {
            request: Request {
                platform: "slack",
                key: "new".into(),
                created: state::now().unwrap(),
                channel: "C1".into(),
                parent: "100.001".into(),
                text: "fixture".into(),
                current_route: Some("thread-1".into()),
            },
            ack,
            deadline: None,
        })
        .await
        .unwrap();
        confirmed.await.unwrap();
        held.closed().await;
        let (ids, batch) = waiting.recv().await.unwrap();
        let mut expected = old_ids.clone();
        expected.insert("new-message".to_owned());
        assert_eq!(ids, expected);
        batch
            .send(Ok(json!({"status":"timeout", "matched":[]})))
            .unwrap();
        let (ids, batch) = waiting.recv().await.unwrap();
        assert_eq!(ids, expected);
        batch
            .send(Ok(json!({"status":"satisfied", "matched":[
                {"type":"reply_received", "message_id":"new-message"}
            ], "snapshot":{"conditions":[
                {"type":"reply", "message_id":"new-message", "state":"ignored"}
            ]}})))
            .unwrap();
        let (ids, batch) = waiting.recv().await.unwrap();
        assert_eq!(ids, old_ids);
        batch.send(Err("Fixture refused wait")).unwrap();
        // Keep intake open until the reply error has stopped the worker.
        send.closed().await;
    };
    let core = BatchCore(waits);
    let (result, ()) = tokio::join!(work(receive, &core, &NoPost, store, 25), driver);
    assert_eq!(result, Err("Fixture refused wait"));
    let saved = Store::open(dir.path()).unwrap();
    assert!(matches!(saved.entries["new"].phase, Phase::Finished));
    assert!(
        matches!(&saved.entries["saved-00"].phase, Phase::Waiting { message } if message == "saved-00")
    );
}

#[tokio::test]
async fn closing_chat_intake_cancels_a_held_wait_without_retiring_the_ask() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store
        .set("saved".into(), waiting_entry("saved-message".into()))
        .unwrap();
    let (waits, mut waiting) = mpsc::unbounded_channel::<HeldWait>();
    let (send, receive) = mpsc::channel(1);
    let driver = async {
        let (ids, mut batch) = waiting.recv().await.unwrap();
        assert_eq!(ids, BTreeSet::from(["saved-message".to_owned()]));
        drop(send);
        batch.closed().await;
    };
    let core = BatchCore(waits);
    let (result, ()) = tokio::join!(work(receive, &core, &NoPost, store, 25), driver);
    assert_eq!(result, Err("Chat intake ended"));
    let saved = Store::open(dir.path()).unwrap();
    assert!(
        matches!(&saved.entries["saved"].phase, Phase::Waiting { message } if message == "saved-message")
    );
}

struct UrlForTest;
impl UrlForTest {
    fn http(listener: &TcpListener) -> url::Url {
        url::Url::parse(&format!("http://{}/api/", listener.local_addr().unwrap())).unwrap()
    }
}
