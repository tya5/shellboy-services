//! Handler-side vocabulary from Core #612 (design `98287f1`). These are local
//! Rust types, not a wire schema. No transport, retry loop, or handler runtime.

use std::{future::Future, path::PathBuf};

use serde_json::Value;

macro_rules! opaque_ids {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub struct $name(pub String);
    )+};
}

opaque_ids!(OperationId, ClaimId, CheckId, BackendSession);

/// The authenticated owner/connection/handler generation is bound to the client
/// and its grants, not selectable by a Thread or by backend output.
pub trait HandlerClient {
    type Error;

    fn wait(
        &self,
        request: WaitRequest,
    ) -> impl Future<Output = Result<WaitReply, Self::Error>> + Send;
    fn append(
        &self,
        request: Append,
    ) -> impl Future<Output = Result<AppendReply, Self::Error>> + Send;
    fn finish(&self, request: Finish) -> impl Future<Output = Result<Receipt, Self::Error>> + Send;
    fn report_check(
        &self,
        report: CheckReport,
    ) -> impl Future<Output = Result<CheckReceipt, Self::Error>> + Send;
    fn declare_capabilities(
        &self,
        declaration: Capabilities,
    ) -> impl Future<Output = Result<Receipt, Self::Error>> + Send;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitRequest {
    /// Reuse this ID only to resolve the same wait, not to request fresh work.
    pub operation: OperationId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitReply {
    Work(Work),
    Cancel(Attempt),
    Settled(Attempt),
    TimedOut,
    Refused(Refusal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Work {
    Turn(Box<TurnGrant>),
    Check(CheckGrant),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub claim: ClaimId,
    pub thread_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub attempt_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnGrant {
    pub attempt: Attempt,
    pub cwd: PathBuf,
    pub input: String,
    pub initial_instructions: String,
    pub backend_session: Option<BackendSession>,
    pub options: Vec<OptionSelection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionSelection {
    pub option_id: String,
    pub value_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Append {
    /// An ambiguous reply permits only repetition of this exact identity and body.
    pub operation: OperationId,
    pub attempt: Attempt,
    pub update: Update,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    TextDelta(String),
    ToolCall {
        call_id: String,
        title: Option<String>,
        input: Option<Value>,
    },
    ToolResult {
        call_id: String,
        output: Option<Value>,
    },
    ApprovalRequested {
        call_id: String,
        approval_id: u64,
        choices: Vec<OptionValue>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppendReply {
    Accepted,
    Cancel,
    Refused(Refusal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finish {
    pub operation: OperationId,
    pub attempt: Attempt,
    pub outcome: TurnOutcome,
    pub backend_session: Option<BackendSession>,
    pub usage: AttemptUsage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnOutcome {
    Completed,
    Interrupted,
    Failed { diagnostic: String },
}

/// Only exact-attempt evidence. Missing counts are not zero. Reported-cost
/// representation awaits the shared Core usage projection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttemptUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Receipt {
    Accepted,
    Refused(Refusal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Retired,
    IdentityConflict,
    Other { diagnostic: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckGrant {
    pub request: CheckId,
    pub stage: CheckStage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStage {
    LaunchAndHandshake,
    TryReply,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckReport {
    pub request: CheckId,
    pub result: CheckResult,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckResult {
    LaunchAndHandshake(LaunchReport),
    TryReply(ReplyReport),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchReport {
    pub launchable: bool,
    /// Unknown when negotiation did not reach a version result.
    pub version_supported: Option<bool>,
    pub auth: AuthState,
    pub capabilities: Option<Capabilities>,
    pub diagnostic: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyReport {
    pub reply_received: bool,
    pub diagnostic: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckReceipt {
    Accepted,
    /// The owner cannot confirm an already-granted reply check; never rerun it.
    Uncertain,
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthState {
    SignedIn,
    NotSignedIn,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub cwd_change: Option<bool>,
    pub resume: Option<bool>,
    pub rewind: Option<bool>,
    pub branch: Option<bool>,
    pub mid_turn_input: Option<bool>,
    /// None means undeclared; an empty declaration means no selectable options.
    pub options: Option<Vec<DeclaredOption>>,
    pub usage_fields: Option<Vec<UsageField>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredOption {
    pub id: String,
    pub label: String,
    pub values: Vec<OptionValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionValue {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageField {
    InputTokens,
    OutputTokens,
    CachedInputTokens,
    ReasoningTokens,
}

impl Capabilities {
    /// Only protocol facts this ACP client can establish on initialize. The
    /// declared options and exact-attempt usage are not inferred from handshake.
    pub fn from_acp_v1(handshake: &super::Handshake) -> Option<Self> {
        (handshake.version == 1).then(|| Self {
            cwd_change: Some(false),
            resume: Some(handshake.capabilities["loadSession"].as_bool() == Some(true)),
            mid_turn_input: Some(false),
            ..Self::default()
        })
    }
}

#[cfg(test)]
mod tests;
