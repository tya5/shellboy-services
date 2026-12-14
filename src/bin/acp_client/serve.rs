use super::relay::{Client, LaunchReplyUnresolved};
use shellboy_cgi::acp_client::{
    CheckCutoff, Launch,
    handler::{
        AttemptEnd, CheckStage, CoreRefusal, HandlerClient, TurnGrant, Work, refuse_turn,
        run_check, run_reply_check,
        runtime::{AgentCommand, ThreadSession, turn},
    },
};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, oneshot, watch},
    task::JoinSet,
};

const SETTLEMENT_LIMIT: Duration = Duration::from_secs(10);

/// The one Thread this process serves; Core starts one handler per Thread.
#[derive(Default)]
struct Lane {
    thread: Option<String>,
    session: Option<ThreadSession>,
    active: Option<String>,
    next: Option<Box<TurnGrant>>,
    fenced: Option<io::Error>,
}

struct Settled {
    result: io::Result<Option<ThreadSession>>,
}

type Jobs = JoinSet<io::Result<Option<Settled>>>;

pub(super) async fn run(owner: Client, config: AgentCommand) -> io::Result<()> {
    let owner = Arc::new(owner);
    let result = serve(owner.clone(), config, || owner.begin_shutdown()).await;
    after_cleanup(result, owner.shutdown().await)
}

async fn serve(
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: AgentCommand,
    close_relay: impl FnOnce(),
) -> io::Result<()> {
    let config = Arc::new(config);
    let mut lane = Lane::default();
    let mut jobs = Jobs::new();
    let exit_notice = Arc::new(Notify::new());
    let (stop, stopping) = watch::channel(false);
    let result = coordinate(owner, config, &mut lane, &mut jobs, exit_notice, stopping).await;

    // Admission is closed, including any retained successor. Do not abort jobs:
    // each owns its session until the direct child and observer are joined.
    close_relay();
    stop.send_replace(true);
    let mut cleanup = shutdown_sessions(lane.session).await;
    while let Some(job) = jobs.join_next().await {
        let joined = match job {
            Ok(Ok(Some(settled))) => match settled.result {
                Ok(session) => shutdown_sessions(session).await,
                Err(error) => Err(error),
            },
            Ok(Ok(None)) => Ok(()),
            Ok(Err(error)) => Err(error),
            Err(error) => Err(io::Error::other(error)),
        };
        cleanup = after_cleanup(cleanup, joined);
    }
    after_cleanup(result, cleanup)
}

