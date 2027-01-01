use super::relay::{Client, LaunchReplyUnresolved};
use shellboy_cgi::acp_client::{
    CheckCutoff, Launch,
    handler::{
        AttemptEnd, CheckStage, CoreRefusal, HandlerClient, TurnGrant, Work, refuse_turn,
        run_check, run_reply_check,
        runtime::{AgentCommand, CycleOwner, IdleSignal, ThreadSession, turn},
    },
};
use std::{collections::HashMap, io, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
};

const MAX_SESSION_LANES: usize = 256;
const SETTLEMENT_LIMIT: Duration = Duration::from_secs(10);

enum Lane {
    Active {
        attempt: String,
        next: Option<Box<TurnGrant>>,
    },
    Idle(oneshot::Sender<()>),
    Handoff(Box<TurnGrant>),
    Retiring,
    Fenced(String),
}

struct Settled {
    thread: String,
    result: io::Result<Option<ThreadSession>>,
}

type Jobs = JoinSet<io::Result<Option<Settled>>>;

pub(super) async fn run(owner: Client, config: AgentCommand) -> io::Result<()> {
    let owner = Arc::new(owner);
    let result = run_with_session_budget(owner.clone(), config, MAX_SESSION_LANES, || {
        owner.begin_shutdown()
    })
    .await;
    after_cleanup(result, owner.shutdown().await)
}

