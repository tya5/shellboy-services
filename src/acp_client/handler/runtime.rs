//! One native ACP session per Thread; the coordinator owns settlement and routing.

use super::{
    AgentStartCause, AgentStartStep, AppendRefused, CoreRefusal, FailureReason, FinishReply,
    HandlerClient, InputBatch, Outcome, ResumeUnavailable, SessionCapabilities, SessionGrant,
    SessionStart, StartRefusal, Trigger, TurnGrant, TurnStart, Update, check_append_attempt,
    drive_prompt, refuse_turn, refuse_turn_with_reason,
};
use crate::acp_client::{
    Agent, Autonomous, Launch, PermissionPolicy, SelectionRefused, SessionRequest, SessionStartup,
    StartProblem, StartupFailure, observed_exit, start_problem,
};
use serde_json::Value;
use std::{ffi::OsString, io, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, oneshot, watch};

pub struct AgentCommand {
    pub argv: Vec<OsString>,
    /// The caller supplies a deliberately selected environment, never credentials.
    pub env: Vec<(OsString, OsString)>,
}

pub struct ThreadSession {
    agent: Agent,
    cwd: PathBuf,
}

/// Why idle reading stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum IdleSignal {
    /// The agent closed its output.
    Closed,
    /// The agent started a cycle with no prompt active; its frames stay unread.
    CycleStarted,
    /// Pending background work changed from what Core last heard.
    Background(bool),
}

/// Who reads an agent-started cycle after Core answered.
#[derive(Debug, PartialEq, Eq)]
pub enum CycleOwner {
    /// The next grant: a wake Turn, or the prompted Turn the cycle belongs to.
    Grant,
    /// The cycle was cancelled; keep reading between Turns.
    Idle,
}

impl ThreadSession {
    fn exited(&self) -> bool {
        self.agent.wire.exited()
    }

    pub fn child_joined(&self) -> watch::Receiver<bool> {
        self.agent.wire.child_joined()
    }

