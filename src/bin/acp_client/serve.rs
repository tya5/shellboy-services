use shellboy_cgi::acp_client::{
    Launch,
    handler::{
        CheckStage, HandlerClient, TurnGrant, Work, refuse_turn, run_check, run_reply_check,
        runtime::{AgentCommand, ThreadSession, turn},
    },
};
use std::{
    collections::{HashMap, VecDeque},
    future::pending,
    io,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinSet, time::Instant};

const MAX_SESSION_LANES: usize = 256;
const RECENT_ATTEMPTS: usize = 256;
const SETTLEMENT_LIMIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Lane {
    session: Option<ThreadSession>,
    active: Option<(String, oneshot::Sender<()>)>,
    next: Option<Box<TurnGrant>>,
}

struct Settled {
    thread: String,
    attempt: String,
    session: Option<ThreadSession>,
}

type Jobs = JoinSet<io::Result<Option<Settled>>>;

pub(super) async fn run(
    owner: impl HandlerClient + Send + Sync + 'static,
    config: AgentCommand,
) -> io::Result<()> {
    run_with_session_budget(owner, config, MAX_SESSION_LANES).await
}

async fn run_with_session_budget(
    owner: impl HandlerClient + Send + Sync + 'static,
    config: AgentCommand,
    session_budget: usize,
) -> io::Result<()> {
    let owner = Arc::new(owner);
    let config = Arc::new(config);
    let mut threads = HashMap::<String, Lane>::new();
    let mut jobs = Jobs::new();
    let mut recently_settled = VecDeque::new();
    let mut stopping = None;
    // Never abandon an in-flight pull simply because a worker settled.
    let mut pull = Box::pin(owner.wait(None));
    loop {
        tokio::select! {
            biased;
            settled = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(settled) = settled.expect("nonempty set").map_err(io::Error::other)?? {
                    let lane = threads.get_mut(&settled.thread).expect("existing Thread lane");
                    lane.active = None;
                    lane.session = settled.session;
                    if stopping.as_ref().is_some_and(|(id, _)| id == &settled.attempt) {
                        stopping = None;
                        pull = Box::pin(owner.wait(None));
                    }
                    remember_settled(&mut recently_settled, settled.attempt);
                    if let Some(next) = lane.next.take() {
                        dispatch(&mut jobs, lane, *next, owner.clone(), config.clone());
                    } else if lane.session.is_none() {
                        threads.remove(&settled.thread);
                    }
                }
            }
            () = settlement_deadline(&stopping) => {
                // Timeout does not establish settlement: let Core retire the
                // handler containment; do not send a terminal receipt.
                return Err(io::Error::other("ACP cancellation did not settle"));
            }
            work = &mut pull, if stopping.is_none() => {
                match work? {
                    Work::Timeout => {},
                    Work::Cancelled { attempt_id: None } => return Err(io::Error::other("Core retired the ACP handler")),
                    Work::Cancelled { attempt_id: Some(id) } => {
                        let lane = threads.values_mut().find(|lane| lane.active.as_ref().is_some_and(|(attempt, _)| *attempt == id));
                        if let Some(lane) = lane {
                            let (_, stop) = lane.active.take().expect("matching attempt");
                            let _ = stop.send(());
                            stopping = Some((id, Instant::now() + SETTLEMENT_LIMIT));
                        } else if !recently_settled.contains(&id) {
                            return Err(io::Error::other("Core cancelled an unknown ACP attempt"));
                        }
                    }
                    Work::Check { check_id, stage } => {
                        let owner = owner.clone();
                        let config = config.clone();
                        jobs.spawn(async move {
                            let launch = Launch::new(&config.argv, &config.env);
                            let deadline = tokio::time::sleep(SETTLEMENT_LIMIT);
                            match stage {
                                CheckStage::Handshake => { run_check(&*owner, None, &check_id, launch, deadline).await?; },
                                CheckStage::Reply { prompt } => {
                                    let cwd = std::env::current_dir();
                                    let cwd = cwd.as_deref().map_err(|error| io::Error::new(error.kind(), "Cannot resolve diagnostic cwd"));
                                    run_reply_check(&*owner, &check_id, launch, cwd, prompt, deadline).await?;
                                }
                            };
                            Ok(None)
                        });
                    }
                    Work::Turn(grant) => {
                        if threads.len() >= session_budget && !threads.contains_key(&grant.thread_id) {
                            refuse_turn(&*owner, &grant.attempt_id).await?;
                            remember_settled(&mut recently_settled, grant.attempt_id);
                            pull = Box::pin(owner.wait(None));
                            continue;
                        }
                        let lane = threads.entry(grant.thread_id.clone()).or_default();
                        if let Some((active, _)) = &lane.active {
                            // The owner can publish a successor while the prior
                            // finish reply is still travelling back on the wire.
                            if *active == grant.attempt_id || lane.next.is_some() {
                                return Err(io::Error::other("Overlapping or repeated ACP grants"));
                            }
                            lane.next = Some(grant);
                        } else {
                            dispatch(&mut jobs, lane, *grant, owner.clone(), config.clone());
                        }
                    }
                }
                if stopping.is_none() { pull = Box::pin(owner.wait(None)); }
            }
        }
    }
}

fn remember_settled(recent: &mut VecDeque<String>, attempt: String) {
    if recent.len() == RECENT_ATTEMPTS {
        recent.pop_front();
    }
    recent.push_back(attempt);
}

