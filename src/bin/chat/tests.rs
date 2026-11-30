use super::*;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::{Response, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use std::{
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
            ["wait", "--conditions-json", conditions, "--timeout-ms", _] => {
                let ids: Value = serde_json::from_str(conditions).unwrap();
                assert_eq!(
                    ids,
                    json!([{"type":"reply_received","message_id":"message-1"}])
                );
                json!({"matched":if self.replied.load(Ordering::Acquire) { ids } else { json!([]) }})
            }
            ["message", "get", "--message", "message-1"] => {
                json!({"reply":{"state":"replied","node_id":"answer-1"}})
            }
            ["history", "read", "--node", "answer-1", "--limit-bytes", _] => {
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
        core.replied.store(true,Ordering::Release);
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

struct UrlForTest;
impl UrlForTest {
    fn http(listener: &TcpListener) -> url::Url {
        url::Url::parse(&format!("http://{}/api/", listener.local_addr().unwrap())).unwrap()
    }
}

#[tokio::test]
async fn expired_finished_receipts_free_capacity_without_readmitting_old_mentions() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        core: PathBuf::new(),
        core_config: PathBuf::new(),
        data_dir: PathBuf::new(),
        state_dir: dir.path().into(),
        app_token_file: PathBuf::new(),
        bot_token_file: PathBuf::new(),
        team: "T1".into(),
        replay_window_hours: 25,
        channels: BTreeMap::from([("C1".into(), "thread-1".into())]),
    };
    let core = FakeCore::default();
    let mut store = Store::open(dir.path()).unwrap();
    let now = 200_000;
    let old = now - 25 * 3600;
    let old_ts = format!("{old}.001");
    let mention = |ts: &str| {
        slack::normalize(&cfg, &json!({"type":"event_callback","team_id":"T1","event":{"type":"app_mention","user":"U1","channel":"C1","ts":ts,"text":"fixture request"}})).unwrap().unwrap()
    };
    let old_request = mention(&old_ts);
    let entry = |phase| Entry {
        created: old,
        thread: "thread-1".into(),
        operation: "test.0:saved".into(),
        channel: "C1".into(),
        parent: "100.001".into(),
        phase,
    };
    let mut entries: BTreeMap<_, _> = (0..state::MAX_ENTRIES - 4)
        .map(|index| (index.to_string(), entry(Phase::Finished)))
        .collect();
    entries.extend([
        (old_request.key.clone(), entry(Phase::Finished)),
        ("admitting".into(), entry(Phase::Admitting)),
        (
            "waiting".into(),
            entry(Phase::Waiting {
                message: "waiting-id".into(),
            }),
        ),
        (
            "uncertain".into(),
            entry(Phase::Posting {
                message: "uncertain-id".into(),
            }),
        ),
    ]);
    store.seed_fixture(entries).unwrap();
    let store = Mutex::new(store);
    let fresh = format!("{now}.001");
    core.release.notify_one();
    assert_eq!(
        admit(&core, &store, mention(&fresh), now, cfg.replay_window_hours).await,
        Err("Fixture lost first receipt")
    );
    assert_eq!(
        admit(&core, &store, mention(&fresh), now, cfg.replay_window_hours).await,
        Ok(())
    );
    drop(store);
    let store = Mutex::new(Store::open(dir.path()).unwrap());
    admit(&core, &store, old_request, now, 48).await.unwrap();
    let store = store.into_inner().unwrap();
    assert_eq!(core.messages.lock().unwrap().len(), 1);
    assert!(matches!(store.entries["admitting"].phase, Phase::Admitting));
    assert!(matches!(
        store.entries["waiting"].phase,
        Phase::Waiting { .. }
    ));
    assert!(matches!(
        store.entries["uncertain"].phase,
        Phase::Posting { .. }
    ));
}