async fn run_with_session_budget(
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: AgentCommand,
    session_budget: usize,
    close_relay: impl FnOnce(),
) -> io::Result<()> {
    let config = Arc::new(config);
    let mut threads = HashMap::<String, Lane>::new();
    let mut jobs = Jobs::new();
    let (stop, stopping) = watch::channel(false);
    let result = coordinate(
        owner,
        config,
        session_budget,
        &mut threads,
        &mut jobs,
        stopping,
    )
    .await;

    // Admission is closed, including any retained successor. Do not abort jobs:
    // each owns its session until the direct child and observer are joined.
    close_relay();
    stop.send_replace(true);
    drop(threads);
    let mut cleanup = Ok(());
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
    session_budget: usize,
    threads: &mut HashMap<String, Lane>,
    jobs: &mut Jobs,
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
            settled = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(settled) = settled.expect("nonempty set").map_err(io::Error::other)?? {
                    let prior = threads.remove(&settled.thread).expect("settled lane exists");
                    let (attempt, next) = match prior {
                        Lane::Active { attempt, next } => (Some(attempt), next),
                        Lane::Handoff(next) => (None, Some(next)),
                        Lane::Idle(_) | Lane::Retiring => (None, None),
                        Lane::Fenced(_) => unreachable!("fenced lane has no job"),
                    };
                    let session = match settled.result {
                        Err(error) if error.get_ref().is_some_and(|cause|
                            cause.is::<CoreRefusal>() || cause.is::<LaunchReplyUnresolved>()) => {
                            // No child was spawned; do not reissue the unresolved launch.
                            threads.insert(settled.thread, Lane::Fenced(attempt.expect("launching attempt")));
                            if let Some(next) = next {
                                refuse_turn(&*owner, &next.attempt_id).await?;
                            }
                            continue;
                        }
                        result => result?,
                    };
                    if let Some(next) = next {
                        let lane = dispatch(jobs, session, *next, owner.clone(), config.clone(), stopping.clone());
                        threads.insert(settled.thread, lane);
                    } else if let Some(session) = session {
                        if refused_pull.is_some() {
                            session.shutdown().await?;
                        } else {
                            let lane = idle(jobs, settled.thread.clone(), session, owner.clone(), stopping.clone());
                            threads.insert(settled.thread, lane);
                        }
                    }
                }
            }
            work = &mut pull, if refused_pull.is_none() => {
                let work = match work {
                    Err(error) if error.get_ref().is_some_and(|cause| cause.is::<CoreRefusal>()) => {
                        // Do not replay or claim more work; already admitted Turns can settle.
                        refused_pull = Some(error);
                        for lane in threads.values_mut() {
                            if matches!(lane, Lane::Idle(_)) {
                                *lane = Lane::Retiring;
                            }
                        }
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
                        if threads.len() >= session_budget && !threads.contains_key(&grant.thread_id) {
                            refuse_turn(&*owner, &grant.attempt_id).await?;
                            pull = Box::pin(owner.wait(None));
                            continue;
                        }
                        use std::collections::hash_map::Entry;
                        match threads.entry(grant.thread_id.clone()) {
                            Entry::Vacant(entry) => {
                                entry.insert(dispatch(jobs, None, *grant, owner.clone(), config.clone(), stopping.clone()));
                            }
                            Entry::Occupied(mut entry) => match entry.get_mut() {
                                Lane::Idle(_) => {
                                    let Lane::Idle(wake) = entry.insert(Lane::Handoff(grant)) else { unreachable!() };
                                    // If the child exited first, the job still owns cleanup.
                                    let _ = wake.send(());
                                }
                                Lane::Active { attempt, next } if *attempt != grant.attempt_id && next.is_none() => {
                                    // A successor can arrive before the prior Finish reply.
                                    *next = Some(grant);
                                }
                                Lane::Fenced(attempt) => {
                                    if *attempt != grant.attempt_id {
                                        refuse_turn(&*owner, &grant.attempt_id).await?;
                                    }
                                }
                                _ => return Err(io::Error::other("Overlapping or repeated ACP grants")),
                            },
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

fn idle(
    jobs: &mut Jobs,
    thread: String,
    mut session: ThreadSession,
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    mut stopping: watch::Receiver<bool>,
) -> Lane {
    let (wake, mut requested) = oneshot::channel();
    let mut child_joined = session.child_joined();
    jobs.spawn(async move {
        let mut reading = true;
        let result = loop {
            let signal = tokio::select! {
                biased;
                () = stop_requested(&mut stopping) => break Ok(()),
                _ = child_joined.wait_for(|joined| *joined) => break Ok(()),
                request = &mut requested => {
                    if request.is_ok() {
                        return Ok(Some(Settled { thread, result: Ok(Some(session)) }));
                    }
                    break Ok(());
                }
                // After Core gave the cycle to a grant, its frames wait in the pipe.
                signal = session.read_idle(), if reading => signal,
            };
            match signal {
                Ok(IdleSignal::Closed) => break Ok(()),
                Ok(IdleSignal::Background(pending)) => {
                    session.report_background(&*owner, pending).await;
                }
                Ok(IdleSignal::CycleStarted) => {
                    let start = tokio::select! {
                        biased;
                        () = stop_requested(&mut stopping) => break Ok(()),
                        _ = child_joined.wait_for(|joined| *joined) => break Ok(()),
                        start = owner.turn_start() => start,
                    };
                    match session.answer_cycle(&*owner, start).await {
                        Ok(CycleOwner::Grant) => reading = false,
                        Ok(CycleOwner::Idle) => {}
                        Err(error) => break Err(error),
                    }
                }
                Err(error) => break Err(error),
            }
        };
        let cleanup = session.shutdown().await.map(|_| ());
        Ok(Some(Settled {
            thread,
            result: after_cleanup(result, cleanup).map(|()| None),
        }))
    });
    Lane::Idle(wake)
}

fn dispatch(
    jobs: &mut Jobs,
    session: Option<ThreadSession>,
    grant: TurnGrant,
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: Arc<AgentCommand>,
    mut stopping: watch::Receiver<bool>,
) -> Lane {
    let (stop, cancel) = oneshot::channel();
    // Held input the observer offers goes to the running prompt, one batch at a time.
    let (offer, inputs) = mpsc::channel(1);
    let thread = grant.thread_id.clone();
    let attempt = grant.attempt_id.clone();
    let active = attempt.clone();
    jobs.spawn(async move {
        let turn = turn(owner.clone(), &config, grant, session, cancel, inputs);
        tokio::pin!(turn);
        let (end_observation, observation_stop) = oneshot::channel();
        let observation = owner.observe_attempt(&attempt, observation_stop, offer);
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
        Ok(Some(Settled {
            thread,
            result: session,
        }))
    });
    Lane::Active {
        attempt: active,
        next: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shellboy_cgi::acp_client::handler::{
        AgentOption, AppendRefused, AppendReply, CheckReply, CheckReport, FailureReason,
        FinishReply, InputBatch, Outcome, ProcessOrigin, SelectionField, SessionStart,
        StartRefusal, TurnStart, Update,
    };
    use std::path::Path;
    use tokio::sync::Mutex;

    #[derive(Debug, PartialEq)]
    enum Event {
        LiveAppend(String),
        TurnFinished(String, Outcome, Option<String>),
        CheckFinished(String, CheckReport),
        ObserverJoined(String),
        PullRefused,
        ProcessRetired(String),
        TurnFailure(String, FailureReason),
    }

    struct Owner {
        work: Mutex<mpsc::UnboundedReceiver<Work>>,
        relay: super::super::relay::Client,
        events: mpsc::UnboundedSender<Event>,
        release: Mutex<std::collections::VecDeque<oneshot::Receiver<()>>>,
        cancel_first: Mutex<Option<oneshot::Receiver<()>>>,
        /// The session each attempt reported before its prompt.
        sessions: std::sync::Mutex<std::collections::HashMap<String, String>>,
        wake: Wake,
    }

    /// Core #713 calls, kept off the lifecycle event stream.
    #[derive(Default)]
    struct Wake {
        /// Answers to `agent.turn.start`; `no_live_run` once exhausted.
        starts: std::sync::Mutex<std::collections::VecDeque<TurnStart>>,
        calls: std::sync::Mutex<Option<mpsc::UnboundedSender<String>>>,
    }

    impl Wake {
        fn record(&self, call: String) {
            if let Some(calls) = &*self.calls.lock().unwrap() {
                let _ = calls.send(call);
            }
        }
    }

    /// The grant's session mode for a Thread with or without a saved reference.
    fn session_mode(saved: Option<&str>) -> serde_json::Value {
        match saved {
            Some(id) => json!({"mode":"continue","id":id}),
            None => json!({"mode":"fresh"}),
        }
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
            _: mpsc::Sender<InputBatch>,
        ) -> io::Result<Option<AttemptEnd>> {
            let cancelled = if attempt == "cancel-first" {
                self.cancel_first.lock().await.take()
            } else {
                None
            };
            let end = match cancelled {
                Some(cancelled) => tokio::select! {
                    cancelled = cancelled => cancelled.ok().map(|()| AttemptEnd::Cancelled),
                    _ = stop => None,
                },
                None => {
                    let _ = stop.await;
                    None
                }
            };
            self.events
                .send(Event::ObserverJoined(attempt.into()))
                .unwrap();
            Ok(end)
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
                    thread_id: grant.thread_id.clone(),
                    run_id: "run".into(),
                    turn_id: "turn".into(),
                    execution_id: "execution".into(),
                    token: "synthetic".into(),
                },
            ))
        }
        async fn retire_process(&self, launch: &str) -> io::Result<()> {
            if let Some(attempt) = launch
                .strip_prefix("fixture:drain-")
                .or_else(|| (launch == "fixture:cancel-first").then_some("cancel-first"))
            {
                self.events
                    .send(Event::ProcessRetired(attempt.into()))
                    .unwrap();
            }
            Ok(())
        }
        async fn turn_start(&self) -> io::Result<TurnStart> {
            let start =
                self.wake
                    .starts
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(TurnStart::Refused {
                        reason: StartRefusal::NoLiveRun,
                    });
            self.wake.record(format!("start:{start:?}"));
            Ok(start)
        }
        async fn background_report(&self, pending: bool) -> io::Result<()> {
            self.wake.record(format!("report:{pending}"));
            Ok(())
        }
        async fn append(
            &self,
            _: Option<&str>,
            attempt: &str,
            update: Update,
        ) -> io::Result<AppendReply> {
            if let Update::Session { session, .. } = update {
                let id = match session {
                    SessionStart::Loaded { id }
                    | SessionStart::Fresh { id }
                    | SessionStart::Handoff { id, .. } => id,
                };
                self.sessions.lock().unwrap().insert(attempt.into(), id);
                return Ok(AppendReply::Accepted);
            }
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
            failure_reason: Option<FailureReason>,
            observation: shellboy_cgi::acp_client::handler::FinishObservation,
        ) -> io::Result<FinishReply> {
            self.wake.record(format!(
                "finish:{attempt}:{}",
                observation.background_pending
            ));
            if let Some(reason) = failure_reason {
                self.events
                    .send(Event::TurnFailure(attempt.into(), reason))
                    .unwrap();
            }
            let session = self.sessions.lock().unwrap().get(attempt).cloned();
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

    #[tokio::test]
    async fn full_budget_and_diagnostic_leave_live_lane_running() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let (release, hold) = oneshot::channel();
            let (release_successor, hold_successor) = oneshot::channel();
            let root = tempfile::tempdir().unwrap();
            let relay = super::super::relay::Client::scripted(root.path(), r#"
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
"#).unwrap();
            let owner = Owner { work: Mutex::new(work), relay, events, release: Mutex::new([hold, hold_successor].into()), cancel_first: Mutex::default(), sessions: Default::default(), wake: Wake::default() };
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
            let handler = run_with_session_budget(Arc::new(owner), config, 2, || {});
            let drive = async {
                let grant = |thread: &str, attempt: &str, backend_session: Option<String>| {
                    serde_json::from_value::<Work>(json!({"kind":"turn","thread_id":thread,"attempt_id":attempt,"run_id":"run","turn_id":"turn","cwd":root.path(),"session":session_mode(backend_session.as_deref()),"input":[{"content":[{"type":"input_text","text":"prompt"}]}],"attachments":[]})).unwrap()
                };
                send.send(grant("held", "first", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("first".into()));
                send.send(grant("rejected", "rejected-issue", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("rejected-issue".into(), Outcome::Failed, None));
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("rejected-issue".into()));
                send.send(grant("fenced", "unresolved-issue", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("unresolved-issue".into()));
                send.send(grant("fenced", "blocked-successor", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("blocked-successor".into(), Outcome::Failed, None));
                send.send(grant("overflow", "refused", None)).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("refused".into(), Outcome::Failed, None));
                send.send(Work::Check { check_id: "diagnostic".into(), stage: CheckStage::Reply { prompt: "check".into() } }).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::CheckFinished("diagnostic".into(), CheckReport::Reply { received_reply: true }));
                send.send(Work::Check { check_id: "lost-handshake".into(), stage: CheckStage::Handshake }).unwrap();
                assert!(matches!(seen.recv().await.unwrap(), Event::CheckFinished(id, CheckReport::Handshake { .. }) if id == "lost-handshake"));
                release.send(()).unwrap();
                let Event::TurnFinished(attempt, Outcome::Completed, Some(session)) = seen.recv().await.unwrap() else { panic!("live Turn did not finish") };
                assert_eq!(attempt, "first");
                send.send(grant("held", "successor", Some(session.clone()))).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("first".into()));
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("successor".into()));
                send.send(Work::Timeout).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::PullRefused);
                release_successor.send(()).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::TurnFinished("successor".into(), Outcome::Completed, Some(session)));
                assert_eq!(seen.recv().await.unwrap(), Event::ObserverJoined("successor".into()));
            };
            let (result, ()) = tokio::join!(handler, drive);
            let error = result.unwrap_err();
            let refusal = error.get_ref().unwrap().downcast_ref::<CoreRefusal>().unwrap();
            assert!(!refusal.may_have_been_applied);
            assert_eq!(refusal.reason.as_deref(), Some("operation_epoch_rolled"));
            let requests = std::fs::read_to_string(root.path().join("requests")).unwrap();
            assert!(requests.lines().eq(["rejected-issue", "unresolved-issue", "pull"]),
                "expected one request per issue and one refused pull, got {requests:?}");
        }).await.unwrap();
    }

    #[tokio::test]
    async fn refused_append_fails_only_that_turn_while_another_thread_completes() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let (release, hold) = oneshot::channel();
            let root = tempfile::tempdir().unwrap();
            let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
            let owner = Arc::new(Owner { work: Mutex::new(work), relay, events, release: Mutex::new([hold].into()), cancel_first: Mutex::default(), sessions: Default::default(), wake: Wake::default() });
            let path = root.path().join("scenario.json");
            std::fs::write(&path, json!({"prompts":{
                "idle":[{"thread_identity":true}],
                "held":[{"thread_identity":true},{"quiet":true}]
            }}).to_string()).unwrap();
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
            let config = AgentCommand {
                argv: vec![
                    std::env::var_os("SHELLBOY_TEST_PYTHON").unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into()),
                    fixture.into(),
                ],
                env: std::env::vars_os().filter(|(key, _)| ["PATH", "SystemRoot", "WINDIR"].iter().any(|name| key.eq_ignore_ascii_case(name)))
                    .chain([("SHELLBOY_FAKE_ACP_SCRIPT".into(), path.into())]).collect(),
            };
            let handler = run_with_session_budget(owner.clone(), config, 3, || {});
            let grant = |thread: &str, attempt: &str, prompt: &str| {
                serde_json::from_value::<Work>(json!({"kind":"turn","thread_id":thread,"attempt_id":attempt,"run_id":"run","turn_id":"turn","cwd":root.path(),"session":{"mode":"fresh"},"input":[{"content":[{"type":"input_text","text":prompt}]}],"attachments":[]})).unwrap()
            };
            let drive = async {
                // Thread B's append waits at Core while Thread "held" has its append refused.
                send.send(grant("B", "saved", "idle")).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("saved".into()));
                send.send(grant("held", "refused-append", "held")).unwrap();
                assert_eq!(seen.recv().await.unwrap(), Event::LiveAppend("refused-append".into()));
                loop {
                    match seen.recv().await.unwrap() {
                        Event::TurnFinished(id, Outcome::Failed, _) if id == "refused-append" => break,
                        Event::ObserverJoined(_) | Event::ProcessRetired(_) => {}
                        other => panic!("unexpected event {other:?}"),
                    }
                }
                release.send(()).unwrap();
                loop {
                    match seen.recv().await.unwrap() {
                        Event::TurnFinished(id, Outcome::Completed, Some(_)) if id == "saved" => break,
                        Event::ObserverJoined(_) | Event::ProcessRetired(_) => {}
                        other => panic!("unexpected event {other:?}"),
                    }
                }
                send.send(Work::Cancelled).unwrap();
            };
            let (_, ()) = tokio::join!(handler, drive);
            owner.relay.shutdown().await.unwrap();
        }).await.unwrap();
    }

    async fn next_lifecycle_event(seen: &mut mpsc::UnboundedReceiver<Event>) -> Event {
        loop {
            let event = seen.recv().await.expect("serving event channel closed");
            if !matches!(event, Event::ObserverJoined(_)) {
                return event;
            }
        }
    }

    #[tokio::test]
    async fn idle_child_exit_retires_before_successor_with_stdout_still_open() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (send, work) = mpsc::unbounded_channel();
            let (events, mut seen) = mpsc::unbounded_channel();
            let root = tempfile::tempdir().unwrap();
            let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
            let owner = Arc::new(Owner { work: Mutex::new(work), relay, events, release: Mutex::default(), cancel_first: Mutex::default(), sessions: Default::default(), wake: Wake::default() });
            let path = root.path().join("scenario.json");
            std::fs::write(&path, json!({"autonomousAfterPrompt":"prime", "loadSession":false,
                "holdStdoutAfterRefusal":gate.local_addr().unwrap().port(),
                "prompts":{"prime":[{"thread_identity":true}], "next":[{"thread_identity":true}]}
            }).to_string()).unwrap();
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
            let audit = root.path().join("audit");
            let config = AgentCommand {
                argv: vec![
                    std::env::var_os("SHELLBOY_TEST_PYTHON").unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into()),
                    fixture.into(),
                ],
                env: std::env::vars_os().filter(|(key, _)| ["PATH", "SystemRoot", "WINDIR"].iter().any(|name| key.eq_ignore_ascii_case(name)))
                    .chain([("SHELLBOY_FAKE_ACP_SCRIPT".into(), path.into()), ("SHELLBOY_FAKE_ACP_AUDIT".into(), audit.clone().into())]).collect(),
            };
            let grant = |attempt: &str, prompt: &str, backend_session: Option<String>| {
                serde_json::from_value::<Work>(json!({"kind":"turn","thread_id":"B","attempt_id":attempt,"run_id":"run","turn_id":"turn","cwd":root.path(),"session":session_mode(backend_session.as_deref()),"input":[{"content":[{"type":"input_text","text":prompt}]}],"attachments":[]})).unwrap()
            };
            let handler = run_with_session_budget(owner.clone(), config, 1, || {});
            let drive = async {
                send.send(grant("drain-idle", "prime", None)).unwrap();
                assert_eq!(next_lifecycle_event(&mut seen).await, Event::LiveAppend("drain-idle".into()));
                let Event::TurnFinished(attempt, Outcome::Completed, Some(saved)) = next_lifecycle_event(&mut seen).await else { panic!("prime Turn did not finish") };
                assert_eq!(attempt, "drain-idle");

                // The peer only starts the holder after observing refusal of autonomous-permission.
                let (held_stdout, _) = gate.accept().await.unwrap();
                assert_eq!(next_lifecycle_event(&mut seen).await, Event::ProcessRetired("idle".into()));
                send.send(grant("saved", "next", Some(saved.clone()))).unwrap();
                assert_eq!(next_lifecycle_event(&mut seen).await, Event::LiveAppend("saved".into()));
                assert_eq!(next_lifecycle_event(&mut seen).await, Event::TurnFinished("saved".into(), Outcome::Completed, Some(saved)));

                send.send(Work::Cancelled).unwrap();
                held_stdout
            };
            let (_, held_stdout) = tokio::join!(handler, drive);
            drop(held_stdout);
            let rows: Vec<serde_json::Value> = std::fs::read_to_string(audit).unwrap().lines()
                .map(|line| serde_json::from_str(line).unwrap()).collect();
            assert_eq!(rows.iter().filter(|row| row["method"] == "session/new").count(), 2);
            assert!(!rows.iter().any(|row| row["method"] == "session/load"));
            owner.relay.shutdown().await.unwrap();
        }).await.expect("idle child exit watchdog");
    }

    #[tokio::test]
    async fn owner_stop_and_fatal_job_join_active_and_idle_children() {
        tokio::time::timeout(Duration::from_secs(20), async {
            for fatal in [false, true] {
                let (send, work) = mpsc::unbounded_channel();
                let (events, mut seen) = mpsc::unbounded_channel();
                let root = tempfile::tempdir().unwrap();
                let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
                let owner = Arc::new(Owner { work: Mutex::new(work), relay, events, release: Mutex::default(), cancel_first: Mutex::default(), sessions: Default::default(), wake: Wake::default() });
                owner.wake.starts.lock().unwrap().push_back(TurnStart::Refused {
                    reason: StartRefusal::TurnActive,
                });
                let path = root.path().join("scenario.json");
                let audit = root.path().join("agents");
                std::fs::create_dir(&audit).unwrap();
                std::fs::write(&path, json!({"autonomousAfterPrompt":"idle", "mergeAutonomousPrompt":"next", "prompts":{
                    "idle":[{"thread_identity":true}],
                    "next":[{"thread_identity":true}],
                    "held":[{"thread_identity":true},{"quiet":true}]
                }}).to_string()).unwrap();
                let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
                let config = AgentCommand {
                    argv: vec![
                        std::env::var_os("SHELLBOY_TEST_PYTHON").unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into()),
                        fixture.into(),
                    ],
                    env: std::env::vars_os().filter(|(key, _)| ["PATH", "SystemRoot", "WINDIR"].iter().any(|name| key.eq_ignore_ascii_case(name)))
                        .chain([("SHELLBOY_FAKE_ACP_SCRIPT".into(), path.into()), ("SHELLBOY_FAKE_ACP_AUDIT".into(), audit.clone().into())]).collect(),
                };
                let handler = run_with_session_budget(owner.clone(), config, 3, || {});
                let grant = |thread: &str, attempt: &str, prompt: &str, backend_session: Option<String>| {
                    serde_json::from_value::<Work>(json!({"kind":"turn","thread_id":thread,"attempt_id":attempt,"run_id":"run","turn_id":"turn","cwd":root.path(),"session":session_mode(backend_session.as_deref()),"input":[{"content":[{"type":"input_text","text":prompt}]}],"attachments":[]})).unwrap()
                };
                let drive = async {
                    send.send(grant("B", "drain-idle", "idle", None)).unwrap();
                    assert_eq!(next_lifecycle_event(&mut seen).await, Event::LiveAppend("drain-idle".into()));
                    let Event::TurnFinished(attempt, Outcome::Completed, Some(session)) = next_lifecycle_event(&mut seen).await else { panic!("idle Turn did not finish") };
                    assert_eq!(attempt, "drain-idle");

                    send.send(grant("B", "idle-successor", "next", Some(session.clone()))).unwrap();
                    assert_eq!(next_lifecycle_event(&mut seen).await, Event::LiveAppend("idle-successor".into()));
                    assert_eq!(next_lifecycle_event(&mut seen).await, Event::TurnFinished("idle-successor".into(), Outcome::Completed, Some(session)));

                    send.send(grant("held", "drain-held", "held", None)).unwrap();
                    assert_eq!(next_lifecycle_event(&mut seen).await, Event::LiveAppend("drain-held".into()));
                    send.send(if fatal { grant("fatal", "fatal-job", "idle", None) } else { Work::Cancelled }).unwrap();
                };
                let (result, ()) = tokio::join!(handler, drive);
                assert!(result.is_err());
                let audit: Vec<serde_json::Value> = std::fs::read_dir(audit).unwrap()
                    .flat_map(|file| {
                        std::fs::read_to_string(file.unwrap().path()).unwrap().lines()
                            .map(|line| serde_json::from_str(line).unwrap()).collect::<Vec<_>>()
                    }).collect();
                assert_eq!(audit.iter().filter(|row| row["method"] == "initialize").count(), 2);
                assert_eq!(audit.iter().filter(|row| row["joined_permission_answered"] == true).count(), 1);
                let remaining: Vec<_> = std::iter::from_fn(|| seen.try_recv().ok()).collect();
                assert!(remaining.contains(&Event::ObserverJoined("drain-held".into())), "{remaining:?}");
                assert!(remaining.contains(&Event::ProcessRetired("idle".into())), "{remaining:?}");
                assert!(remaining.contains(&Event::ProcessRetired("held".into())), "{remaining:?}");
                assert!(remaining.iter().any(|event| matches!(event, Event::TurnFinished(id, Outcome::Cancelled, _) if id == "drain-held")), "{remaining:?}");
                owner.relay.shutdown().await.unwrap();
            }
        }).await.unwrap();
    }

    struct ServingFixture {
        root: tempfile::TempDir,
        owner: Arc<Owner>,
        send: mpsc::UnboundedSender<Work>,
        seen: mpsc::UnboundedReceiver<Event>,
    }

    impl ServingFixture {
        fn new() -> Self {
            let (send, work) = mpsc::unbounded_channel();
            let (events, seen) = mpsc::unbounded_channel();
            let root = tempfile::tempdir().unwrap();
            let relay = Client::scripted(root.path(), "import sys; sys.stdin.read()").unwrap();
            let owner = Arc::new(Owner {
                work: Mutex::new(work),
                relay,
                events,
                release: Mutex::default(),
                cancel_first: Mutex::default(),
                sessions: Default::default(),
                wake: Wake::default(),
            });
            Self {
                root,
                owner,
                send,
                seen,
            }
        }
        fn config(&self, scenario: serde_json::Value) -> AgentCommand {
            let path = self.root.path().join("scenario.json");
            std::fs::write(&path, scenario.to_string()).unwrap();
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/acp-client/fake_agent.py");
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
                    .chain([
                        ("SHELLBOY_FAKE_ACP_SCRIPT".into(), path.into()),
                        (
                            "SHELLBOY_FAKE_ACP_AUDIT".into(),
                            self.root.path().join("audit").into(),
                        ),
                    ])
                    .collect(),
            }
        }
        fn grant(
            &self,
            thread: &str,
            attempt: &str,
            prompt: &str,
            session: Option<&str>,
            model: Option<&str>,
        ) {
            self.send.send(serde_json::from_value(json!({"kind":"turn","thread_id":thread,"attempt_id":attempt,
                "run_id":"run","turn_id":"turn","cwd":self.root.path(),"session":session_mode(session),"model":model,
                "effort":(model == Some("fake-large")).then_some("high"),"input":[{"content":[{"type":"input_text","text":prompt}]}],"attachments":[]})).unwrap()).unwrap();
        }
        async fn finish(
            &mut self,
            attempt: &str,
            outcome: Outcome,
            reason: Option<FailureReason>,
        ) -> Option<String> {
            let mut reported_reason = None;
            loop {
                match self.seen.recv().await.unwrap() {
                    Event::LiveAppend(id) | Event::TurnFailure(id, _) if id != attempt => {
                        panic!("unexpected event from {id}")
                    }
                    Event::LiveAppend(_) | Event::ObserverJoined(_) | Event::ProcessRetired(_) => {}
                    Event::TurnFailure(_, actual) => reported_reason = Some(actual),
                    Event::TurnFinished(id, actual, session) => {
                        assert_eq!(
                            (id.as_str(), actual, reported_reason),
                            (attempt, outcome, reason)
                        );
                        return session;
                    }
                    other => panic!("unexpected event {other:?}"),
                }
            }
        }
        fn audit(&self) -> Vec<serde_json::Value> {
            std::fs::read_to_string(self.root.path().join("audit"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
        fn stop(&self) {
            self.send.send(Work::Cancelled).unwrap();
        }
    }

    #[tokio::test]
    async fn active_child_exit_settles_from_available_frames_while_stdout_is_held() {
        tokio::time::timeout(Duration::from_secs(20), async {
            for terminal in [false, true] {
                let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let mut fixture = ServingFixture::new();
                let (calls, mut called) = mpsc::unbounded_channel();
                *fixture.owner.wake.calls.lock().unwrap() = Some(calls);
                let mut steps = vec![
                    json!({"update":{"sessionUpdate":"async_task_spawned","asyncTaskId":"bg","taskType":"shell","description":"pending"}}),
                    json!({"thread_identity":true}),
                ];
                if !terminal {
                    steps.push(json!({"exit":true}));
                }
                let config = fixture.config(json!({
                    "holdStdoutOnPromptExit": gate.local_addr().unwrap().port(),
                    "longTerminalReply": true, "exitAfterPrompt": "leave", "prompts": {"leave": steps},
                }));
                let owner = fixture.owner.clone();
                let (release, hold) = oneshot::channel();
                owner.release.lock().await.push_back(hold);
                let handler = run_with_session_budget(owner.clone(), config, 1, || {});
                let drive = async {
                    fixture.grant("A", "drain-active", "leave", None, None);
                    let (mut held_stdout, _) = gate.accept().await.unwrap();
                    let (mut appended, mut retired) = (false, false);
                    while !appended || !retired {
                        match next_lifecycle_event(&mut fixture.seen).await {
                            Event::LiveAppend(id) if id == "drain-active" => appended = true,
                            Event::ProcessRetired(id) if id == "active" => retired = true,
                            event => panic!("unexpected event before releasing append: {event:?}"),
                        }
                    }
                    if terminal {
                        tokio::io::AsyncWriteExt::write_all(&mut held_stdout, b"g").await.unwrap();
                    }
                    release.send(()).unwrap();
                    let expected = if terminal {
                        Outcome::Completed
                    } else {
                        Outcome::Failed
                    };
                    fixture.finish("drain-active", expected, None).await;
                    assert_eq!(called.recv().await.unwrap(), "finish:drain-active:false");
                    fixture.stop();
                    held_stdout
                };
                // The synthetic Core's stop retires the handler after the witnessed Finish.
                let (_, held_stdout) = tokio::join!(handler, drive);
                drop(held_stdout);
                owner.relay.shutdown().await.unwrap();
            }
        })
        .await
        .expect("active child exit must settle without descendant EOF");
    }

    #[tokio::test]
    async fn cancelled_attempt_reaps_the_unadopted_child_before_the_next_grant() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut fixture = ServingFixture::new();
            let config = fixture.config(json!({"prompts":{"first":[{"thread_identity":true},{"quiet":true}],"second":[{"thread_identity":true}]}}));
            let owner = fixture.owner.clone();
            let (cancel, cancelled) = oneshot::channel();
            *owner.cancel_first.lock().await = Some(cancelled);
            let handler = run_with_session_budget(owner.clone(), config, 1, || {});
            let drive = async {
                fixture.grant("A", "cancel-first", "first", None, None);
                assert_eq!(next_lifecycle_event(&mut fixture.seen).await, Event::LiveAppend("cancel-first".into()));
                cancel.send(()).unwrap();
                fixture.finish("cancel-first", Outcome::Cancelled, None).await;
                fixture.grant("A", "second", "second", None, None);
                assert_eq!(next_lifecycle_event(&mut fixture.seen).await, Event::ProcessRetired("cancel-first".into()));
                assert!(fixture.finish("second", Outcome::Completed, None).await.is_some());
                fixture.stop();
            };
            let (_, ()) = tokio::join!(handler, drive);
            let rows = fixture.audit();
            let new: Vec<_> = rows.iter().enumerate().filter_map(|(i, row)| (row["method"] == "session/new").then_some(i)).collect();
            assert_eq!(new.len(), 2);
            assert!(!rows.iter().any(|row| row["method"] == "session/load"));
            owner.relay.shutdown().await.unwrap();
        }).await.expect("cancelled attempt watchdog");
    }

    #[tokio::test]
    async fn missing_terminal_does_not_replay_or_disturb_another_thread() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut fixture = ServingFixture::new();
            let config = fixture.config(
                json!({"prompts":{"cut":[{"exit":true}],"live":[{"thread_identity":true}]}}),
            );
            let owner = fixture.owner.clone();
            let (release, hold) = oneshot::channel();
            owner.release.lock().await.push_back(hold);
            let handler = run_with_session_budget(owner.clone(), config, 2, || {});
            let drive = async {
                fixture.grant("A", "live", "live", None, None);
                assert_eq!(
                    next_lifecycle_event(&mut fixture.seen).await,
                    Event::LiveAppend("live".into())
                );
                fixture.grant("B", "cut", "cut", None, None);
                // Core bound the session before the prompt; the cut Turn still fails once.
                assert!(fixture.finish("cut", Outcome::Failed, None).await.is_some());
                release.send(()).unwrap();
                assert!(
                    fixture
                        .finish("live", Outcome::Completed, None)
                        .await
                        .is_some()
                );
                fixture.stop();
            };
            let (_, ()) = tokio::join!(handler, drive);
            assert_eq!(
                fixture
                    .audit()
                    .iter()
                    .filter(|row| row["method"] == "session/prompt")
                    .count(),
                2
            );
            owner.relay.shutdown().await.unwrap();
        })
        .await
        .expect("missing terminal watchdog");
    }

    #[tokio::test]
    async fn selection_refusals_preserve_an_adopted_session() {
        tokio::time::timeout(Duration::from_secs(20), async {
            for mode in ["ordinary", "refuseSelection", "otherError", "substituteSelection", "invalidateModelOnEffort", "changeSelection"] {
                let mut fixture = ServingFixture::new();
                let mut script = json!({"prompts":{},"selectionWitness":true,"savedSessionId":"fake-session-1",(mode):true});
                if mode == "otherError" {
                    script["refuseSelection"] = json!(true);
                    script["selectionErrorCode"] = json!(-32603);
                }
                let config = fixture.config(script);
                let owner = fixture.owner.clone();
                let handler = run_with_session_budget(owner.clone(), config, 1, || {});
                let drive = async {
                    let first_model = if mode == "ordinary" { "fake-large" } else { "fake-small" };
                    fixture.grant("A", "first", "first", None, Some(first_model));
                    let saved = fixture.finish("first", Outcome::Completed, None).await.unwrap();
                    if mode == "ordinary" {
                        fixture.grant("A", "same", "same", Some(&saved), Some("fake-large"));
                        assert_eq!(fixture.finish("same", Outcome::Completed, None).await.as_deref(), Some(saved.as_str()));
                    }
                    let requested = if mode == "ordinary" { "not-offered" } else { "fake-large" };
                    fixture.grant("A", "requested", "requested", Some(&saved), Some(requested));
                    if matches!(mode, "ordinary" | "refuseSelection") {
                        let offered = [("fake-small", "Fake Small"), ("fake-large", "Fake Large")].map(|(value, name)| AgentOption { value: value.into(), name: Some(name.into()) });
                        fixture.finish("requested", Outcome::Failed, Some(FailureReason::SelectionRefused { field: SelectionField::Model, accepted: offered.into() })).await;
                    } else if mode == "otherError" {
                        use shellboy_cgi::acp_client::handler::{AgentStartCause, AgentStartStep};
                        fixture.finish("requested", Outcome::Failed, Some(FailureReason::StartFailed { step: AgentStartStep::Option, cause: AgentStartCause::AgentError { code: -32603 } })).await;
                    } else {
                        assert_eq!(fixture.finish("requested", Outcome::Completed, None).await.as_deref(), Some(saved.as_str()));
                    }
                    if matches!(mode, "ordinary" | "refuseSelection" | "otherError") {
                        fixture.grant("A", "default", "default", Some(&saved), None);
                        assert_eq!(fixture.finish("default", Outcome::Completed, None).await.as_deref(), Some(saved.as_str()));
                    }
                    fixture.stop();
                };
                let (_, ()) = tokio::join!(handler, drive);
                let rows = fixture.audit();
                assert_eq!(rows.iter().filter(|row| row["method"] == "initialize").count(), 1, "{mode}");
                assert!(!rows.iter().any(|row| row["method"] == "session/load"));
                let mut prompts: Vec<_> = rows.iter().filter_map(|row| Some((row["prompt"].as_str()?, row["model"].as_str()?, row["effort"].as_str()?))).collect();
                let mut expected = match mode {
                    "ordinary" => vec![("first", "fake-large", "high"), ("same", "fake-large", "high"), ("default", "fake-small", "low")],
                    "refuseSelection" | "otherError" => vec![("first", "fake-small", "low"), ("default", "fake-small", "low")],
                    "changeSelection" => vec![("first", "fake-small", "low"), ("requested", "fake-large", "high")],
                    _ => vec![("first", "fake-small", "low"), ("requested", "fake-small", "high")],
                };
                prompts.sort_unstable();
                expected.sort_unstable();
                assert_eq!(prompts, expected, "{mode}");
                owner.relay.shutdown().await.unwrap();
            }
        }).await.expect("selection watchdog");
    }

    /// Core #713 through the coordinator: the idle lane asks Core for a Turn,
    /// leaves the cycle's frames in the pipe, and hands them to the wake grant.
    #[tokio::test]
    async fn idle_lane_hands_an_agent_cycle_to_the_wake_grant() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let task = |id: &str, kind: &str| json!({"update":{"sessionUpdate":"async_task_spawned","asyncTaskId":id,"taskType":kind}});
            let state = |id: &str, state: &str| json!({"update":{"sessionUpdate":"async_task_state_update","asyncTaskId":id,"state":state}});
            let text = |text: &str| json!({"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}});
            for woken in [true, false] {
                let mut fixture = ServingFixture::new();
                let (calls, mut called) = mpsc::unbounded_channel();
                *fixture.owner.wake.calls.lock().unwrap() = Some(calls);
                let after = if woken {
                    json!([state("bg-1", "completed"), task("cycle-1", "turn"), text("woken"), state("cycle-1", "completed"),
                        {"sdk_message":{"message":{"type":"system","subtype":"session_state_changed","state":"idle"}}}])
                } else {
                    json!([task("mon-1", "monitor"), task("cycle-1", "turn"), state("cycle-1", "completed")])
                };
                let first: Vec<_> = if woken { vec![task("bg-1", "shell"), text("started")] } else { vec![text("started")] };
                let config = fixture.config(json!({"prompts":{"start":first},"afterPrompt":{"start":after}}));
                if woken {
                    fixture.owner.wake.starts.lock().unwrap().push_back(TurnStart::Started { run_id: "run".into(), turn_id: "wake".into() });
                }
                let owner = fixture.owner.clone();
                let handler = run_with_session_budget(owner.clone(), config, 1, || {});
                let drive = async {
                    fixture.grant("A", "prompted", "start", None, None);
                    let saved = fixture.finish("prompted", Outcome::Completed, None).await.unwrap();
                    if woken {
                        assert_eq!(called.recv().await.unwrap(), "finish:prompted:true");
                        assert!(called.recv().await.unwrap().starts_with("start:Started"));
                        fixture.send.send(serde_json::from_value(json!({"kind":"turn","thread_id":"A","attempt_id":"wake",
                            "run_id":"run","turn_id":"wake","cwd":fixture.root.path(),"session":session_mode(Some(&saved)),
                            "trigger":"agent","input":[],"attachments":[]})).unwrap()).unwrap();
                        assert_eq!(next_lifecycle_event(&mut fixture.seen).await, Event::LiveAppend("wake".into()));
                        // No session update for a wake Turn: the live session continues.
                        assert_eq!(fixture.finish("wake", Outcome::Completed, None).await, None);
                        assert_eq!(called.recv().await.unwrap(), "finish:wake:true");
                        // The agent's idle after the cycle clears the finished task (Services #124).
                        assert_eq!(called.recv().await.unwrap(), "report:false");
                    } else {
                        assert_eq!(called.recv().await.unwrap(), "finish:prompted:false");
                        assert_eq!(called.recv().await.unwrap(), "report:true");
                        assert_eq!(called.recv().await.unwrap(), "start:Refused { reason: NoLiveRun }");
                        assert_eq!(called.recv().await.unwrap(), "report:false");
                    }
                    fixture.stop();
                };
                let (_, ()) = tokio::join!(handler, drive);
                let rows = fixture.audit();
                assert_eq!(rows.iter().filter(|row| row["method"] == "session/prompt").count(), 1, "woken {woken}");
                assert_eq!(rows.iter().filter(|row| row["method"] == "session/cancel").count(), usize::from(!woken), "woken {woken}");
                owner.relay.shutdown().await.unwrap();
            }
        }).await.expect("wake lane watchdog");
    }
}
