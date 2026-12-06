//! Adapter for the published Core #612 step-one handler wire.
//!
//! The owner IPC endpoint and per-Thread process lifecycle are not wired here.
//! Stage-two checks, execution-scoped origin, approval reporting, and exact
//! attempt usage require additional Core fields. The handler key stays in IPC.

use std::{future::Future, io, path::PathBuf};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use shellboy_protocol::{
    Command,
    agent::{
        AppendArgs, AuthState, Capabilities, CheckFinishArgs, CheckReport, FinishArgs, HandlerKey,
        Outcome, Update, WaitArgs,
    },
};

use super::{Agent, Event, Launch};

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Work {
    Turn(Box<TurnGrant>),
    Check { check_id: String },
    Cancelled { attempt_id: Option<String> },
    Timeout,
}

#[derive(Debug, Deserialize)]
pub struct TurnGrant {
    pub attempt_id: String,
    pub thread_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub cwd: PathBuf,
    pub backend_session: Option<String>,
    pub instructions: Option<Value>,
    pub input: Vec<Value>,
    pub attachments: Vec<Value>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_tokens: Option<u64>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppendReply {
    Accepted,
    Cancelled { attempt_id: Option<String> },
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FinishReply {
    Reported,
    Cancelled { attempt_id: String },
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckReply {
    Reported,
}

/// Transport binds the authenticated handler key. Operation IDs belong to the
/// request envelope, not the command arguments or the delegated attempt ID.
pub trait HandlerClient {
    fn wait(&self, operation: &str) -> impl Future<Output = io::Result<Work>> + Send;
    fn append(
        &self,
        operation: &str,
        attempt: &str,
        update: Update,
    ) -> impl Future<Output = io::Result<AppendReply>> + Send;
    fn finish(
        &self,
        operation: &str,
        attempt: &str,
        outcome: Outcome,
        session: Option<String>,
    ) -> impl Future<Output = io::Result<FinishReply>> + Send;
    fn finish_check(
        &self,
        operation: &str,
        check_id: &str,
        report: CheckReport,
    ) -> impl Future<Output = io::Result<CheckReply>> + Send;
}

/// The endpoint implementation must bind each envelope to the selected owner.
/// It returns the successful Core result body or an error, not a synthetic receipt.
pub trait HandlerTransport: Sync {
    fn call(
        &self,
        operation: &str,
        command: Command,
    ) -> impl Future<Output = io::Result<Value>> + Send;
}

pub struct WireClient<T> {
    key: HandlerKey,
    transport: T,
}

impl<T: HandlerTransport> WireClient<T> {
    pub fn new(key: HandlerKey, transport: T) -> Self {
        Self { key, transport }
    }

    async fn invoke<R: DeserializeOwned>(
        &self,
        operation: &str,
        command: Command,
    ) -> io::Result<R> {
        let reply = self.transport.call(operation, command).await?;
        serde_json::from_value(reply)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

impl<T: HandlerTransport> HandlerClient for WireClient<T> {
    async fn wait(&self, operation: &str) -> io::Result<Work> {
        self.invoke(
            operation,
            Command::AgentTurnWait(WaitArgs {
                handler: self.key.clone(),
            }),
        )
        .await
    }

    async fn append(
        &self,
        operation: &str,
        attempt: &str,
        update: Update,
    ) -> io::Result<AppendReply> {
        self.invoke(
            operation,
            Command::AgentTurnAppend(AppendArgs {
                handler: self.key.clone(),
                attempt_id: attempt.into(),
                update,
            }),
        )
        .await
    }

    async fn finish(
        &self,
        operation: &str,
        attempt: &str,
        outcome: Outcome,
        session: Option<String>,
    ) -> io::Result<FinishReply> {
        self.invoke(
            operation,
            Command::AgentTurnFinish(FinishArgs {
                handler: self.key.clone(),
                attempt_id: attempt.into(),
                outcome,
                backend_session: session,
            }),
        )
        .await
    }

    async fn finish_check(
        &self,
        operation: &str,
        check_id: &str,
        report: CheckReport,
    ) -> io::Result<CheckReply> {
        self.invoke(
            operation,
            Command::AgentCheckFinish(CheckFinishArgs {
                handler: self.key.clone(),
                check_id: check_id.into(),
                report,
            }),
        )
        .await
    }
}

/// Stage one is the only check published on this wire. No session or prompt.
pub async fn run_check(
    owner: &impl HandlerClient,
    operation: &str,
    check_id: &str,
    launch: Launch<'_>,
    cancel: impl Future<Output = ()>,
) -> io::Result<CheckReply> {
    let check = super::check(launch, cancel).await;
    if check.cancelled || check.cleanup_ok == Some(false) {
        return Err(io::Error::other(check.message));
    }
    let capabilities = Capabilities {
        resume: check.version_ok
            && check
                .capabilities
                .as_ref()
                .and_then(|caps| caps["loadSession"].as_bool())
                == Some(true),
        ..Capabilities::default()
    };
    owner
        .finish_check(
            operation,
            check_id,
            CheckReport {
                launchable: check.launchable,
                protocol_supported: check.version_ok,
                auth: AuthState::Unknown,
                capabilities,
            },
        )
        .await
}

/// Drive one already-open session. The caller owns process cleanup on error and
/// must not send the same prompt again after an ambiguous result.
pub async fn run_prompt(
    owner: &impl HandlerClient,
    agent: &mut Agent,
    attempt: &str,
    prompt: String,
    mut operation: impl FnMut() -> String,
    cancel: impl Future<Output = ()>,
) -> io::Result<FinishReply> {
    if !matches!(agent.policy, super::PermissionPolicy::Ask) {
        return Err(io::Error::other(
            "Core step one cannot authorize ACP permissions",
        ));
    }
    if agent.active.is_some() || !agent.pending.is_empty() {
        return Err(io::Error::other("Agent session already has a prompt"));
    }
    agent.hold_prompt(prompt)?;
    if !agent.start_next()? {
        return Err(io::Error::other("Agent prompt did not start"));
    }
    let mut cancel = std::pin::pin!(cancel);
    let mut cancelled = false;
    loop {
        let event = tokio::select! {
            biased;
            () = &mut cancel, if !cancelled => {
                agent.cancel()?;
                cancelled = true;
                continue;
            }
            event = agent.next_event() => event?,
        };
        let update = match event {
            Event::Finished { reason } => {
                let outcome = if cancelled || reason == "cancelled" {
                    Outcome::Cancelled
                } else if reason == "end_turn" {
                    Outcome::Completed
                } else {
                    Outcome::Failed
                };
                let session = Some(agent.session_id.clone());
                let mut receipt = owner
                    .finish(&operation(), attempt, outcome, session.clone())
                    .await?;
                if matches!(&receipt, FinishReply::Cancelled { attempt_id } if attempt_id == attempt)
                    && outcome != Outcome::Cancelled
                {
                    // The prior receipt explicitly fenced completion, not an ambiguous send.
                    receipt = owner
                        .finish(&operation(), attempt, Outcome::Cancelled, session)
                        .await?;
                }
                if matches!(&receipt, FinishReply::Cancelled { attempt_id } if attempt_id != attempt)
                {
                    return Err(io::Error::other("Wrong cancelled attempt"));
                }
                return Ok(receipt);
            }
            Event::TextDelta(delta) => Update::Text { delta },
            Event::ToolCall(tool) => Update::ToolCall {
                call_id: tool.id,
                name: tool
                    .title
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "ACP tool".into()),
                arguments: tool.input.unwrap_or(Value::Null).to_string(),
            },
            Event::ToolResult(tool) => Update::ToolResult {
                call_id: tool.id,
                output: tool.output.or(tool.content).map_or_else(
                    String::new,
                    |value| match value {
                        Value::String(text) => text,
                        other => other.to_string(),
                    },
                ),
            },
            Event::Approval {
                id,
                automated: None,
                ..
            } => {
                // The published Core wire cannot represent an approval. Deny it.
                agent.answer_permission(id, None)?;
                continue;
            }
            _ => continue,
        };
        if let AppendReply::Cancelled { attempt_id } =
            owner.append(&operation(), attempt, update).await?
        {
            if attempt_id.is_some_and(|id| id != attempt) {
                return Err(io::Error::other("Wrong cancelled attempt"));
            }
            agent.cancel()?;
            cancelled = true;
        }
    }
}

#[cfg(test)]
mod tests;
