use super::*;
use rsa::{
    RsaPrivateKey,
    pkcs1v15::SigningKey,
    signature::{SignatureEncoding, Signer},
    traits::PublicKeyParts,
};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct FixtureOwner {
    asked: Mutex<BTreeMap<String, String>>,
    replied: AtomicBool,
    started: tokio::sync::Notify,
    receipt: tokio::sync::Notify,
    waiting: tokio::sync::Notify,
    reply_ready: tokio::sync::Notify,
}
impl Owner for FixtureOwner {
    async fn call(&self, args: &[&str], input: Option<&str>) -> Result<Value> {
        Ok(match args {
            ["status"] => json!({"operation_epoch":"test.0"}),
            [
                "--operation-id",
                id,
                "message",
                "ask",
                "--thread",
                "target",
                "--text-stdin",
            ] => {
                assert!(id.starts_with("test.0:teams-"));
                assert_eq!(input, Some("fixture question"));
                let first = self
                    .asked
                    .lock()
                    .await
                    .insert((*id).into(), "message-1".into())
                    .is_none();
                if first {
                    self.started.notify_one();
                    self.receipt.notified().await;
                    return Err("Fixture lost first receipt");
                }
                json!({"message_id":"message-1"})
            }
            ["wait", "--conditions-stdin", "--timeout-ms", timeout] => {
                assert!(timeout.parse::<u64>().unwrap() > 0);
                let matched: Value = serde_json::from_str(input.unwrap()).unwrap();
                assert_eq!(
                    matched,
                    json!([{"type":"reply_received","message_id":"message-1"}])
                );
                self.waiting.notify_one();
                while !self.replied.load(Ordering::Acquire) {
                    self.reply_ready.notified().await;
                }
                json!({"status":"satisfied", "matched":matched, "snapshot":{"conditions":[
                    {"type":"reply", "message_id":"message-1", "state":"replied", "reply_node_id":"node-1"}
                ]}})
            }
            ["history", "read", "--node", "node-1", "--limit-bytes", _] => {
                assert!(self.replied.load(Ordering::Acquire));
                json!({"text":"fixture reply"})
            }
            _ => panic!("unexpected command {args:?}"),
        })
    }
}