    /// Reads between Turns until the agent closes its output or something
    /// needs Core. Cancellation-safe between frames.
    pub async fn read_idle(&mut self) -> io::Result<IdleSignal> {
        if matches!(
            self.agent.cycle_owner(),
            Some(super::super::CycleOwner::Draining(_))
        ) {
            if let Err(error) = self.agent.drain_cycle().await {
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                ) {
                    return Ok(IdleSignal::Closed);
                }
                return Err(error);
            }
            if let Some(pending) = self.agent.background_change() {
                return Ok(IdleSignal::Background(pending));
            }
        }
        if self.agent.cycle_owner() == Some(super::super::CycleOwner::Unclaimed) {
            return Ok(IdleSignal::CycleStarted);
        }
        loop {
            match self.agent.read_idle_frame().await {
                // No prompt is active: ask Core before reading the cycle's frames.
                Ok(Some(Autonomous::CycleStarted)) => return Ok(IdleSignal::CycleStarted),
                Ok(_) => {
                    if let Some(pending) = self.agent.background_change() {
                        return Ok(IdleSignal::Background(pending));
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                    ) =>
                {
                    return Ok(IdleSignal::Closed);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Reports a change of pending background work. Core's success makes the value the
    /// acknowledged one; a failure leaves it unknown, so the next idle frame offers the
    /// current value again (no timer, no retry loop of its own), and the next finish
    /// carries it in any case (#105).
    pub async fn report_background(&mut self, owner: &impl HandlerClient, pending: bool) {
        let answer = owner.background_report(pending).await;
        if let Err(error) = &answer {
            eprintln!("ACP background report failed: {error}");
        }
        self.agent.background_answered(pending, answer.is_ok());
    }

    /// Applies Core's answer to `agent.turn.start` for the cycle that started.
    pub async fn answer_cycle(
        &mut self,
        owner: &impl HandlerClient,
        start: io::Result<TurnStart>,
    ) -> io::Result<CycleOwner> {
        match start {
            // The wake grant, or the prompt in flight, reads the cycle's frames.
            Ok(TurnStart::Started { .. })
            | Ok(TurnStart::Refused {
                reason: StartRefusal::TurnActive,
            }) => {
                self.agent.hand_cycle();
                Ok(CycleOwner::Grant)
            }
            Ok(TurnStart::Refused {
                reason:
                    StartRefusal::NoLiveRun | StartRefusal::Stopping | StartRefusal::RecoveryWait,
            }) => {
                // No Turn can carry the cycle or the work behind it.
                self.agent.cancel_cycle()?;
                self.agent.clear_background();
                self.report_background(owner, false).await;
                Ok(CycleOwner::Idle)
            }
            Err(error) => {
                eprintln!("ACP agent Turn start failed: {error}");
                self.agent.cancel_cycle()?;
                Ok(CycleOwner::Idle)
            }
        }
    }

    /// Cancels a handed cycle that no prompt carried, keeping the pending set.
    fn cancel_unowned_cycle(&mut self) -> io::Result<()> {
        self.agent.cancel_cycle()
    }

    pub async fn shutdown(self) -> io::Result<crate::acp_client::ChildExit> {
        self.agent.shutdown().await
    }
}

/// Takes exclusive ownership of the previous session until this grant settles.
/// An error does not establish containment cleanup or permit an uncertain retry.
pub async fn turn(
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: &AgentCommand,
    grant: TurnGrant,
    session: Option<ThreadSession>,
    mut cancel: oneshot::Receiver<()>,
    mut inputs: mpsc::Receiver<InputBatch>,
) -> io::Result<Option<ThreadSession>> {
    let mut kept = turn_grant(owner, config, grant, session, &mut cancel, &mut inputs).await?;
    // A cycle handed to this Turn whose prompt never reached the agent: an
    // interrupt cancels it (rule 6) and keeps the set; otherwise the idle lane
    // asks Core for it again.
    let interrupted = !matches!(cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    if let Some(session) = kept.as_mut() {
        if interrupted {
            session.cancel_unowned_cycle()?;
        } else {
            session.agent.release_cycle();
        }
    }
    Ok(kept)
}

async fn turn_grant(
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: &AgentCommand,
    grant: TurnGrant,
    session: Option<ThreadSession>,
    cancel: &mut oneshot::Receiver<()>,
    inputs: &mut mpsc::Receiver<InputBatch>,
) -> io::Result<Option<ThreadSession>> {
    let session = if let Some(mut session) = session {
        if session.agent.drain_cycle().await.is_ok() {
            Some(session)
        } else {
            session.shutdown().await?;
            None
        }
    } else {
        None
    };
    let mut session = match session {
        Some(session) if session.exited() => {
            session.shutdown().await?;
            None
        }
        other => other,
    };
    if grant.trigger == Trigger::Agent {
        // Core opened this Turn for the cycle the live session started.
        let Some(session) = session else {
            refuse_turn(&*owner, &grant.attempt_id).await?;
            return Ok(None);
        };
        return run_cycle(&*owner, grant, session, cancel, inputs).await;
    }
    let Some(prompt) = text_prompt(&grant) else {
        refuse_retained(
            &*owner,
            &grant.attempt_id,
            session.as_mut(),
            Some(FailureReason::InputUnsupported),
        )
        .await?;
        return Ok(session);
    };
    if let Some(mut session) = session {
        if session.cwd != grant.cwd {
            refuse_retained(&*owner, &grant.attempt_id, Some(&mut session), None).await?;
            return Ok(Some(session));
        }
        if grant.session
            == (SessionGrant::Continue {
                id: session.agent.session_id.clone(),
            })
        {
            let start = SessionStart::Loaded {
                id: session.agent.session_id.clone(),
            };
            let capabilities = super::session_capabilities(&session.agent.handshake);
            match report_session(&*owner, &grant.attempt_id, start, capabilities).await {
                Ok(Reported::Accepted) => {}
                Ok(Reported::Cancelled) => {
                    // Core observed an interrupt before the prompt was sent.
                    session.cancel_unowned_cycle()?;
                    refuse_retained(&*owner, &grant.attempt_id, Some(&mut session), None).await?;
                    return Ok(Some(session));
                }
                Ok(Reported::Refused) => {
                    session.shutdown().await?;
                    refuse_turn(&*owner, &grant.attempt_id).await?;
                    return Ok(None);
                }
                Err(error) => {
                    session.shutdown().await?;
                    return Err(error);
                }
            }
            // The original launch credential stays revoked; only this handler claim
            // can authorize appends and Finish for the new prompt.
            return run_prompt(&*owner, grant, session, prompt, false, cancel, inputs).await;
        }
        // Core no longer names this live session for the Thread (for example
        // after a session reset). Retire it and open what the grant asks for.
        session.shutdown().await?;
    }
    let reserved = [
        "SHELLBOY_AGENT_HANDLER_TOKEN",
        "SHELLBOY_AGENT_CONNECTION",
        "SHELLBOY_ORIGIN_TOKEN",
        "SHELLBOY_EXECUTION_ID",
        "SHELLBOY_THREAD_ID",
        "SHELLBOY_RUN_ID",
        "SHELLBOY_TURN_ID",
        "SHELLBOY_DATA_DIR",
        "SHELLBOY_SOCKET",
        "SHELLBOY_INSTANCE_ID",
    ];
    let mut env: Vec<_> = config
        .env
        .iter()
        .filter(|(key, _)| !reserved.iter().any(|name| key.eq_ignore_ascii_case(name)))
        .cloned()
        .collect();
    let (launch_id, origin) = match owner.issue_process(&grant).await {
        Err(error)
            if error
                .get_ref()
                .and_then(|error| error.downcast_ref::<CoreRefusal>())
                .is_some_and(|refusal| !refusal.may_have_been_applied) =>
        {
            refuse_turn(&*owner, &grant.attempt_id).await?;
            return Ok(None);
        }
        result => result?,
    };
    if origin.thread_id != grant.thread_id
        || origin.run_id != grant.run_id
        || origin.turn_id != grant.turn_id
        || [&origin.instance_id, &origin.execution_id, &origin.token]
            .iter()
            .any(|value| value.is_empty())
    {
        owner.retire_process(&launch_id).await?;
        return Err(io::Error::other("Invalid ACP process origin scope"));
    }
    env.extend([
        ("SHELLBOY_INSTANCE_ID".into(), origin.instance_id.into()),
        ("SHELLBOY_THREAD_ID".into(), origin.thread_id.into()),
        ("SHELLBOY_RUN_ID".into(), origin.run_id.into()),
        ("SHELLBOY_TURN_ID".into(), origin.turn_id.into()),
        ("SHELLBOY_EXECUTION_ID".into(), origin.execution_id.into()),
        ("SHELLBOY_ORIGIN_TOKEN".into(), origin.token.into()),
    ]);
    env.extend(
        config
            .env
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("SHELLBOY_DATA_DIR"))
            .cloned(),
    );
    let exit_owner = Arc::clone(&owner);
    let exit_launch = launch_id.clone();
    let request = SessionRequest {
        saved: match &grant.session {
            SessionGrant::Continue { id } => Some(id.as_str()),
            SessionGrant::Fresh | SessionGrant::Handoff => None,
        },
        instructions: grant.instructions.as_deref(),
        replace_unavailable: true,
    };
    let agent = Agent::open_with_exit(
        Launch::new(&config.argv, &env),
        &grant.cwd,
        request,
        PermissionPolicy::Ask,
        async {
            let _ = (&mut *cancel).await;
        },
        async move { exit_owner.retire_process(&exit_launch).await },
    )
    .await;
    let (session, startup) = match agent {
        Ok((agent, startup)) => (
            ThreadSession {
                agent,
                cwd: grant.cwd.clone(),
            },
            startup,
        ),
        Err(error) => {
            match error.downcast::<StartupFailure>() {
                Ok(failure) => {
                    let reason = start_problem(&failure.cause)
                        .map(|problem| problem.reported(observed_exit(&failure.disposition)));
                    report_retired_start(&*owner, &grant.attempt_id, reason, failure.disposition)
                        .await?;
                }
                Err(error) => {
                    let cleanup = owner.retire_process(&launch_id).await;
                    let reason = start_problem(&error).map(|problem| problem.reported(None));
                    report_retired_start(&*owner, &grant.attempt_id, reason, cleanup).await?;
                }
            }
            return Ok(None);
        }
    };
    let id = session.agent.session_id.clone();
    let start = match (startup, &grant.session) {
        (SessionStartup::Loaded, _) => SessionStart::Loaded { id },
        (SessionStartup::New { replaced: true, .. }, _) => SessionStart::Handoff {
            id,
            cause: Some(ResumeUnavailable::NotFound),
        },
        (SessionStartup::New { .. }, SessionGrant::Handoff) => {
            SessionStart::Handoff { id, cause: None }
        }
        (SessionStartup::New { .. }, _) => SessionStart::Fresh { id },
    };
    // Core binds the session before the first prompt. A session it did not
    // bind is retired rather than kept for a later grant.
    let capabilities = super::session_capabilities(&session.agent.handshake);
    match report_session(&*owner, &grant.attempt_id, start, capabilities).await {
        Ok(Reported::Accepted) => {}
        Ok(Reported::Cancelled | Reported::Refused) => {
            session.shutdown().await?;
            refuse_turn(&*owner, &grant.attempt_id).await?;
            return Ok(None);
        }
        Err(error) => {
            session.shutdown().await?;
            return Err(error);
        }
    }
    let prompt = match (startup, grant.instructions.as_deref()) {
        // Without the ACP systemPrompt capability, the first prompt of a new
        // session carries the instructions instead. A loaded session never does.
        (
            SessionStartup::New {
                system_prompt: false,
                ..
            },
            Some(instructions),
        ) => format!("{instructions}\n\n{prompt}"),
        _ => prompt,
    };
    let new = matches!(startup, SessionStartup::New { .. });
    run_prompt(&*owner, grant, session, prompt, new, cancel, inputs).await
}

/// Refuses a Turn while keeping the session; its pending work stays reported.
async fn refuse_retained(
    owner: &impl HandlerClient,
    attempt: &str,
    session: Option<&mut ThreadSession>,
    reason: Option<FailureReason>,
) -> io::Result<()> {
    let pending = session.is_some_and(|session| session.agent.pending_at_finish());
    refuse_turn_with_reason(owner, attempt, reason, pending).await
}

enum Reported {
    Accepted,
    Cancelled,
    Refused,
}

/// One session observation per claim. A definite refusal fails only this
/// Turn; an uncertain append is never resent.
async fn report_session(
    owner: &impl HandlerClient,
    attempt: &str,
    session: SessionStart,
    capabilities: SessionCapabilities,
) -> io::Result<Reported> {
    match owner
        .append(
            None,
            attempt,
            Update::Session {
                session,
                capabilities,
            },
        )
        .await
    {
        Ok(reply) => Ok(if check_append_attempt(reply, attempt)? {
            Reported::Cancelled
        } else {
            Reported::Accepted
        }),
        Err(error)
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<AppendRefused>()) =>
        {
            Ok(Reported::Refused)
        }
        Err(error) => Err(error),
    }
}

async fn run_prompt(
    owner: &impl HandlerClient,
    grant: TurnGrant,
    mut session: ThreadSession,
    prompt: String,
    fresh: bool,
    cancel: &mut oneshot::Receiver<()>,
    inputs: &mut mpsc::Receiver<InputBatch>,
) -> io::Result<Option<ThreadSession>> {
    let start = tokio::select! {
        biased;
        _ = &mut *cancel => None,
        result = async {
            session.agent.hold_selected_prompt(prompt, grant.model, grant.effort)?;
            session.agent.start_next().await
        } => Some(result),
    };
    let failed = match start {
        Some(Ok(true)) => {
            let preparing = session.agent.preparing_prompt();
            session.agent.claim_cycle();
            let result = drive_prompt(
                owner,
                &mut session.agent,
                &grant.attempt_id,
                inputs,
                async {
                    let _ = (&mut *cancel).await;
                },
            )
            .await;
            match result {
                Err(error) if super::is_start_refusal(&error) => Some(Err(error)),
                result => {
                    return settle(owner, &grant.attempt_id, session, result, preparing).await;
                }
            }
        }
        result => result,
    };
    match failed {
        Some(Ok(true)) => unreachable!(),
        Some(Err(error))
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<SelectionRefused>()) =>
        {
            let refused = error
                .into_inner()
                .and_then(|cause| cause.downcast::<SelectionRefused>().ok())
                .expect("checked selection refusal");
            let reason = Some(FailureReason::SelectionRefused {
                field: refused.field,
                accepted: refused.accepted,
            });
            if fresh {
                report_retired_start(owner, &grant.attempt_id, reason, session.shutdown().await)
                    .await?;
                return Ok(None);
            }
            let pending = session.agent.pending_at_finish();
            if let Err(error) =
                refuse_turn_with_reason(owner, &grant.attempt_id, reason, pending).await
            {
                session.shutdown().await?;
                return Err(error);
            }
            return Ok(Some(session));
        }
        Some(Err(error)) => {
            if let Some(problem) = start_problem(&error) {
                // A rejected setter did not invalidate an adopted session.
                if !fresh
                    && problem.step == AgentStartStep::Option
                    && matches!(problem.reason, AgentStartCause::AgentError { .. })
                {
                    let observation = session.agent.finish_observation(None);
                    let reported = super::refuse_turn_with_observation(
                        owner,
                        &grant.attempt_id,
                        Some(problem.reported(None)),
                        observation,
                    )
                    .await;
                    if let Err(error) = reported {
                        session.shutdown().await?;
                        return Err(error);
                    }
                    return Ok(Some(session));
                }
                let cleanup = session.shutdown().await;
                let reason = problem.reported(observed_exit(&cleanup));
                report_retired_start(owner, &grant.attempt_id, Some(reason), cleanup).await?;
                return Ok(None);
            }
            session.shutdown().await?;
            return Err(error);
        }
        Some(Ok(false)) => {
            session.shutdown().await?;
            return Err(io::Error::other(
                "Initial ACP prompt reservation did not start",
            ));
        }
        None if session.agent.cycle_owner().is_some() => {
            session.cancel_unowned_cycle()?;
            let observation = super::FinishObservation {
                background_pending: session.agent.pending_at_finish(),
                ..super::FinishObservation::default()
            };
            super::finish_cancelled(owner, &grant.attempt_id, observation).await?;
            Ok(Some(session))
        }
        None => {
            session.shutdown().await?;
            super::finish_cancelled(
                owner,
                &grant.attempt_id,
                super::FinishObservation::default(),
            )
            .await?;
            Ok(None)
        }
    }
}

/// A Turn for a cycle the agent started: no prompt, no session update and no
/// instructions. The cycle's frames waited in the pipe for this grant.
async fn run_cycle(
    owner: &impl HandlerClient,
    grant: TurnGrant,
    mut session: ThreadSession,
    cancel: &mut oneshot::Receiver<()>,
    inputs: &mut mpsc::Receiver<InputBatch>,
) -> io::Result<Option<ThreadSession>> {
    if session.agent.begin_cycle().is_err() {
        refuse_retained(owner, &grant.attempt_id, Some(&mut session), None).await?;
        return Ok(Some(session));
    }
    let result = drive_prompt(
        owner,
        &mut session.agent,
        &grant.attempt_id,
        inputs,
        async {
            let _ = (&mut *cancel).await;
        },
    )
    .await;
    settle(owner, &grant.attempt_id, session, result, false).await
}

async fn settle(
    owner: &impl HandlerClient,
    attempt: &str,
    session: ThreadSession,
    result: io::Result<(FinishReply, Outcome)>,
    retain_cancelled_preparation: bool,
) -> io::Result<Option<ThreadSession>> {
    match result {
        // Background work outlives an interrupt or a failed Turn; Core retires
        // the handler when the Run ends.
        Ok((receipt, outcome))
            if (receipt == FinishReply::Reported && outcome == Outcome::Completed)
                || session.agent.background_pending()
                || retain_cancelled_preparation
                    && outcome == Outcome::Cancelled
                    && !session.exited() =>
        {
            Ok(Some(session))
        }
        Ok(_) => {
            session.shutdown().await?;
            Ok(None)
        }
        Err(error) => {
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<super::CancelledWithoutBoundary>())
            {
                let mut session = session;
                let observation = super::FinishObservation {
                    background_pending: false,
                    ..session.agent.finish_observation(None)
                };
                let cleanup = session.shutdown().await;
                let reported = super::finish_cancelled(owner, attempt, observation).await;
                cleanup.and(reported)?;
                return Ok(None);
            }
            let cleanup = session.shutdown().await;
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<crate::acp_client::wire::UnsentPrompt>())
            {
                let problem = StartProblem {
                    step: AgentStartStep::Prompt,
                    reason: AgentStartCause::Closed,
                };
                let reason = problem.reported(observed_exit(&cleanup));
                report_retired_start(owner, attempt, Some(reason), cleanup).await?;
                return Ok(None);
            }
            cleanup?;
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<super::MissingPromptTerminal>())
            {
                // The prompt may have reached the agent; do not report this as startup.
                refuse_turn(owner, attempt).await?;
                Ok(None)
            } else {
                Err(error)
            }
        }
    }
}

/// Report the startup fact even if retirement failed; the worker must still fail closed.
async fn report_retired_start<T>(
    owner: &impl HandlerClient,
    attempt: &str,
    reason: Option<FailureReason>,
    cleanup: io::Result<T>,
) -> io::Result<()> {
    let reported = refuse_turn_with_reason(owner, attempt, reason, false).await;
    cleanup.and(reported)
}

fn text_prompt(grant: &TurnGrant) -> Option<String> {
    // Do not silently drop unsupported user input or options.
    if !grant.attachments.is_empty() || grant.max_tokens.is_some() {
        return None;
    }
    input_text(&grant.input)
}

/// The one conversion from Core input items to ACP prompt text, for a grant and
/// for held mid-turn input alike: text blocks only, never a silent drop.
pub(super) fn input_text<'a>(items: impl IntoIterator<Item = &'a Value>) -> Option<String> {
    let mut parts = Vec::new();
    for item in items {
        for block in item["content"].as_array()? {
            if !matches!(block["type"].as_str(), Some("input_text" | "text")) {
                return None;
            }
            parts.push(block["text"].as_str()?);
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}
