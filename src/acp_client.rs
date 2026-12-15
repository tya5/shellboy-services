//! Native ACP stdio client for diagnostics and delegated Turns.
//! This module does not issue Core calls or execute a tool on behalf of an agent.

pub mod handler;
#[cfg(test)]
mod tests;
mod wire;

use serde_json::{Value, json};
use std::{collections::VecDeque, ffi::OsString, io, path::Path};
use wire::{SendDisposition, Wire, invalid, response};

const MAX_PENDING: usize = 16;
const MAX_PROMPT_BYTES: usize = 64 * 1024;

impl<'a> Launch<'a> {
    pub fn new(argv: &'a [OsString], env: &'a [(OsString, OsString)]) -> Self {
        Self {
            argv,
            env,
            #[cfg(test)]
            test_stderr: None,
        }
    }
}

/// The caller supplies the complete process environment, including any Thread
/// identity, owner endpoint and PATH it intends the native process to inherit.
pub struct Launch<'a> {
    pub argv: &'a [OsString],
    pub env: &'a [(OsString, OsString)],
    #[cfg(test)]
    test_stderr: Option<std::process::Stdio>,
}

#[derive(Debug)]
pub struct Handshake {
    pub version: u64,
    pub capabilities: Value,
}

impl Handshake {
    fn supports_resume(&self) -> bool {
        self.version == 2 || (self.version == 1 && self.capabilities["loadSession"] == true)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Auth {
    Unknown,
    SignedIn,
    NotSignedIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChildExit {
    pub status: std::process::ExitStatus,
    pub termination_requested: bool,
}

#[derive(Debug)]
struct SavedSessionLoadFailed(io::Error);

impl std::fmt::Display for SavedSessionLoadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for SavedSessionLoadFailed {}

#[derive(Debug)]
struct StartupFailure {
    cause: io::Error,
    disposition: io::Result<ChildExit>,
}

impl std::fmt::Display for StartupFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Agent startup failed ({}); child disposition: {:?}",
            self.cause, self.disposition
        )
    }
}

impl std::error::Error for StartupFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[derive(Debug)]
pub struct Check {
    pub launchable: bool,
    pub version_ok: bool,
    pub resume: bool,
    pub capabilities: Option<Value>,
    pub auth: Auth,
    pub auth_label: Option<String>,
    pub cleanup_ok: Option<bool>,
    pub spawn_error: Option<handler::LaunchFailure>,
    pub exit: Option<ChildExit>,
    pub cancelled: bool,
    pub message: &'static str,
    /// Model IDs the agent offered in a throwaway session, in its order.
    pub models: Vec<String>,
}

/// The Check coordinator distinguishes its time budget from owner shutdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckCutoff {
    BudgetExpired,
    OwnerStopping,
}

/// Stage 1 only. The process is diagnostic-scoped. It never prompts; after a
/// supported handshake it opens one throwaway session to read the offered
/// models and deletes or closes it where the agent supports that.
pub async fn check(launch: Launch<'_>, cutoff: impl Future<Output = CheckCutoff>) -> Check {
    let mut cutoff = std::pin::pin!(cutoff);
    let mut check = Check {
        launchable: false,
        version_ok: false,
        resume: false,
        capabilities: None,
        auth: Auth::Unknown,
        auth_label: None,
        cleanup_ok: None,
        spawn_error: None,
        exit: None,
        cancelled: false,
        message: "Could not launch agent",
        models: Vec::new(),
    };
    let mut wire = match Wire::spawn(launch, None) {
        Ok(wire) => wire,
        Err(error) => {
            check.spawn_error = handler::classify_launch_error(&error);
            return check;
        }
    };
    {
        check.launchable = true;
        check.message = "Agent handshake failed";
        let scratch;
        let mut cleanup_queued = false;
        let handshake = tokio::select! {
            biased;
            _ = &mut cutoff => {
                check.cancelled = true;
                check.message = "Agent diagnostic cancelled";
                None
            }
            result = initialize(&mut wire) => result.ok(),
        };
        if let Some(handshake) = handshake {
            check.version_ok = matches!(handshake.version, 1 | 2);
            check.resume = handshake.supports_resume();
            check.message = if check.version_ok {
                "Agent handshake complete"
            } else {
                "Unsupported agent protocol version"
            };
            if check.version_ok {
                scratch = tempfile::Builder::new()
                    .prefix("shellboy-acp-probe")
                    .tempdir();
                // A failed probe leaves the list empty; the handshake result stands.
                tokio::select! {
                    biased;
                    _ = &mut cutoff => {
                        check.cancelled = true;
                        check.message = "Agent diagnostic cancelled";
                    }
                    catalog = async { probe_models(&mut wire, scratch.as_ref().map_err(|_| invalid("Cannot open probe folder"))?.path()).await } => {
                        if let Ok((session, models)) = catalog {
                            check.models = models;
                            cleanup_queued = if handshake.version == 2 {
                                wire.request("session/close", json!({"sessionId":session})).is_ok()
                            } else {
                                queue_probe_cleanup(&mut wire, &handshake.capabilities, session)
                            };
                        }
                    }
                };
            }
            if check.version_ok
                && !check.cancelled
                && handshake.capabilities["auth"]["status"].is_object()
            {
                match optional_auth(&mut wire, &mut cutoff).await {
                    Ok(Some(status)) => (check.auth, check.auth_label) = check_auth_fields(&status),
                    Ok(None) | Err(CheckCutoff::BudgetExpired) => {}
                    Err(CheckCutoff::OwnerStopping) => {
                        check.cancelled = true;
                        check.message = "Agent diagnostic cancelled";
                    }
                }
            }
            check.capabilities = Some(handshake.capabilities);
        }
        check.exit = if cleanup_queued {
            wire.shutdown_with_cleanup().await.ok()
        } else {
            wire.shutdown().await.ok()
        };
        let cleaned = check.exit.is_some();
        check.cleanup_ok = Some(cleaned);
        if !cleaned {
            check.message = "Agent diagnostic cleanup failed";
        }
    }
    check
}