async fn settlement_deadline(stopping: &Option<(String, Instant)>) {
    if let Some((_, deadline)) = stopping {
        tokio::time::sleep_until(*deadline).await;
    } else {
        pending().await
    }
}

fn dispatch(
    jobs: &mut Jobs,
    lane: &mut Lane,
    grant: TurnGrant,
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: Arc<AgentCommand>,
) {
    let (stop, cancel) = oneshot::channel();
    let thread = grant.thread_id.clone();
    let attempt = grant.attempt_id.clone();
    lane.active = Some((attempt.clone(), stop));
    let session = lane.session.take();
    jobs.spawn(async move {
        let session = turn(&*owner, &config, grant, session, cancel).await?;
        Ok(Some(Settled {
            thread,
            attempt,
            session,
        }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shellboy_cgi::acp_client::handler::{
        AppendReply, CheckReply, CheckReport, FinishReply, Outcome, Update,
    };
    use std::path::Path;
    use tokio::sync::{Mutex, mpsc};

    #[derive(Debug, PartialEq)]
    enum Event {
        LiveAppend(String),
        TurnFinished(String, Outcome, Option<String>),
        CheckFinished(String, CheckReport),
    }

    struct Owner {
        work: Mutex<mpsc::UnboundedReceiver<Work>>,
        events: mpsc::UnboundedSender<Event>,
        release: Mutex<Option<oneshot::Receiver<()>>>,
    }

    impl HandlerClient for Owner {
        async fn wait(&self, _: Option<&str>) -> io::Result<Work> {
            self.work
                .lock()
                .await
                .recv()
                .await
                .ok_or_else(|| io::Error::other("fixture ended"))
        }
        async fn append(
            &self,
            _: Option<&str>,
            attempt: &str,
            _: Update,
        ) -> io::Result<AppendReply> {
            self.events.send(Event::LiveAppend(attempt.into())).unwrap();
            let release = self.release.lock().await.take();
            if let Some(release) = release {
                release.await.unwrap();
            }
            Ok(AppendReply::Accepted)
        }
        async fn finish(
            &self,
            _: Option<&str>,
            attempt: &str,
            outcome: Outcome,
            session: Option<String>,
        ) -> io::Result<FinishReply> {
            self.events
                .send(Event::TurnFinished(attempt.into(), outcome, session))
                .unwrap();
            Ok(FinishReply::Reported)
        }
        async fn finish_check(
            &self,
            _: Option<&str>,
            id: &str,
            report: CheckReport,
        ) -> io::Result<CheckReply> {
            self.events
                .send(Event::CheckFinished(id.into(), report))
                .unwrap();
            Ok(CheckReply::Reported)
        }
    }

    #[tokio::test]
    async fn full_budget_and_negative_diagnostic_leave_live_lane_running() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let (release, hold) = oneshot::channel();
            let owner = Owner { work: Mutex::new(work), events, release: Mutex::new(Some(hold)) };
            let root = tempfile::tempdir().unwrap();
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
            let scenario = |file: &str, code: i32| {
                let path = root.path().join(file);
                std::fs::write(&path, json!({"exitCode":code,"prompts":{"prompt":[{"thread_identity":true}],"check":[{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"OK"}}}]}}).to_string()).unwrap();
                path
            };
            let config = AgentCommand {
                argv: vec![
                    std::env::var_os("SHELLBOY_TEST_PYTHON").unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into()),
                    "-c".into(),
                    "import os, runpy, sys; os.environ['SHELLBOY_FAKE_ACP_SCRIPT'] = sys.argv[2 if 'SHELLBOY_THREAD_ID' in os.environ else 3]; runpy.run_path(sys.argv[1], run_name='__main__')".into(),
                    fixture.into(), scenario("regular.json", 0).into(), scenario("check.json", 7).into(),
                ],
                env: std::env::vars_os().filter(|(key, _)| ["PATH", "SystemRoot", "WINDIR"].iter().any(|name| key.eq_ignore_ascii_case(name))).collect(),
            };
            let handler = run_with_session_budget(owner, config, 1);
            let drive = async {
                let grant = |thread: &str, attempt: &str, backend_session: Option<String>| {
                    serde_json::from_value::<Work>(json!({"kind":"turn","thread_id":thread,"attempt_id":attempt,"run_id":"run","turn_id":"turn","cwd":root.path(),"backend_session":backend_session,"input":[{"content":[{"type":"input_text","text":"prompt"}]}],"attachments":[]})).unwrap()
                };
                send.send(grant("held", "first", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("first".into()));
                send.send(grant("overflow", "refused", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("refused".into(), Outcome::Failed, None));
                send.send(Work::Check { check_id: "diagnostic".into(), stage: CheckStage::Reply { prompt: "check".into() } }).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::CheckFinished("diagnostic".into(), CheckReport::Reply { received_reply: false }));
                release.send(()).unwrap();
                let Event::TurnFinished(attempt, Outcome::Completed, Some(session)) = seen.recv().await.unwrap() else { panic!("live Turn did not finish") };
                assert_eq!(attempt, "first");
                send.send(grant("held", "successor", Some(session.clone()))).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("successor".into()));
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("successor".into(), Outcome::Completed, Some(session)));
                send.send(Work::Cancelled { attempt_id: None }).unwrap();
            };
            let (result, ()) = tokio::join!(handler, drive);
            assert_eq!(result.unwrap_err().to_string(), "Core retired the ACP handler");
        }).await.unwrap();
    }
}
