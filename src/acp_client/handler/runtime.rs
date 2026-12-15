//! One native ACP session per Thread; the coordinator owns settlement and routing.

use super::{
    CoreRefusal, FailureReason, FinishReply, HandlerClient, Outcome, TurnGrant, drive_prompt,
    refuse_turn, refuse_turn_with_reason,
};
use crate::acp_client::{Agent, Launch, PermissionPolicy, SelectionRefused};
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
        if session.cwd != grant.cwd
            || grant
                .backend_session
                .as_ref()
                .is_some_and(|id| id != &session.agent.session_id)
        {
            refuse_turn(&*owner, &grant.attempt_id).await?;
            return Ok(Some(session));
        }
        // The original launch credential stays revoked; only this handler claim
        // can authorize appends and Finish for the new prompt.
        return run_prompt(&*owner, grant, session, prompt, false, &mut cancel).await;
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
    let agent = Agent::open_with_exit(
        Launch::new(&config.argv, &env),
        &grant.cwd,
        grant.backend_session.as_deref(),
        PermissionPolicy::Ask,
        async {
            let _ = (&mut cancel).await;
        },
        async move { exit_owner.retire_process(&exit_launch).await },
        true,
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
                    .then_some(FailureReason::SavedSessionLoadFailed),
                None => {
                    owner.retire_process(&launch_id).await?;
                    None
                }
            };
            refuse_turn_with_reason(&*owner, &grant.attempt_id, reason).await?;
            return Ok(None);
        }
    };
    let prompt = match startup {
        super::super::SessionStartup::Loaded => prompt,
        super::super::SessionStartup::Fresh => {
            with_instructions(grant.instructions.as_ref(), prompt)
        }
    };
    run_prompt(
        &*owner,
        grant,
        session,
        prompt,
        matches!(startup, super::super::SessionStartup::Fresh),
        &mut cancel,
    )
    .await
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
    let result = drive_prompt(owner, &mut session.agent, &grant.attempt_id, fresh, async {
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

fn with_instructions(instructions: Option<&serde_json::Value>, prompt: String) -> String {
    let mut parts = Vec::new();
    if let Some(head) = instructions {
        parts.extend(head["preamble"].as_str());
        for key in ["extra", "components"] {
            if let Some(layers) = head[key].as_array() {
                parts.extend(layers.iter().filter_map(|layer| layer["body"].as_str()));
            }
        }
        parts.extend(head["local"].as_str());
    }
    parts.push(&prompt);
    parts.join("\n\n")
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