async fn optional_auth(
    wire: &mut Wire,
    cutoff: impl Future<Output = CheckCutoff>,
) -> Result<Option<Value>, CheckCutoff> {
    let Ok(id) = wire.request("auth/status", json!({})) else {
        return Ok(None);
    };
    let result = tokio::select! {
        biased;
        reason = cutoff => Err(reason),
        status = receive_reply(wire, id) => Ok(status.ok()),
    };
    // Cleanup may flush a queued session deletion, not a new auth request.
    // A partially written frame stays with the wire owner to preserve framing.
    wire.retire_unsent(id);
    result
}

fn check_auth_fields(status: &Value) -> (Auth, Option<String>) {
    match status["state"].as_str() {
        Some("authenticated") => {
            let label = status["accounts"].as_array().and_then(|accounts| {
                let mut active = accounts.iter().filter(|account| account["active"] == true);
                let account = active.next()?;
                if active.next().is_some() {
                    return None;
                }
                account["label"]
                    .as_str()
                    .filter(|label| {
                        !label.trim().is_empty()
                            && label.len() <= 256
                            && !label.chars().any(char::is_control)
                    })
                    .map(str::to_owned)
            });
            (Auth::SignedIn, label)
        }
        Some("unauthenticated") => (Auth::NotSignedIn, None),
        _ => (Auth::Unknown, None),
    }
}

/// Opens an unprompted throwaway session and captures its declared model list.
async fn probe_models(wire: &mut Wire, folder: &Path) -> io::Result<(String, Vec<String>)> {
    let cwd = folder
        .to_str()
        .filter(|_| folder.is_absolute())
        .ok_or_else(|| invalid("Probe folder must be absolute UTF-8"))?;
    let reply = exchange(wire, "session/new", json!({"cwd":cwd, "mcpServers":[]})).await?;
    let session = text(&reply, "sessionId")?.to_owned();
    let models = select_option(
        reply
            .get("configOptions")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice),
        "model",
    )
    .map_or_else(Vec::new, |option| {
        option.values.into_iter().map(str::to_owned).collect()
    });
    Ok((session, models))
}

fn queue_probe_cleanup(wire: &mut Wire, capabilities: &Value, session: String) -> bool {
    let end = &capabilities["sessionCapabilities"];
    let method = if end["delete"].is_object() {
        Some("session/delete")
    } else if end["close"].is_object() {
        Some("session/close")
    } else {
        None
    };
    method.is_some_and(|method| wire.request(method, json!({"sessionId":session})).is_ok())
}

/// One request and its response, refusing agent-initiated requests meanwhile.
async fn exchange(wire: &mut Wire, method: &str, params: Value) -> io::Result<Value> {
    let id = wire.request(method, params)?;
    receive_reply(wire, id).await
}