async fn coordinate(
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: Arc<AgentCommand>,
    lane: &mut Lane,
    jobs: &mut Jobs,
    exit_notice: Arc<Notify>,
    stopping: watch::Receiver<bool>,
) -> io::Result<()> {
    // Never abandon an in-flight pull simply because a worker settled.
    let mut pull = Box::pin(owner.wait(None));
    let mut refused_pull = None;
    loop {
        if jobs.is_empty()
            && let Some(error) = refused_pull.take()
        {
            return Err(error);
        }
        tokio::select! {
            biased;
            () = exit_notice.notified() => {
                if lane.session.as_ref().is_some_and(ThreadSession::exited) {
                    shutdown_sessions(lane.session.take()).await?;
                }
            }
            settled = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(settled) = settled.expect("nonempty set").map_err(io::Error::other)?? {
                    let mut session = match settled.result {
                        Err(error) if error.get_ref().is_some_and(|cause|
                            cause.is::<CoreRefusal>() || cause.is::<LaunchReplyUnresolved>()) => {
                            // The observer is joined. No child was spawned and the launch
                            // receipt remains unresolved; never reissue or finish that attempt.
                            lane.fenced = Some(error);
                            if let Some(next) = lane.next.take() {
                                refuse_turn(&*owner, &next.attempt_id).await?;
                            }
                            continue;
                        }
                        result => result?,
                    };
                    if session.as_ref().is_some_and(ThreadSession::exited) {
                        session.take().expect("dead settled session").shutdown().await?;
                    }
                    lane.active = None;
                    lane.session = session;
                    if let Some(next) = lane.next.take() {
                        dispatch(jobs, lane, *next, owner.clone(), config.clone(), exit_notice.clone(), stopping.clone());
                    }
                }
            }
            work = &mut pull, if refused_pull.is_none() => {
                let work = match work {
                    Err(error) if error.get_ref().is_some_and(|cause| cause.is::<CoreRefusal>()) => {
                        // Do not replay or claim more work; already admitted Turns can settle.
                        refused_pull = Some(error);
                        continue;
                    }
                    result => result?,
                };
                match work {
                    Work::Timeout => {},
                    Work::Cancelled => return Err(io::Error::other("Core retired the ACP handler")),
                    Work::Check { check_id, stage } => {
                        let owner = owner.clone();
                        let config = config.clone();
                        let mut stopping = stopping.clone();
                        jobs.spawn(async move {
                            let env: Vec<_> = config.env.iter().filter(|(key, _)| !key.eq_ignore_ascii_case("SHELLBOY_DATA_DIR")).cloned().collect();
                            let launch = Launch::new(&config.argv, &env);
                            let deadline = async {
                                tokio::select! {
                                    biased;
                                    () = stop_requested(&mut stopping) => CheckCutoff::OwnerStopping,
                                    () = tokio::time::sleep(SETTLEMENT_LIMIT) => CheckCutoff::BudgetExpired,
                                }
                            };
                            match stage {
                                CheckStage::Handshake => { run_check(&*owner, None, &check_id, launch, deadline).await?; },
                                CheckStage::Reply { prompt } => {
                                    let cwd = std::env::current_dir();
                                    let cwd = cwd.as_deref().map_err(|error| io::Error::new(error.kind(), "Cannot resolve diagnostic cwd"));
                                    run_reply_check(&*owner, &check_id, launch, cwd, prompt, async { deadline.await; }).await?;
                                }
                            };
                            Ok(None)
                        });
                    }
                    Work::Turn(grant) => {
                        if lane.thread.get_or_insert_with(|| grant.thread_id.clone()) != &grant.thread_id {
                            return Err(io::Error::other("ACP handler was granted a Turn of another Thread"));
                        }
                        if lane.fenced.is_some() {
                            if lane.active.as_deref() != Some(&grant.attempt_id) {
                                refuse_turn(&*owner, &grant.attempt_id).await?;
                            }
                        } else if let Some(active) = &lane.active {
                            // The owner can publish a successor while the prior
                            // finish reply is still travelling back on the wire.
                            if *active == grant.attempt_id || lane.next.is_some() {
                                return Err(io::Error::other("Overlapping or repeated ACP grants"));
                            }
                            lane.next = Some(grant);
                        } else {
                            dispatch(jobs, lane, *grant, owner.clone(), config.clone(), exit_notice.clone(), stopping.clone());
                        }
                    }
                }
                pull = Box::pin(owner.wait(None));
            }
        }
    }
}

async fn shutdown_sessions(sessions: impl IntoIterator<Item = ThreadSession>) -> io::Result<()> {
    let mut result = Ok(());
    for session in sessions {
        result = after_cleanup(result, session.shutdown().await.map(|_| ()));
    }
    result
}

fn after_cleanup(result: io::Result<()>, cleanup: io::Result<()>) -> io::Result<()> {
    match (result, cleanup) {
        (Err(cause), Err(cleanup)) => Err(io::Error::other(format!(
            "{cause}; ACP shutdown: {cleanup}"
        ))),
        (result, cleanup) => result.and(cleanup),
    }
}

async fn stop_requested(stopping: &mut watch::Receiver<bool>) {
    let _ = stopping.wait_for(|stopping| *stopping).await;
}