async fn microsoft(
    listener: TcpListener,
    jwks: Value,
    posts: mpsc::UnboundedSender<(String, Value)>,
) {
    let fail_token_once = Arc::new(AtomicBool::new(true));
    while let Ok((stream, _)) = listener.accept().await {
        let (jwks, posts, fail_token_once) = (jwks.clone(), posts.clone(), fail_token_once.clone());
        tokio::spawn(async move {
            let handler = service_fn(move |req: hyper::Request<Incoming>| {
                let (jwks, posts, fail_token_once) =
                    (jwks.clone(), posts.clone(), fail_token_once.clone());
                async move {
                    let path = req.uri().path().to_owned();
                    let result = match path.as_str() {
                        "/keys" => jwks,
                        "/token" => {
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            let form: BTreeMap<_, _> =
                                url::form_urlencoded::parse(&bytes).into_owned().collect();
                            assert_eq!(form["grant_type"], "client_credentials");
                            assert_eq!(form["client_secret"], "fixture-only");
                            assert_eq!(form["scope"], "https://api.botframework.com/.default");
                            if fail_token_once.swap(false, Ordering::AcqRel) {
                                return Ok::<_, Infallible>(response(
                                    StatusCode::SERVICE_UNAVAILABLE,
                                ));
                            }
                            json!({"access_token":"connector-only"})
                        }
                        _ => {
                            assert_eq!(req.headers()["authorization"], "Bearer connector-only");
                            let data = req.into_body().collect().await.unwrap().to_bytes();
                            posts
                                .send((path, serde_json::from_slice(&data).unwrap()))
                                .unwrap();
                            json!({"id":"post"})
                        }
                    };
                    Ok::<_, Infallible>(Response::new(Full::new(Bytes::from(result.to_string()))))
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), handler)
                .await;
        });
    }
}

#[tokio::test]
async fn signed_mention_replays_and_restart_posts_to_original_teams_thread() {
    let key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
    let jwks = json!({"keys":[{"kid":"fixture","kty":"RSA","use":"sig","n":URL_SAFE_NO_PAD.encode(key.n().to_bytes_be()),"e":URL_SAFE_NO_PAD.encode(key.e().to_bytes_be()),"endorsements":["msteams"]}]});
    let signer = SigningKey::<Sha256>::new(key);
    tokio::time::timeout(Duration::from_secs(15),async {
        let api=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr=api.local_addr().unwrap();
        let (posts,mut posted)=mpsc::unbounded_channel();
        let fake=tokio::spawn(microsoft(api,jwks,posts));
        let base=Url::parse(&format!("http://{addr}/")).unwrap();
        let root=tempfile::tempdir().unwrap();
        let config=Config {
            core:PathBuf::new(),core_config:PathBuf::new(),data_dir:PathBuf::new(),state_dir:root.path().into(), secret_file:PathBuf::new(),listen:"127.0.0.1:0".parse().unwrap(),
            replay_window_hours:25,app_id:"11111111-1111-1111-1111-111111111111".into(),tenant:"22222222-2222-2222-2222-222222222222".into(),service_url:base.join("connector/").unwrap(),
            channels:BTreeMap::from([("19:room@thread.tacv2".into(),"target".into())]),
        };
        let owner=Arc::new(FixtureOwner::default());
        let start=|routes| async {
            let listener=TcpListener::bind(config.listen).await.unwrap();
            let endpoint=format!("http://{}/api/messages",listener.local_addr().unwrap());
            let mut instance=Teams::new(&config,"fixture-only".into()).unwrap();
            instance.keys_url=base.join("keys").unwrap();
            instance.token_url=base.join("token").unwrap();
            let store=Store::open_named(&config.state_dir,"teams-test").unwrap();
            let owner=owner.clone();
            let handle=tokio::spawn(async move { bridge(listener,Arc::new(instance),&routes,&*owner,store).await });
            (endpoint,handle)
        };
        let now=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let signed=format!("{}.{}",URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"fixture"}"#),URL_SAFE_NO_PAD.encode(json!({"iss":ISSUER,"aud":config.app_id,"nbf":now-1,"exp":now+60,"serviceurl":config.service_url}).to_string()));
        let sig=signer.sign(signed.as_bytes());
        let token=format!("{signed}.{}",URL_SAFE_NO_PAD.encode(sig.to_bytes()));
        let wrong_sig=format!("{signed}.{}",URL_SAFE_NO_PAD.encode([0_u8;256]));
        let recipient=format!("28:{}",config.app_id);
        let mention=json!({"type":"message","channelId":"msteams","serviceUrl":config.service_url,"id":"activity-1","timestamp":chrono::DateTime::from_timestamp(now as i64,0).unwrap().to_rfc3339(),"text":"fixture question",
            "conversation":{"conversationType":"channel"},"recipient":{"id":recipient},"entities":[{"type":"mention","mentioned":{"id":recipient}}],
            "channelData":{"tenant":{"id":config.tenant},"channel":{"id":"19:room@thread.tacv2"},"replyChain":{"id":"thread-root"}}});
        let (endpoint,first)=start(config.channels.clone()).await;
        let client=reqwest::Client::new();
        let request=|token:&str,value:&Value| client.post(&endpoint).bearer_auth(token).json(value);
        assert_eq!(request(&wrong_sig,&mention).send().await.unwrap().status(),StatusCode::UNAUTHORIZED);
        let mut wrong_route=mention.clone();
        wrong_route["serviceUrl"]=json!("https://wrong.example/");
        assert_eq!(request(&token,&wrong_route).send().await.unwrap().status(),StatusCode::UNAUTHORIZED);
        let mut expired=mention.clone();
        expired["id"]=json!("expired");
        expired["timestamp"]=json!(chrono::DateTime::from_timestamp(now as i64-26*3600,0).unwrap().to_rfc3339());
        assert_eq!(request(&token,&expired).send().await.unwrap().status(),StatusCode::OK);
        assert!(owner.asked.lock().await.is_empty());
        let pending = request(&token,&mention).send();
        tokio::pin!(pending);
        tokio::select! {
            _ = owner.started.notified() => {},
            result = &mut pending => panic!("HTTP completed before Core reached the ask: {result:?}"),
        }
        assert!(futures_util::poll!(&mut pending).is_pending());
        owner.receipt.notify_one();
        assert_eq!(pending.await.unwrap().status(),StatusCode::SERVICE_UNAVAILABLE);
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        let updated_routes = BTreeMap::from([("19:other@thread.tacv2".into(), "other-target".into())]);
        let (endpoint, recovered)=start(updated_routes.clone()).await;
        let request=|value:&Value| client.post(&endpoint).bearer_auth(&token).json(value);
        let mut new=mention.clone();
        new["id"]=json!("new-activity");
        assert_eq!(request(&new).send().await.unwrap().status(),StatusCode::OK);
        assert_eq!(request(&mention).send().await.unwrap().status(),StatusCode::OK);
        assert_eq!(owner.asked.lock().await.len(),1);
        owner.waiting.notified().await;
        owner.replied.store(true,Ordering::Release);
        owner.reply_ready.notify_one();
        assert!(recovered.await.unwrap().is_err());
        let saved = Store::open_named(&config.state_dir, "teams-test").unwrap();
        assert!(saved.entries.values().any(|entry| matches!(
            &entry.phase, super::super::Phase::Waiting { message } if message == "message-1"
        )));
        drop(saved);
        let (_,second)=start(updated_routes).await;
        let (path,message)=posted.recv().await.unwrap();
        assert_eq!(path,"/connector/v3/conversations/19:room@thread.tacv2/replyChains/thread-root");
        assert_eq!(message["text"],"fixture reply");
        second.abort();
        let _=second.await;
        fake.abort();
    }).await.expect("fake Bot Connector scenario must finish");
}