async fn receive_reply(wire: &mut Wire, id: u64) -> io::Result<Value> {
    loop {
        let frame = wire.receive().await?;
        if let Some(reply) = response(&frame, id) {
            return reply.cloned();
        }
        wire.refuse_request(&frame)?;
    }
}

struct SelectOption<'a> {
    id: &'a str,
    current: &'a str,
    values: Vec<&'a str>,
}

fn select_option<'a>(options: &'a [Value], category: &str) -> Option<SelectOption<'a>> {
    let mut matches = options
        .iter()
        .filter(|option| option["category"] == category);
    let option = matches.next()?;
    if matches.next().is_some() || option["type"] != "select" {
        return None;
    }
    let id = option["id"].as_str().filter(|id| !id.is_empty())?;
    let current = option["currentValue"].as_str()?;
    let mut values = Vec::new();
    for entry in option["options"].as_array()? {
        let entries = entry["options"]
            .as_array()
            .map_or(std::slice::from_ref(entry), Vec::as_slice);
        for value in entries.iter().filter_map(|item| item["value"].as_str()) {
            if !value.is_empty() && !values.contains(&value) {
                values.push(value);
            }
        }
    }
    Some(SelectOption {
        id,
        current,
        values,
    })
}

async fn initialize(wire: &mut Wire) -> io::Result<Handshake> {
    let id = wire.request(
        "initialize",
        json!({"protocolVersion":2, "capabilities":{}, "clientCapabilities":{}}),
    )?;
    loop {
        let frame = wire.receive().await?;
        if let Some(result) = response(&frame, id) {
            let result = result?;
            let version = result["protocolVersion"]
                .as_u64()
                .ok_or_else(|| invalid("Missing agent protocol version"))?;
            let capabilities = match result.get(if version == 2 {
                "capabilities"
            } else {
                "agentCapabilities"
            }) {
                None => json!({}),
                Some(value) if value.is_object() => value.clone(),
                _ => return Err(invalid("Invalid agent capabilities")),
            };
            return Ok(Handshake {
                version,
                capabilities,
            });
        }
        wire.refuse_request(&frame)?;
    }
}

#[derive(Clone, Copy)]
pub enum PermissionPolicy {
    Allow,
    /// The caller gets an approval event and answers it through `answer_permission`.
    Ask,
}

#[derive(Debug)]
pub struct Tool {
    pub id: String,
    pub title: Option<String>,
    pub status: Option<String>,
    pub content: Option<Value>,
    pub input: Option<Value>,
    pub output: Option<Value>,
}

impl Tool {
    fn parse(payload: &Value) -> io::Result<Self> {
        Ok(Self {
            id: text(payload, "toolCallId")?.to_owned(),
            title: payload["title"].as_str().map(str::to_owned),
            status: payload["status"].as_str().map(str::to_owned),
            content: payload.get("content").cloned(),
            input: payload.get("rawInput").cloned(),
            output: payload.get("rawOutput").cloned(),
        })
    }
}

#[derive(Debug)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct AttemptUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_creation_tokens: Option<u64>,
}

impl AttemptUsage {
    fn from_prompt_reply(reply: &Value) -> Option<Self> {
        // PromptResponse.usage is scoped to the exact request; usage_update
        // can instead describe context occupancy or autonomous work.
        // Core accepts each counter only within the signed 64-bit range.
        let count = |key: &str| {
            reply
                .get("usage")?
                .get(key)?
                .as_u64()
                .filter(|count| i64::try_from(*count).is_ok())
        };
        let usage = Self {
            input_tokens: count("inputTokens"),
            output_tokens: count("outputTokens"),
            cached_tokens: count("cachedReadTokens"),
            cache_creation_tokens: count("cachedWriteTokens"),
        };
        (usage != Self::default()).then_some(usage)
    }
}

#[derive(Debug)]
pub enum Event {
    TextDelta(String),
    ToolCall(Tool),
    ToolProgress(Tool),
    ToolResult(Tool),
    Plan(Value),
    Approval {
        id: u64,
        tool: Tool,
        choices: Vec<Choice>,
        automated: Option<Option<String>>,
    },
    Refused(handler::FinishObservation),
    Finished {
        reason: String,
        observation: handler::FinishObservation,
    },
}

fn text<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| invalid("Missing agent text field"))
}

#[derive(Debug)]
struct SelectionRefused;

impl std::fmt::Display for SelectionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent selection refused")
    }
}

impl std::error::Error for SelectionRefused {}