fn dispatch(
    jobs: &mut Jobs,
    lane: &mut Lane,
    grant: TurnGrant,
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: Arc<AgentCommand>,
    exit_notice: Arc<Notify>,
    mut stopping: watch::Receiver<bool>,
) {
    let (stop, cancel) = oneshot::channel();
    let attempt = grant.attempt_id.clone();
    lane.active = Some(attempt.clone());
    let session = lane.session.take();
    jobs.spawn(async move {
        let turn = turn(owner.clone(), &config, grant, session, cancel, exit_notice);
        tokio::pin!(turn);
        let (end_observation, observation_stop) = oneshot::channel();
        let observation = owner.observe_attempt(&attempt, observation_stop);
        tokio::pin!(observation);
        let (session, observed) = tokio::select! {
            biased;
            () = stop_requested(&mut stopping) => {
                let _ = stop.send(());
                let _ = end_observation.send(());
                let (session, observed) = tokio::join!(turn, observation);
                (session, observed.map(|_| ()))
            }
            session = &mut turn => {
                let _ = end_observation.send(());
                (session, observation.await.map(|_| ()))
            }
            observed = &mut observation => {
                match observed {
                    Ok(Some(AttemptEnd::Retired)) => {
                        // The owner finished observing; a coordinator stop must
                        // still be able to cancel this Turn's remaining work.
                        let session = tokio::select! {
                            session = &mut turn => session,
                            () = stop_requested(&mut stopping) => {
                                let _ = stop.send(());
                                turn.await
                            }
                        };
                        (session, Ok(()))
                    }
                    other => {
                        let _ = stop.send(());
                        let observed = match other {
                            Ok(Some(AttemptEnd::Cancelled)) => Ok(()),
                            Ok(_) => Err(io::Error::other("Unexpected observer shutdown")),
                            Err(error) => Err(error),
                        };
                        (turn.await, observed)
                    }
                }
            }
        };
        if let Err(error) = observed {
            let cleanup = match session {
                Ok(session) => shutdown_sessions(session).await,
                Err(error) => Err(error),
            };
            return after_cleanup(Err(error), cleanup).map(|()| None);
        }
        Ok(Some(Settled { result: session }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shellboy_cgi::acp_client::handler::{
        AppendRefused, AppendReply, CheckReply, CheckReport, FinishReply, Outcome, ProcessOrigin,
        Update,
    };
    use std::path::Path;
    use tokio::sync::{Mutex, mpsc};

    #[derive(Debug, PartialEq)]
    enum Event {
        LiveAppend(String),
        TurnFinished(String, Outcome, Option<String>),
        CheckFinished(String, CheckReport),
        ObserverJoined(String),
        PullRefused,
        ProcessRetired(String),
    }

    struct Owner {
        work: Mutex<mpsc::UnboundedReceiver<Work>>,
        relay: super::super::relay::Client,
        events: mpsc::UnboundedSender<Event>,
        release: Mutex<std::collections::VecDeque<oneshot::Receiver<()>>>,
    }

    impl HandlerClient for Owner {
        async fn wait(&self, _: Option<&str>) -> io::Result<Work> {
            match self.work.lock().await.recv().await {
                Some(Work::Timeout) => {
                    let result = self.relay.wait(None).await;
                    self.events.send(Event::PullRefused).unwrap();
                    result
                }
                Some(work) => Ok(work),
                None => Err(io::Error::other("fixture ended")),
            }
        }
        async fn observe_attempt(
            &self,
            attempt: &str,
            stop: oneshot::Receiver<()>,
        ) -> io::Result<Option<AttemptEnd>> {
            let _ = stop.await;
            self.events
                .send(Event::ObserverJoined(attempt.into()))
                .unwrap();
            Ok(None)
        }
        async fn issue_process(&self, grant: &TurnGrant) -> io::Result<(String, ProcessOrigin)> {
            let attempt = grant.attempt_id.as_str();
            if attempt == "fatal-job" {
                return Err(io::Error::other("fixture fatal job"));
            }
            if matches!(
                attempt,
                "rejected-issue" | "unresolved-issue" | "blocked-successor"
            ) {
                let result = self.relay.issue_process(grant).await;
                if attempt == "unresolved-issue" {
                    let error = result.as_ref().err().expect("uncertain issue receipt");
                    let receipt = error
                        .get_ref()
                        .unwrap()
                        .downcast_ref::<CoreRefusal>()
                        .unwrap();
                    let launch = receipt
                        .launch_id
                        .as_deref()
                        .expect("qualified launch identity");
                    assert!(receipt.may_have_been_applied);
                    assert!(receipt.operation_id.starts_with("fixture.2:"));
                    assert!(launch.starts_with("fixture.2:"));
                    assert_ne!(receipt.operation_id, launch);
                }
                return result;
            }
            Ok((
                format!("fixture:{attempt}"),
                ProcessOrigin {
                    instance_id: "fixture".into(),
                    thread_id: (if matches!(attempt, "saved" | "drain-idle") {
                        "B"
                    } else {
                        "held"
                    })
                    .into(),
                    run_id: "run".into(),
                    turn_id: "turn".into(),
                    execution_id: "execution".into(),
                    token: "synthetic".into(),
                },
            ))
        }
        async fn retire_process(&self, launch: &str) -> io::Result<()> {
            if let Some(attempt) = launch.strip_prefix("fixture:drain-") {
                self.events
                    .send(Event::ProcessRetired(attempt.into()))
                    .unwrap();
            }
            Ok(())
        }
        async fn append(
            &self,
            _: Option<&str>,
            attempt: &str,
            _: Update,
        ) -> io::Result<AppendReply> {
            self.events.send(Event::LiveAppend(attempt.into())).unwrap();
            if attempt == "refused-append" {
                return Err(io::Error::other(AppendRefused {
                    code: "invalid_argument".into(),
                    message: Some("Agent output exceeds attempt limit".into()),
                }));
            }
            let release = self.release.lock().await.pop_front();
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
            _failure_reason: Option<shellboy_cgi::acp_client::handler::FailureReason>,
            _observation: shellboy_cgi::acp_client::handler::FinishObservation,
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
            if id == "lost-handshake" {
                Err(io::Error::from(io::ErrorKind::UnexpectedEof))
            } else {
                Ok(CheckReply::Reported)
            }
        }
    }

    const RELAY_REFUSALS: &str = r#"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    assert ':' not in request['operation_id']
    command = request['command']
    args = request['args']
    operation = 'fixture.2:'+request['operation_id']
    details = dict(operation_id=operation)
    if command == 'agent.process.issue':
        assert ':' not in args['launch_id']
        record = args['attempt_id']
        assert record in ('rejected-issue', 'unresolved-issue')
        if record == 'rejected-issue':
            code = 'invalid_state'
            details['request_may_have_been_applied'] = False
        else:
            code = 'io_failed'
            details['request_may_have_been_applied'] = True
            details['launch_id'] = 'fixture.2:'+args['launch_id']
    else:
        assert command == 'agent.turn.wait' and 'attempt_id' not in args
        record = 'pull'
        code = 'storage_limit'
        details.update(reason='operation_epoch_rolled', request_may_have_been_applied=False)
    with open('requests', 'a') as audit:
        audit.write(record+'\n')
    print(json.dumps(dict(protocol_version=request['protocol_version'],
        operation_id=operation, ok=False, error=dict(code=code, details=details))), flush=True)
"#;

    fn grant(
        thread: &str,
        attempt: &str,
        prompt: &str,
        backend_session: Option<String>,
        cwd: &Path,
    ) -> Work {
        serde_json::from_value(json!({"kind":"turn","thread_id":thread,"attempt_id":attempt,"run_id":"run","turn_id":"turn","cwd":cwd,"backend_session":backend_session,"input":[{"content":[{"type":"input_text","text":prompt}]}],"attachments":[]})).unwrap()
    }

    /// Fake agent whose `idle` prompt completes and whose `held` prompt never does.
    fn idle_and_held_agent(root: &Path) -> AgentCommand {
        let path = root.join("scenario.json");
        std::fs::write(
            &path,
            json!({"prompts":{
                "idle":[{"thread_identity":true}],
                "held":[{"thread_identity":true},{"quiet":true}]
            }})
            .to_string(),
        )
        .unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
        AgentCommand {
            argv: vec![
                std::env::var_os("SHELLBOY_TEST_PYTHON")
                    .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into()),
                fixture.into(),
            ],
            env: std::env::vars_os()
                .filter(|(key, _)| {
                    ["PATH", "SystemRoot", "WINDIR"]
                        .iter()
                        .any(|name| key.eq_ignore_ascii_case(name))
                })
                .chain([("SHELLBOY_FAKE_ACP_SCRIPT".into(), path.into())])
                .collect(),
        }
    }

    #[tokio::test]
    async fn refused_and_unresolved_launches_fail_their_turns_and_a_refused_pull_ends_the_process()
    {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let root = tempfile::tempdir().unwrap();
            let relay = super::super::relay::Client::scripted(root.path(), RELAY_REFUSALS).unwrap();
            let owner = Owner {
                work: Mutex::new(work),
                relay,
                events,
                release: Mutex::default(),
            };
            let handler = serve(Arc::new(owner), idle_and_held_agent(root.path()), || {});
            let drive = async {
                send.send(grant("held", "rejected-issue", "idle", None, root.path()))
                    .unwrap();
                assert_eq!(
                    seen.recv().await.unwrap(),
                    Event::TurnFinished("rejected-issue".into(), Outcome::Failed, None)
                );
                assert_eq!(
                    seen.recv().await.unwrap(),
                    Event::ObserverJoined("rejected-issue".into())
                );
                send.send(grant("held", "unresolved-issue", "idle", None, root.path()))
                    .unwrap();
                assert_eq!(
                    seen.recv().await.unwrap(),
                    Event::ObserverJoined("unresolved-issue".into())
                );
                // The unresolved launch fences the lane: nothing else is issued for it.
                send.send(grant(
                    "held",
                    "blocked-successor",
                    "idle",
                    None,
                    root.path(),
                ))
                .unwrap();
                assert_eq!(
                    seen.recv().await.unwrap(),
                    Event::TurnFinished("blocked-successor".into(), Outcome::Failed, None)
                );
                send.send(Work::Timeout).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::PullRefused);
            };
            let (result, ()) = tokio::join!(handler, drive);
            let error = result.unwrap_err();
            let refusal = error
                .get_ref()
                .unwrap()
                .downcast_ref::<CoreRefusal>()
                .unwrap();
            assert!(!refusal.may_have_been_applied);
            assert_eq!(refusal.reason.as_deref(), Some("operation_epoch_rolled"));
            let requests = std::fs::read_to_string(root.path().join("requests")).unwrap();
            assert!(
                requests
                    .lines()
                    .eq(["rejected-issue", "unresolved-issue", "pull"]),
                "expected one request per issue and one refused pull, got {requests:?}"
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn diagnostic_and_successor_leave_the_live_turn_running() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let (release, hold) = oneshot::channel();
            let (release_successor, hold_successor) = oneshot::channel();
            let root = tempfile::tempdir().unwrap();
            let relay = super::super::relay::Client::scripted(root.path(), RELAY_REFUSALS).unwrap();
            let owner = Owner { work: Mutex::new(work), relay, events, release: Mutex::new([hold, hold_successor].into()) };
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
            let scenario = |file: &str, code: i32| {
                let path = root.path().join(file);
                std::fs::write(&path, json!({"exitCode":code,"savedSessionId":"fake-session-1","prompts":{"prompt":[{"thread_identity":true}],"check":[{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"OK"}}}]}}).to_string()).unwrap();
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
            let handler = serve(Arc::new(owner), config, || {});
            let drive = async {
                send.send(grant("held", "first", "prompt", None, root.path())).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("first".into()));
                send.send(Work::Check { check_id: "diagnostic".into(), stage: CheckStage::Reply { prompt: "check".into() } }).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::CheckFinished("diagnostic".into(), CheckReport::Reply { received_reply: true }));
                send.send(Work::Check { check_id: "lost-handshake".into(), stage: CheckStage::Handshake }).unwrap();
                assert!(matches!(seen.recv().await.unwrap(), Event::CheckFinished(id, CheckReport::Handshake { .. }) if id == "lost-handshake"));
                release.send(()).unwrap();
                let Event::TurnFinished(attempt, Outcome::Completed, Some(session)) = seen.recv().await.unwrap() else { panic!("live Turn did not finish") };
                assert_eq!(attempt, "first");
                send.send(grant("held", "successor", "prompt", Some(session.clone()), root.path())).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("first".into()));
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("successor".into()));
                send.send(Work::Timeout).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::PullRefused);
                release_successor.send(()).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("successor".into(), Outcome::Completed, Some(session)));
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("successor".into()));
            };
            let (result, ()) = tokio::join!(handler, drive);
            // The refused pull ends the process only after the admitted Turn settled.
            let error = result.unwrap_err();
            assert!(error.get_ref().unwrap().is::<CoreRefusal>());
        }).await.unwrap();
    }

    #[tokio::test]
    async fn refused_append_fails_that_turn_and_the_next_turn_runs() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let root = tempfile::tempdir().unwrap();
            let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
            let owner = Arc::new(Owner { work: Mutex::new(work), relay, events, release: Mutex::default() });
            let handler = serve(owner.clone(), idle_and_held_agent(root.path()), || {});
            let drive = async {
                send.send(grant("held", "refused-append", "held", None, root.path())).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("refused-append".into()));
                assert!(matches!(seen.recv().await.unwrap(), Event::TurnFinished(id, Outcome::Failed, _) if id == "refused-append"));
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("refused-append".into()));
                send.send(grant("held", "again", "idle", None, root.path())).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("again".into()));
                assert!(matches!(seen.recv().await.unwrap(), Event::TurnFinished(id, Outcome::Completed, Some(_)) if id == "again"));
                send.send(Work::Cancelled).unwrap();
            };
            let (result, ()) = tokio::join!(handler, drive);
            // Only the owner's retirement ends the process.
            assert_eq!(result.unwrap_err().to_string(), "Core retired the ACP handler");
            owner.relay.shutdown().await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_turn_of_another_thread_is_a_protocol_failure() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let root = tempfile::tempdir().unwrap();
            let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
            let owner = Arc::new(Owner { work: Mutex::new(work), relay, events, release: Mutex::default() });
            let handler = serve(owner.clone(), idle_and_held_agent(root.path()), || {});
            let drive = async {
                send.send(grant("B", "saved", "idle", None, root.path())).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("saved".into()));
                assert!(matches!(seen.recv().await.unwrap(), Event::TurnFinished(id, Outcome::Completed, Some(_)) if id == "saved"));
                send.send(grant("other", "intruder", "idle", None, root.path())).unwrap();
            };
            let (result, ()) = tokio::join!(handler, drive);
            assert!(result.unwrap_err().to_string().contains("another Thread"));
            owner.relay.shutdown().await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn owner_stop_and_fatal_job_join_active_and_idle_children() {
        tokio::time::timeout(Duration::from_secs(20), async {
            // An idle session and an active one, each stopped by the owner or a fatal job.
            for (thread, attempt, prompt, fatal) in [("B", "drain-idle", "idle", false), ("B", "drain-idle", "idle", true), ("held", "drain-held", "held", false)] {
                let (send, work) = mpsc::unbounded_channel();
                let (events, mut seen) = mpsc::unbounded_channel();
                let root = tempfile::tempdir().unwrap();
                let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
                let owner = Arc::new(Owner { work: Mutex::new(work), relay, events, release: Mutex::default() });
                let handler = serve(owner.clone(), idle_and_held_agent(root.path()), || {});
                let drive = async {
                    send.send(grant(thread, attempt, prompt, None, root.path())).unwrap();
                    assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend(attempt.into()));
                    if prompt == "idle" {
                        assert!(matches!(seen.recv().await.unwrap(), Event::TurnFinished(id, Outcome::Completed, Some(_)) if id == attempt));
                        assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined(attempt.into()));
                    }
                    send.send(if fatal { grant(thread, "fatal-job", "idle", None, root.path()) } else { Work::Cancelled }).unwrap();
                };
                let (result, ()) = tokio::join!(handler, drive);
                assert!(result.is_err());
                let remaining: Vec<_> = std::iter::from_fn(|| seen.try_recv().ok()).collect();
                let process = attempt.strip_prefix("drain-").unwrap();
                assert!(remaining.contains(&Event::ProcessRetired(process.into())), "{remaining:?}");
                if prompt == "held" {
                    assert!(remaining.contains(&Event::ObserverJoined(attempt.into())), "{remaining:?}");
                    assert!(remaining.iter().any(|event| matches!(event, Event::TurnFinished(id, Outcome::Cancelled, _) if id == attempt)), "{remaining:?}");
                }
                owner.relay.shutdown().await.unwrap();
            }
        }).await.unwrap();
    }
}
