//! One native ACP session per Thread; the coordinator owns settlement and routing.

use super::{
    AppendRefused, CoreRefusal, FailureReason, FinishReply, HandlerClient, Outcome,
    ResumeUnavailable, SessionGrant, SessionStart, TurnGrant, Update, check_append_attempt,
    drive_prompt, refuse_turn, refuse_turn_with_reason,
};
use crate::acp_client::{
    Agent, Launch, PermissionPolicy, SelectionRefused, SessionRequest, SessionStartup,
};
use std::{ffi::OsString, io, path::PathBuf, sync::Arc};
use tokio::sync::{oneshot, watch};

pub struct AgentCommand {
    pub argv: Vec<OsString>,
    /// The caller supplies a deliberately selected environment, never credentials.
    pub env: Vec<(OsString, OsString)>,
}

pub struct ThreadSession {
    agent: Agent,
    cwd: PathBuf,
}

impl ThreadSession {
    fn exited(&self) -> bool {
        self.agent.wire.exited()
    }

    pub fn child_joined(&self) -> watch::Receiver<bool> {
        self.agent.wire.child_joined()
    }

    pub async fn read_idle(&mut self) -> io::Result<()> {
        loop {
            match self.agent.read_idle_frame().await {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                    ) =>
                {
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        }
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
) -> io::Result<Option<ThreadSession>> {
    let session = match session {
        Some(session) if session.exited() => {
            session.shutdown().await?;
            None
        }
        other => other,
    };
    let Some(prompt) = text_prompt(&grant) else {
        refuse_turn(&*owner, &grant.attempt_id).await?;
        return Ok(session);
    };
    if let Some(session) = session {
        if session.cwd != grant.cwd {
            refuse_turn(&*owner, &grant.attempt_id).await?;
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
            match report_session(&*owner, &grant.attempt_id, start).await {
                Ok(Reported::Accepted) => {}
                Ok(Reported::Cancelled) => {
                    refuse_turn(&*owner, &grant.attempt_id).await?;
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
            return run_prompt(&*owner, grant, session, prompt, false, &mut cancel).await;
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
    let instructions = grant.instructions.text();
    let request = SessionRequest {
        saved: match &grant.session {
            SessionGrant::Continue { id } => Some(id.as_str()),
            SessionGrant::Fresh | SessionGrant::Handoff => None,
        },
        instructions: instructions.as_deref(),
        replace_unavailable: true,
    };
    let agent = Agent::open_with_exit(
        Launch::new(&config.argv, &env),
        &grant.cwd,
        request,
        PermissionPolicy::Ask,
        async {
            let _ = (&mut cancel).await;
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
            let reason = match error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<super::super::StartupFailure>())
            {
                Some(failure) if failure.disposition.is_err() => return Err(error),
                Some(failure) => failure
                    .cause
                    .get_ref()
                    .is_some_and(|cause| cause.is::<super::super::SavedSessionLoadFailed>())
                    .then_some(FailureReason::SessionResumeFailed),
                None => {
                    owner.retire_process(&launch_id).await?;
                    None
                }
            };
            refuse_turn_with_reason(&*owner, &grant.attempt_id, reason).await?;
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
    match report_session(&*owner, &grant.attempt_id, start).await {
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
    let prompt = match (startup, instructions) {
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
    run_prompt(&*owner, grant, session, prompt, new, &mut cancel).await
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
) -> io::Result<Reported> {
    match owner
        .append(None, attempt, Update::Session { session })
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
) -> io::Result<Option<ThreadSession>> {
    let start = tokio::select! {
        biased;
        _ = &mut *cancel => None,
        result = async {
            session.agent.hold_selected_prompt(prompt, grant.model, grant.effort)?;
            session.agent.start_next().await
        } => Some(result),
    };
    match start {
        Some(Ok(true)) => {}
        Some(Err(error))
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<SelectionRefused>()) =>
        {
            let retained = if fresh {
                session.shutdown().await?;
                None
            } else {
                Some(session)
            };
            if let Err(error) = refuse_turn_with_reason(
                owner,
                &grant.attempt_id,
                Some(FailureReason::SelectionRefused),
            )
            .await
            {
                if let Some(session) = retained {
                    session.shutdown().await?;
                }
                return Err(error);
            }
            return Ok(retained);
        }
        Some(Ok(false) | Err(_)) | None => {
            session.shutdown().await?;
            refuse_turn(owner, &grant.attempt_id).await?;
            return Ok(None);
        }
    }
    let result = drive_prompt(owner, &mut session.agent, &grant.attempt_id, async {
        let _ = (&mut *cancel).await;
    })
    .await;
    match result {
        Ok((receipt, outcome))
            if receipt == FinishReply::Reported && outcome == Outcome::Completed =>
        {
            Ok(Some(session))
        }
        Ok(_) => {
            session.shutdown().await?;
            Ok(None)
        }
        Err(error) => {
            session.shutdown().await?;
            if error.get_ref().is_some_and(|cause| {
                cause.is::<super::MissingPromptTerminal>()
                    || cause.is::<crate::acp_client::wire::UnsentPrompt>()
            }) {
                // No terminal result can adopt this session. Report once after retiring it.
                refuse_turn(owner, &grant.attempt_id).await?;
                Ok(None)
            } else {
                Err(error)
            }
        }
    }
}

fn text_prompt(grant: &TurnGrant) -> Option<String> {
    // Do not silently drop unsupported user input or options.
    if !grant.attachments.is_empty() || grant.max_tokens.is_some() {
        return None;
    }
    let mut parts = Vec::new();
    for item in &grant.input {
        for block in item["content"].as_array()? {
            if !matches!(block["type"].as_str(), Some("input_text" | "text")) {
                return None;
            }
            parts.push(block["text"].as_str()?);
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}