fn selection_refused() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, SelectionRefused)
}

struct PendingApproval {
    key: u64,
    id: Value,
    options: Vec<String>,
}

#[derive(PartialEq, Eq)]
enum PromptPhase {
    Running,
    Cancelling,
    CancelledBeforeSend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptCancellation {
    NotSent,
    MayHaveRun,
}

struct Active {
    id: u64,
    phase: PromptPhase,
    approval: Option<PendingApproval>,
    v2: V2Prompt,
}

#[derive(Default)]
struct V2Prompt {
    accepted: Option<String>,
    inserted: Option<String>,
    held: VecDeque<Value>,
    bytes: usize,
}

impl V2Prompt {
    fn owns_output(&self) -> bool {
        self.accepted.is_some() && self.accepted == self.inserted
    }

    fn validate_identity(&self) -> io::Result<()> {
        if self.accepted.is_some() && self.inserted.is_some() && !self.owns_output() {
            return Err(invalid("ACP prompt insertion identity mismatch"));
        }
        Ok(())
    }
}

struct HeldPrompt {
    text: String,
    model: Option<String>,
    effort: Option<String>,
}

/// The caller owns one instance per Thread. It alone drives reads and writes.
/// Control methods enqueue frames; `next_event` pumps both pipes and may be
/// raced with control input. After an I/O or protocol error, shut down the agent.
pub struct Agent {
    wire: Wire,
    pub handshake: Handshake,
    pub session_id: String,
    config_options: Vec<Value>,
    /// The options as the session started, so an empty selection restores them.
    initial_options: Vec<Value>,
    policy: PermissionPolicy,
    pending: VecDeque<HeldPrompt>,
    active: Option<Active>,
    approval_serial: u64,
    foreground_busy: bool,
}

#[derive(Clone, Copy)]
enum SessionStartup {
    Fresh,
    Loaded,
}

impl Agent {
    pub async fn open(
        launch: Launch<'_>,
        cwd: &Path,
        saved: Option<&str>,
        policy: PermissionPolicy,
        cancel: impl Future<Output = ()>,
    ) -> io::Result<Self> {
        Self::open_with_exit(launch, cwd, saved, policy, cancel, async { Ok(()) }, false)
            .await
            .map(|(agent, _)| agent)
    }

    async fn open_with_exit(
        launch: Launch<'_>,
        cwd: &Path,
        saved: Option<&str>,
        policy: PermissionPolicy,
        cancel: impl Future<Output = ()>,
        report_exit: impl Future<Output = io::Result<()>> + Send + 'static,
        fresh_without_resume: bool,
    ) -> io::Result<(Self, SessionStartup)> {
        let session_cwd = cwd
            .to_str()
            .filter(|_| cwd.is_absolute())
            .ok_or_else(|| invalid("Agent cwd must be absolute UTF-8"))?;
        let mut wire = Wire::spawn_with_exit(launch, Some(cwd), report_exit)?;
        let startup = tokio::select! {
            biased;
            () = cancel => Err(io::Error::new(io::ErrorKind::Interrupted, "Agent startup cancelled")),
            result = open_session(&mut wire, session_cwd, saved, fresh_without_resume) => result,
        };
        let OpenedSession {
            handshake,
            session_id,
            config_options,
            startup,
            foreground_busy,
        } = match startup {
            Ok(session) => session,
            Err(cause) => {
                let disposition = wire.shutdown().await;
                return Err(io::Error::new(
                    cause.kind(),
                    StartupFailure { cause, disposition },
                ));
            }
        };
        Ok((
            Self {
                wire,
                handshake,
                session_id,
                initial_options: config_options.clone(),
                config_options,
                policy,
                pending: VecDeque::new(),
                active: None,
                approval_serial: 0,
                foreground_busy,
            },
            startup,
        ))
    }

    async fn read_idle_frame(&mut self) -> io::Result<()> {
        let frame = self.wire.receive().await?;
        self.handle_idle_frame(&frame)
    }

    fn handle_idle_frame(&mut self, frame: &Value) -> io::Result<()> {
        if self.handshake.version == 2
            && let Some(update) = self.session_update(frame)
        {
            self.observe_unprompted(update);
        }
        if !self.apply_config_update(frame)? {
            self.wire.refuse_request(frame)?;
        }
        Ok(())
    }

