//! Adapter for the published Core #612 step-one handler wire.
//!
//! The handler key stays in owner IPC and is never an agent origin.

use std::{future::Future, io, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    fn wait(&self, operation: Option<&str>) -> impl Future<Output = io::Result<Work>> + Send;
    fn append(
        &self,
        operation: Option<&str>,
        attempt: &str,
        update: Update,
    ) -> impl Future<Output = io::Result<AppendReply>> + Send;
    fn finish(
        &self,
        operation: Option<&str>,
        attempt: &str,
        outcome: Outcome,
        session: Option<String>,
    ) -> impl Future<Output = io::Result<FinishReply>> + Send;
    fn finish_check(
        &self,
        operation: Option<&str>,
        check_id: &str,
        report: CheckReport,
    ) -> impl Future<Output = io::Result<CheckReply>> + Send;
}

// These bodies mirror Core's published step-one facts, not a relay envelope.
// The relay transport must translate them once Core publishes its CLI contract.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Update {
    Text {
        delta: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    ToolResult {
        call_id: String,
        output: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    pub launchable: bool,
    pub protocol_supported: bool,
    pub auth: AuthState,
    pub capabilities: Capabilities,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Unknown,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub cwd_change: bool,
    pub resume: bool,
    pub rewind: bool,
    pub branch: bool,
    pub model_options: bool,
    pub mid_turn_input: bool,
}

pub mod runtime;

/// Stage one is the only check published on this wire. No session or prompt.
pub async fn run_check(
    owner: &impl HandlerClient,
    operation: Option<&str>,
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
                    .finish(None, attempt, outcome, session.clone())
                    .await?;
                if matches!(&receipt, FinishReply::Cancelled { attempt_id } if attempt_id == attempt)
                    && outcome != Outcome::Cancelled
                {
                    // The prior receipt explicitly fenced completion, not an ambiguous send.
                    receipt = owner
                        .finish(None, attempt, Outcome::Cancelled, session)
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
        if let AppendReply::Cancelled { attempt_id } = owner.append(None, attempt, update).await? {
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
