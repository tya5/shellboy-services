use shellboy_cgi::acp_client::{
    Launch,
    handler::{
        CheckStage, HandlerClient, TurnGrant, Work, run_check, run_reply_check,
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

const MAX_THREADS: usize = 256;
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
                    if recently_settled.len() == MAX_THREADS { recently_settled.pop_front(); }
                    recently_settled.push_back(settled.attempt);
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
                                CheckStage::Handshake => run_check(&*owner, None, &check_id, launch, deadline).await?,
                                CheckStage::Reply { prompt } => {
                                    let cwd = std::env::current_dir()?;
                                    run_reply_check(&*owner, &check_id, launch, &cwd, prompt, deadline).await?
                                }
                            };
                            Ok(None)
                        });
                    }
                    Work::Turn(grant) => {
                        if threads.len() >= MAX_THREADS && !threads.contains_key(&grant.thread_id) {
                            return Err(io::Error::other("ACP handler Thread capacity reached"));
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