    fn session_update<'a>(&self, frame: &'a Value) -> Option<&'a Value> {
        let params = &frame["params"];
        (frame.get("id").is_none()
            && frame["method"] == "session/update"
            && params["sessionId"] == self.session_id)
            .then_some(&params["update"])
    }

    fn observe_unprompted(&mut self, update: &Value) {
        if let Some(busy) = foreground_state(update)
            && std::mem::replace(&mut self.foreground_busy, busy) != busy
        {
            if busy {
                eprintln!("ACP unsolicited foreground work started");
            } else {
                eprintln!("ACP unsolicited foreground work settled");
            }
        }
    }

    pub async fn shutdown(self) -> io::Result<ChildExit> {
        self.wire.shutdown().await
    }

    fn reported_selection(&self) -> Option<handler::ReportedSelection> {
        let reported = |category: &str| {
            let value = select_option(&self.config_options, category)?.current;
            (!value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control))
                .then(|| value.to_owned())
        };
        let model = reported("model");
        let effort = reported("thought_level");
        (model.is_some() || effort.is_some())
            .then_some(handler::ReportedSelection { model, effort })
    }

    fn apply_config_update(&mut self, frame: &Value) -> io::Result<bool> {
        let params = &frame["params"];
        let update = &params["update"];
        if frame.get("id").is_some()
            || frame["method"] != "session/update"
            || params["sessionId"] != self.session_id
            || update["sessionUpdate"] != "config_option_update"
        {
            return Ok(false);
        }
        self.config_options = update["configOptions"]
            .as_array()
            .ok_or_else(|| invalid("Invalid agent option declaration"))?
            .clone();
        Ok(true)
    }

    async fn set_option(&mut self, config_id: &str, value: &str) -> io::Result<()> {
        let id = self.wire.request(
            "session/set_config_option",
            json!({"sessionId":self.session_id,"configId":config_id,"value":value}),
        )?;
        loop {
            let frame = self.wire.receive().await?;
            if let Some(reply) = response(&frame, id) {
                if frame["jsonrpc"] == "2.0"
                    && frame.get("result").is_none()
                    && frame["error"]["code"].as_i64().is_some()
                    && frame["error"]["message"].is_string()
                {
                    return Err(selection_refused());
                }
                self.config_options = reply?["configOptions"]
                    .as_array()
                    .ok_or_else(|| invalid("Invalid agent option declaration"))?
                    .clone();
                return Ok(());
            }
            self.handle_idle_frame(&frame)?;
        }
    }

    async fn request_selections(
        &mut self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> io::Result<()> {
        for (category, chosen) in [("model", model), ("thought_level", effort)] {
            let target = chosen.filter(|value| !value.is_empty()).or_else(|| {
                select_option(&self.initial_options, category).map(|option| option.current)
            });
            let Some(target) = target else { continue };
            let option = select_option(&self.config_options, category)
                .filter(|option| option.values.contains(&target))
                .ok_or_else(|| invalid("Agent does not declare the requested option"))?;
            if option.current != target {
                let (id, target) = (option.id.to_owned(), target.to_owned());
                self.set_option(&id, &target).await?;
            }
        }
        Ok(())
    }

    pub fn hold_prompt(&mut self, text: String) -> io::Result<()> {
        self.hold_selected_prompt(text, None, None)
    }

    fn hold_selected_prompt(
        &mut self,
        text: String,
        model: Option<String>,
        effort: Option<String>,
    ) -> io::Result<()> {
        if text.len() > MAX_PROMPT_BYTES || self.pending.len() >= MAX_PENDING {
            return Err(invalid("Agent prompt queue limit exceeded"));
        }
        self.pending.push_back(HeldPrompt {
            text,
            model,
            effort,
        });
        Ok(())
    }

    /// Reserves a held prompt only once the prior prompt has settled. Wire owns
    /// the distinction between a reservation and a write that has started.
    /// The caller decides when it is ready to dispatch (e.g. after settlement).
    pub async fn start_next(&mut self) -> io::Result<bool> {
        if self.active.is_some() {
            return Ok(false);
        }
        let Some(HeldPrompt {
            text,
            model,
            effort,
        }) = self.pending.pop_front()
        else {
            return Ok(false);
        };
        self.request_selections(model.as_deref(), effort.as_deref())
            .await?;
        while self.foreground_busy {
            self.read_idle_frame().await?;
        }
        let id = self.wire.request(
            "session/prompt",
            json!({
                "sessionId":self.session_id, "prompt":[{"type":"text", "text":text}]
            }),
        )?;
        self.active = Some(Active {
            id,
            phase: PromptPhase::Running,
            approval: None,
            v2: V2Prompt::default(),
        });
        Ok(true)
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        self.cancel_prompt().map(|_| ())
    }

    fn cancel_prompt(&mut self) -> io::Result<PromptCancellation> {
        let Some(active) = self.active.as_mut() else {
            return Ok(PromptCancellation::MayHaveRun);
        };
        match active.phase {
            PromptPhase::CancelledBeforeSend => return Ok(PromptCancellation::NotSent),
            PromptPhase::Cancelling => return Ok(PromptCancellation::MayHaveRun),
            PromptPhase::Running => {}
        }
        if matches!(
            self.wire.retire_unsent(active.id),
            SendDisposition::UnsentRetired
        ) {
            active.phase = PromptPhase::CancelledBeforeSend;
            return Ok(PromptCancellation::NotSent);
        }
        active.phase = PromptPhase::Cancelling;
        self.wire.send(json!({"jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":self.session_id}}))?;
        if let Some(pending) = active.approval.take() {
            self.permission_response(pending.id, None)?;
        }
        Ok(PromptCancellation::MayHaveRun)
    }

    pub fn answer_permission(&mut self, key: u64, option: Option<&str>) -> io::Result<()> {
        let active = self
            .active
            .as_mut()
            .ok_or_else(|| invalid("No active prompt"))?;
        let pending = active
            .approval
            .as_ref()
            .ok_or_else(|| invalid("No pending approval"))?;
        if pending.key != key {
            return Err(invalid("Stale approval"));
        }
        if option.is_some_and(|choice| !pending.options.iter().any(|value| value == choice)) {
            return Err(invalid("Unknown approval option"));
        }
        let id = active.approval.take().expect("checked approval").id;
        self.permission_response(id, option)
    }

    fn permission_response(&mut self, id: Value, option: Option<&str>) -> io::Result<()> {
        let outcome = match option {
            Some(option) => json!({"outcome":"selected", "optionId":option}),
            None => json!({"outcome":"cancelled"}),
        };
        self.wire
            .send(json!({"jsonrpc":"2.0", "id":id, "result":{"outcome":outcome}}))
    }

    /// Read one event. A human decision can stay pending while the caller
    /// handles cancellation; a cancelled prompt cannot publish late deltas.
    pub async fn next_event(&mut self) -> io::Result<Event> {
        loop {
            let active = self
                .active
                .as_ref()
                .ok_or_else(|| invalid("No active prompt"))?;
            if active.phase == PromptPhase::CancelledBeforeSend {
                self.active = None;
                return Ok(Event::Finished {
                    reason: "cancelled".into(),
                    observation: handler::FinishObservation::default(),
                });
            }
            let id = active.id;
            let v2 = self.handshake.version == 2;
            let ready = if v2 {
                let state = &mut self.active.as_mut().expect("active prompt").v2;
                if state.owns_output() {
                    state.held.pop_front()
                } else {
                    None
                }
            } else {
                None
            };
            let frame = match ready {
                Some(frame) => frame,
                None => self.wire.receive_prompt(id).await?,
            };
            if let Some(reply) = response(&frame, id) {
                if frame["jsonrpc"] == "2.0"
                    && frame.get("result").is_none()
                    && frame["error"]["code"].as_i64().is_some()
                    && frame["error"]["message"].is_string()
                {
                    self.active = None;
                    return Ok(Event::Refused(handler::FinishObservation {
                        usage: None,
                        reported_selection: self.reported_selection(),
                        session_started_fresh: false,
                    }));
                }
                let reply = reply?;
                if v2 {
                    let state = &mut self.active.as_mut().expect("active prompt").v2;
                    state.accepted = Some(text(reply, "messageId")?.to_owned());
                    state.validate_identity()?;
                    continue;
                }
                let reason = text(reply, "stopReason")?.to_owned();
                let usage = AttemptUsage::from_prompt_reply(reply);
                self.active = None;
                return Ok(Event::Finished {
                    reason,
                    observation: handler::FinishObservation {
                        usage,
                        reported_selection: self.reported_selection(),
                        session_started_fresh: false,
                    },
                });
            }
            if self.apply_config_update(&frame)? {
                continue;
            }
            if v2 {
                if let Some(event) = self.process_v2_frame(frame)? {
                    return Ok(event);
                }
                continue;
            }
            let running =
                self.active.as_ref().expect("active prompt").phase == PromptPhase::Running;
            let params = &frame["params"];
            match frame["method"].as_str() {
                Some("session/update") if params["sessionId"] == self.session_id && running => {
                    if let Some(event) = map_update(&params["update"])? {
                        return Ok(event);
                    }
                }
                Some("session/request_permission") if params["sessionId"] == self.session_id => {
                    if let Some(event) = self.permission(&frame)? {
                        return Ok(event);
                    }
                }
                _ => self.wire.refuse_request(&frame)?,
            }
        }
    }

    fn process_v2_frame(&mut self, frame: Value) -> io::Result<Option<Event>> {
        let update = self.session_update(&frame);
        let active = self.active.as_mut().expect("active prompt");
        if let Some(update) = update
            && matches!(
                update["sessionUpdate"].as_str(),
                Some("user_message" | "user_message_chunk")
            )
        {
            let id = text(update, "messageId")?;
            if active
                .v2
                .inserted
                .as_deref()
                .is_some_and(|previous| previous != id)
            {
                return Err(invalid("Unexpected second ACP prompt insertion"));
            }
            active.v2.inserted = Some(id.to_owned());
            active.v2.validate_identity()?;
            return Ok(None);
        }
        if !active.v2.owns_output() {
            if active.v2.inserted.is_some() {
                // The agent can emit output and settle before answering the request.
                let bytes = serde_json::to_vec(&frame)?.len();
                active.v2.bytes += bytes;
                if active.v2.held.len() >= 128 || active.v2.bytes > 1024 * 1024 {
                    return Err(invalid("ACP prompt acceptance buffer exceeded"));
                }
                active.v2.held.push_back(frame);
            } else {
                // Before insertion, a state update can describe a pre-insertion
                // hook or independent work. Neither is attributable to this grant.
                if let Some(busy) = update.and_then(foreground_state) {
                    self.foreground_busy = busy;
                }
                self.wire.refuse_request(&frame)?;
            }
            return Ok(None);
        }
        let running = active.phase == PromptPhase::Running;
        if let Some(update) = update {
            if let Some(busy) = foreground_state(update) {
                self.foreground_busy = busy;
                if !busy {
                    let held = std::mem::take(&mut active.v2.held);
                    self.active = None;
                    for later in held {
                        self.handle_idle_frame(&later)?;
                    }
                    return Ok(Some(Event::Finished {
                        reason: update["stopReason"]
                            .as_str()
                            .unwrap_or("unknown")
                            .to_owned(),
                        observation: handler::FinishObservation {
                            reported_selection: self.reported_selection(),
                            ..Default::default()
                        },
                    }));
                }
                return Ok(None);
            }
            return if running {
                map_v2_update(update)
            } else {
                Ok(None)
            };
        }
        if frame["method"] == "session/request_permission"
            && frame["params"]["sessionId"] == self.session_id
        {
            self.permission(&frame)
        } else {
            self.wire.refuse_request(&frame)?;
            Ok(None)
        }
    }

    fn permission(&mut self, frame: &Value) -> io::Result<Option<Event>> {
        let id = frame
            .get("id")
            .filter(|id| id.is_string() || id.is_number())
            .ok_or_else(|| invalid("Missing permission request ID"))?
            .clone();
        let active = self.active.as_mut().expect("permission with active prompt");
        if active.phase == PromptPhase::Cancelling {
            self.permission_response(id, None)?;
            return Ok(None);
        }
        if active.approval.is_some() {
            return Err(invalid("Overlapping permission requests are unsupported"));
        }
        let params = &frame["params"];
        let tool = Tool::parse(&params["toolCall"])?;
        let options = params["options"]
            .as_array()
            .ok_or_else(|| invalid("Missing permission choices"))?;
        let choices = options
            .iter()
            .map(|item| {
                Ok(Choice {
                    id: text(item, "optionId")?.to_owned(),
                    label: text(item, "name")?.to_owned(),
                    kind: text(item, "kind")?.to_owned(),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.approval_serial = self
            .approval_serial
            .checked_add(1)
            .ok_or_else(|| invalid("Approval IDs exhausted"))?;
        let key = self.approval_serial;
        if matches!(self.policy, PermissionPolicy::Allow) {
            let selected = choices
                .iter()
                .find(|choice| choice.kind == "allow_once")
                .or_else(|| choices.iter().find(|choice| choice.kind == "allow_always"));
            let selected = selected.map(|choice| choice.id.clone());
            self.permission_response(id, selected.as_deref())?;
            Ok(Some(Event::Approval {
                id: key,
                tool,
                choices,
                automated: Some(selected),
            }))
        } else {
            active.approval = Some(PendingApproval {
                key,
                id,
                options: choices.iter().map(|choice| choice.id.clone()).collect(),
            });
            Ok(Some(Event::Approval {
                id: key,
                tool,
                choices,
                automated: None,
            }))
        }
    }
}

struct OpenedSession {
    handshake: Handshake,
    session_id: String,
    config_options: Vec<Value>,
    startup: SessionStartup,
    foreground_busy: bool,
}

async fn open_session(
    wire: &mut Wire,
    session_cwd: &str,
    saved: Option<&str>,
    fresh_without_resume: bool,
) -> io::Result<OpenedSession> {
    let handshake = initialize(wire).await?;
    if !matches!(handshake.version, 1 | 2) {
        return Err(invalid("Unsupported agent protocol version"));
    }
    let saved = if fresh_without_resume && !handshake.supports_resume() {
        if saved.is_some() {
            eprintln!(
                "ACP agent does not advertise loadSession; starting a fresh session for this Turn"
            );
        }
        None
    } else {
        saved
    };
    let mut params = json!({"cwd":session_cwd, "mcpServers":[]});
    let method = if let Some(saved) = saved {
        if saved.is_empty() || !handshake.supports_resume() {
            return Err(invalid("Agent cannot load the saved session"));
        }
        params["sessionId"] = json!(saved);
        if handshake.version == 2 {
            "session/resume"
        } else {
            "session/load"
        }
    } else {
        "session/new"
    };
    let opened = async {
        let id = wire.request(method, params)?;
        let mut busy = false;
        loop {
            let frame = wire.receive().await?;
            if let Some(reply) = response(&frame, id) {
                let reply = reply?;
                let (session, startup) = match saved {
                    Some(id) => (id, SessionStartup::Loaded),
                    None => (text(reply, "sessionId")?, SessionStartup::Fresh),
                };
                if session.is_empty() {
                    return Err(invalid("Empty agent session ID"));
                }
                let options = match reply.get("configOptions") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(options)) => options.clone(),
                    _ => return Err(invalid("Invalid agent config options")),
                };
                return Ok(OpenedSession {
                    handshake,
                    session_id: session.to_owned(),
                    config_options: options,
                    startup,
                    foreground_busy: busy,
                });
            }
            // Saved transcript replay is not output from a new prompt.
            if handshake.version == 2
                && frame["method"] == "session/update"
                && saved.is_some_and(|id| frame["params"]["sessionId"] == id)
                && let Some(foreground) = foreground_state(&frame["params"]["update"])
            {
                busy = foreground;
            }
            wire.refuse_request(&frame)?;
        }
    }
    .await;
    opened.map_err(|cause: io::Error| {
        if saved.is_some() {
            io::Error::new(cause.kind(), SavedSessionLoadFailed(cause))
        } else {
            cause
        }
    })
}

fn foreground_state(update: &Value) -> Option<bool> {
    if update["sessionUpdate"] != "state_update" {
        return None;
    }
    match update["state"].as_str()? {
        "running" | "requires_action" => Some(true),
        "idle" => Some(false),
        _ => None,
    }
}

fn map_v2_update(update: &Value) -> io::Result<Option<Event>> {
    match update["sessionUpdate"].as_str() {
        Some("agent_message") => {
            let content = update["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<String>();
            Ok((!content.is_empty()).then_some(Event::TextDelta(content)))
        }
        Some("tool_call_update")
            if update["title"].is_string()
                && !matches!(update["status"].as_str(), Some("completed" | "failed")) =>
        {
            Ok(Some(Event::ToolCall(Tool::parse(update)?)))
        }
        _ => map_update(update),
    }
}

fn map_update(update: &Value) -> io::Result<Option<Event>> {
    Ok(match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") if update["content"]["type"] == "text" => Some(
            Event::TextDelta(text(&update["content"], "text")?.to_owned()),
        ),
        Some("tool_call") => Some(Event::ToolCall(Tool::parse(update)?)),
        Some("tool_call_update") => {
            let tool = Tool::parse(update)?;
            if matches!(tool.status.as_deref(), Some("completed" | "failed")) {
                Some(Event::ToolResult(tool))
            } else {
                Some(Event::ToolProgress(tool))
            }
        }
        Some("plan") => Some(Event::Plan(update["entries"].clone())),
        _ => None,
    })
}
