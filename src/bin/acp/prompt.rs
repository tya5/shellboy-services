use super::{Args, Outbound, Output, Result, questions, string};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    future::pending,
    sync::Weak,
};
use tokio::{sync::oneshot, task::JoinSet};

pub fn text(params: &Value) -> Result<String> {
    let mut text = String::new();
    for item in params["prompt"]
        .as_array()
        .ok_or("Expected text prompt blocks")?
    {
        if item["type"] != "text" {
            return Err("Only text prompt blocks are supported".into());
        }
        text.push_str(item["text"].as_str().ok_or("Invalid text block")?);
    }
    if text.trim().is_empty() {
        return Err("Prompt is empty".into());
    }
    Ok(text)
}

struct Display {
    frames: VecDeque<Value>,
    more: VecDeque<String>,
    thread: String,
    terminal: bool,
    previews: BTreeMap<String, Preview>,
    retired: HashSet<String>,
    shells: BTreeMap<String, Shell>,
    seen: HashSet<String>,
}

#[derive(Default)]
struct Preview {
    offset: u64,
    text: String,
    gap: bool,
}

struct Shell {
    cursor: Option<String>,
    background: bool,
    closed: bool,
}

impl Display {
    fn update(&mut self, update: Value) {
        self.frames.push_back(update_frame(&self.thread, update));
    }

    fn chunk(&mut self, id: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        self.update(json!({"sessionUpdate":"agent_message_chunk","messageId":id,"content":{"type":"text","text":text}}));
    }

    async fn live(&mut self, event: &Value, args: &Args, turn: &str) -> Result<()> {
        let mut updates = Vec::new();
        for row in event["live_text"].as_array().into_iter().flatten() {
            if row["thread_id"] != self.thread {
                continue;
            }
            let id = string(row, "attempt_id")?;
            if self.retired.contains(id) {
                continue;
            }
            // Core's public usage lookup supplies the exact owning Turn for an attempt.
            if !self.previews.contains_key(id) {
                let attempt = args.cli(&["usage", "get", "--attempt", id], None).await?;
                if attempt["turn_id"] != turn || attempt["thread_id"] != self.thread {
                    continue;
                }
                self.previews.insert(id.into(), Preview::default());
            }
            let preview = self.previews.get_mut(id).expect("attempt inserted");
            preview.gap |= row["gap"] == true;
            for delta in row["deltas"].as_array().into_iter().flatten() {
                if preview.gap {
                    break;
                }
                let offset = delta["offset"].as_u64().ok_or("Missing live text offset")?;
                if offset != preview.offset {
                    preview.gap = true;
                    break;
                }
                let text = delta["text"].as_str().ok_or("Missing live text")?;
                preview.offset += text.chars().count() as u64;
                if delta["reasoning"] != true {
                    if preview.text.len() + text.len() > super::FRAME {
                        preview.gap = true;
                        break;
                    }
                    preview.text.push_str(text);
                    updates.push((id.to_owned(), text.to_owned()));
                }
            }
        }
        for (id, text) in updates {
            self.chunk(&id, &text);
        }
        for end in event["attempt_ends"].as_array().into_iter().flatten() {
            let id = string(end, "attempt_id")?;
            if end["outcome"] == "not_adopted"
                && let Some(preview) = self.previews.remove(id)
                && !preview.text.is_empty()
            {
                self.retired.insert(id.into());
                self.chunk(id, "\n\n[This preview was not saved.]");
            }
        }
        Ok(())
    }

    async fn saved(&mut self, args: &Args, row: &Value) -> Result<()> {
        let id = string(row, "node_id")?;
        if !self.seen.insert(id.into()) {
            return Ok(());
        }
        let body = args
            .cli(
                &["history", "read", "--node", id, "--limit-bytes", "65536"],
                None,
            )
            .await?;
        let text = body["text"].as_str().ok_or("Missing saved answer text")?;
        let attempt = row["provenance"]["attempt_id"]
            .as_str()
            .or(body["provenance"]["attempt_id"].as_str());
        if let Some(attempt) = attempt {
            self.retired.insert(attempt.into());
        }
        if let Some(attempt) = attempt
            && let Some(preview) = self.previews.remove(attempt)
        {
            if let Some(suffix) = text.strip_prefix(&preview.text) {
                self.chunk(attempt, suffix);
            } else {
                self.chunk(attempt, "\n\n[This preview differs from the saved answer.]");
                self.chunk(id, text);
            }
        } else {
            self.chunk(id, text);
        }
        if !body["next_cursor"].is_null() {
            self.chunk(
                attempt.unwrap_or(id),
                "\n\n[Read the remaining saved answer in Shellboy History.]",
            );
        }
        Ok(())
    }

    async fn shell(&mut self, args: &Args, turn: &str, id: &str) -> Result<()> {
        if self.shells.get(id).is_some_and(|state| state.closed) {
            return Ok(());
        }
        let fact = args.cli(&["shell", "get", "--execution", id], None).await?;
        if fact["execution_id"] != id || fact["turn_id"] != turn || fact["thread_id"] != self.thread
        {
            return Ok(());
        }
        if !self.shells.contains_key(id) {
            let title = fact["command"]
                .as_str()
                .unwrap_or("Shell")
                .chars()
                .take(160)
                .collect::<String>();
            let mut card = json!({"sessionUpdate":"tool_call","toolCallId":id,"title":title,"kind":"execute","status":"in_progress"});
            if self.terminal {
                card["content"] = json!([{"type":"terminal","terminalId":id}]);
                card["_meta"] = json!({"terminal_info":{"terminal_id":id,"cwd":fact["cwd"]}});
            }
            self.update(card);
            self.shells.insert(
                id.into(),
                Shell {
                    cursor: None,
                    background: fact["foreground"] == false,
                    closed: false,
                },
            );
        }
        if self.terminal {
            let mut query = vec!["shell", "read", "--execution", id, "--limit-bytes", "16384"];
            if let Some(cursor) = self.shells[id].cursor.as_deref() {
                query.extend(["--cursor", cursor]);
            }
            let page = args.cli(&query, None).await?;
            if page["raw_bytes"] != 0 {
                let data = page["text"].as_str().ok_or("Missing shell output text")?;
                let cursor = string(&page, "cursor")?;
                if self.shells[id].cursor.as_deref() == Some(cursor) {
                    return Err("Shell output cursor did not advance".into());
                }
                self.shells.get_mut(id).expect("known shell").cursor = Some(cursor.into());
                if !data.is_empty() {
                    self.update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"_meta":{"terminal_output":{"terminal_id":id,"data":data}}}));
                }
                if fact["output_complete"] == true && page["output_complete"] != true {
                    self.more.push_back(id.into());
                    return Ok(());
                }
            }
        }
        if matches!(
            fact["state"].as_str(),
            Some("exited" | "failed" | "stopped")
        ) && fact["output_complete"] == true
        {
            let status = if fact["state"] == "exited" && fact["exit_code"] == 0 {
                "completed"
            } else {
                "failed"
            };
            self.finish_shell(id, status, &fact["exit_code"], false);
        }
        Ok(())
    }

    fn finish_shell(&mut self, id: &str, status: &str, code: &Value, cancelled: bool) {
        let mut patch = json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":status});
        if self.terminal {
            patch["_meta"] = json!({"terminal_exit":{"terminal_id":id,"exit_code":code}});
        }
        if cancelled {
            patch["title"] = json!("Shell (Turn interrupted)");
        }
        self.update(patch);
        self.shells.get_mut(id).expect("known shell").closed = true;
    }

    async fn cut(&mut self, args: &Args, turn: &str, event: &Value) -> Result<()> {
        let cut = args
            .cli(
                &[
                    "history",
                    "window",
                    "--thread",
                    &self.thread,
                    "--before",
                    "63",
                    "--after",
                    "0",
                ],
                None,
            )
            .await?;
        let mut executions = self
            .shells
            .iter()
            .filter(|(_, state)| !state.closed)
            .map(|(id, _)| id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        for output in event["output"].as_array().into_iter().flatten() {
            if output["thread_id"] == self.thread {
                executions.insert(string(output, "execution_id")?.into());
            }
        }
        for row in cut["items"].as_array().ok_or("Missing History rows")? {
            if row["provenance"]["turn_id"] != turn {
                continue;
            }
            for tool in row["executions"].as_array().into_iter().flatten() {
                if let Some(id) = tool["execution_id"].as_str() {
                    executions.insert(id.into());
                }
            }
            if row["kind"] == "assistant_response" {
                self.saved(args, row).await?;
            }
        }
        for id in executions {
            self.shell(args, turn, &id).await?;
        }
        Ok(())
    }
}

async fn events(args: &Args, thread: &str, cursor: Option<&str>) -> Result<Value> {
    let mut query = vec![
        "events",
        "wait",
        "--thread",
        thread,
        "--text",
        "--output",
        "--timeout-ms",
        "30000",
    ];
    if let Some(cursor) = cursor {
        query.extend(["--change-cursor", cursor]);
    }
    args.cli(&query, None).await
}

fn update_frame(thread: &str, update: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,"update":update}})
}

fn cancelled() -> Value {
    json!({"stopReason":"cancelled"})
}

fn live(state: &Value) -> bool {
    matches!(
        state["state"].as_str(),
        Some("preparing" | "running" | "waiting")
    )
}

async fn turn_state(args: &Args, thread: &str, turn: &str) -> Result<Value> {
    let state = args.cli(&["turn", "get", "--turn", turn], None).await?;
    if state["turn_id"] != turn || state["thread_id"] != thread {
        return Err("Turn ownership changed".into());
    }
    Ok(state)
}

pub struct Actor {
    args: Args,
    out: Output,
    thread: String,
    terminal: bool,
    can_form: bool,
    forms: questions::Responses,
    prompt_id: u64,
    cancel: oneshot::Receiver<()>,
}

#[derive(PartialEq)]
enum Phase {
    Baseline,
    Sending,
    Queued(String),
    Withdrawing(String),
    Following(String),
    Done,
}

enum Input {
    Start,
    Cancel,
    Detached,
    Form(Option<Value>),
    Effect(Fact),
    OutputReady,
}

enum Call {
    Watch(Option<String>),
    Send,
    Resolve(String),
    Withdraw(String),
    Interrupt(String),
    Reconcile(String, Option<(String, String)>),
    Display(Box<Display>, String, Value, Value),
    DisplayPage(Box<Display>, String, Value),
    Discover(questions::Discovery, String),
    Validate(String, String, String),
    Reply(String, String, String, String),
}

enum Fact {
    Watch(Value),
    Sent(Value),
    Resolved(String, Value),
    Withdrawn(String, Value),
    Interrupted,
    Reconciled(Value, Option<(String, bool)>),
    Display(Box<Display>),
    Discovered(questions::Discovery, Option<(String, String)>),
    Validated(String, Result<Option<String>>),
    Replied(String, Result<Value>),
}

struct Frame(Value, Option<Weak<questions::Publication>>);

enum Cmd {
    Core(Call),
    Register { id: String, text: String },
    Retire,
    Output(Frame),
    Done(Result<Value>),
}

enum Answer {
    Validating {
        id: String,
        ask: String,
        text: String,
    },
    Dispatched {
        id: String,
        ask: String,
    },
}

struct Offer {
    id: String,
    ask: String,
}

struct State {
    phase: Phase,
    cancel: bool,
    interrupted: bool,
    interrupting: bool,
    withdrew: bool,
    resolving: bool,
    watch: bool,
    cursor: Option<String>,
    event: Option<Value>,
    dirty: bool,
    reconciling: bool,
    saved_turn: Option<Value>,
    display: Option<Box<Display>>,
    discovery: Option<questions::Discovery>,
    discovery_dirty: bool,
    offer: Option<Offer>,
    next_offer: u64,
    answer: Option<Answer>,
    dismissal: Option<Frame>,
    opening: Option<Frame>,
    notice: Option<Frame>,
    completion: Option<Result<Value>>,
}

impl State {
    fn new(thread: String, terminal: bool) -> Self {
        Self {
            phase: Phase::Baseline,
            cancel: false,
            interrupted: false,
            interrupting: false,
            withdrew: false,
            resolving: false,
            watch: false,
            cursor: None,
            event: None,
            dirty: false,
            reconciling: false,
            saved_turn: None,
            display: Some(Box::new(Display {
                frames: VecDeque::new(),
                more: VecDeque::new(),
                thread,
                terminal,
                previews: BTreeMap::new(),
                retired: HashSet::new(),
                shells: BTreeMap::new(),
                seen: HashSet::new(),
            })),
            discovery: Some(questions::Discovery::default()),
            discovery_dirty: false,
            offer: None,
            next_offer: 0,
            answer: None,
            dismissal: None,
            opening: None,
            notice: None,
            completion: None,
        }
    }

    fn retire(&mut self, cmds: &mut Vec<Cmd>) {
        self.opening = None;
        if self.offer.take().is_some() {
            cmds.push(Cmd::Retire);
        }
        if matches!(self.answer, Some(Answer::Validating { .. })) {
            self.answer = None;
        }
    }

    fn accepting(&self) -> bool {
        !self.cancel
            && matches!(self.phase, Phase::Following(_))
            && self.saved_turn.as_ref().is_some_and(live)
    }

    fn output_ready(&self) -> bool {
        self.dismissal.is_some()
            || self.opening.is_some()
            || self.notice.is_some()
            || self
                .display
                .as_ref()
                .is_some_and(|display| !display.frames.is_empty())
    }

    fn notice(&mut self, thread: &str, ask: &str, text: &str) {
        self.notice = Some(Frame(
            update_frame(
                thread,
                json!({"sessionUpdate":"agent_message_chunk",
            "messageId":ask,"content":{"type":"text","text":text}}),
            ),
            None,
        ));
    }

    fn transition(
        &mut self,
        input: Input,
        thread: &str,
        prompt: u64,
        can_form: bool,
    ) -> Result<Vec<Cmd>> {
        let mut cmds = Vec::new();
        match input {
            Input::Start => (),
            Input::Detached | Input::Cancel if self.phase == Phase::Done => (),
            Input::Detached => return Err("ACP session closed".into()),
            Input::Cancel if self.phase == Phase::Baseline => {
                self.phase = Phase::Done;
                self.completion = Some(Ok(cancelled()));
            }
            Input::Cancel => {
                self.cancel = true;
                self.retire(&mut cmds);
            }
            Input::OutputReady => {
                let frame = self
                    .dismissal
                    .take()
                    .or_else(|| self.opening.take())
                    .or_else(|| self.notice.take())
                    .or_else(|| {
                        self.display
                            .as_mut()?
                            .frames
                            .pop_front()
                            .map(|msg| Frame(msg, None))
                    });
                if let Some(frame) = frame {
                    cmds.push(Cmd::Output(frame));
                }
            }
            Input::Form(response) => {
                let Some(offer) = self.offer.take() else {
                    return Ok(cmds);
                };
                self.opening = None;
                cmds.push(Cmd::Retire);
                if self.accepting()
                    && let Phase::Following(turn) = &self.phase
                    && let Some(text) = response.and_then(|v| questions::accepted(&v))
                {
                    cmds.push(Cmd::Core(Call::Validate(
                        offer.id.clone(),
                        turn.clone(),
                        offer.ask.clone(),
                    )));
                    self.answer = Some(Answer::Validating {
                        id: offer.id,
                        ask: offer.ask,
                        text,
                    });
                }
            }
            Input::Effect(fact) => match fact {
                Fact::Watch(event) => {
                    self.watch = false;
                    self.cursor = Some(string(&event, "change_cursor")?.into());
                    if self.phase == Phase::Baseline {
                        self.phase = Phase::Sending;
                        cmds.push(Cmd::Core(Call::Send));
                    } else if self.phase != Phase::Done {
                        self.event = Some(event);
                        self.dirty = true;
                        self.discovery_dirty = true;
                    }
                }
                Fact::Sent(receipt) => {
                    if receipt["thread_id"] != thread {
                        return Err("Shellboy did not confirm the requested Thread".into());
                    }
                    self.phase = match receipt["turn_id"].as_str() {
                        Some(turn) => Phase::Following(turn.into()),
                        None => Phase::Queued(string(&receipt, "message_id")?.into()),
                    };
                    self.event.get_or_insert(Value::Null);
                    self.dirty = true;
                    self.discovery_dirty = true;
                }
                Fact::Resolved(message, exact) => {
                    self.resolving = false;
                    if self.phase == Phase::Queued(message.clone()) {
                        if exact["message_id"] != message || exact["thread_id"] != thread {
                            return Err("Queued message ownership changed".into());
                        }
                        if let Some(turn) = exact["turn_id"].as_str() {
                            self.phase = Phase::Following(turn.into());
                            self.event.get_or_insert(Value::Null);
                            self.dirty = true;
                            self.discovery_dirty = true;
                        }
                    }
                }
                Fact::Withdrawn(message, receipt) => {
                    match receipt["items"][0]["outcome"].as_str() {
                        Some("cancelled") => {
                            self.phase = Phase::Done;
                            self.completion = Some(Ok(cancelled()));
                        }
                        Some("already_admitted") => {
                            self.phase = Phase::Queued(message);
                            self.withdrew = true;
                            self.dirty = true;
                        }
                        _ => {
                            return Err(
                                "Shellboy did not confirm withdrawal of the queued prompt".into()
                            );
                        }
                    }
                }
                Fact::Interrupted => self.interrupting = false,
                Fact::Reconciled(state, eligible) => {
                    self.reconciling = false;
                    if !live(&state)
                        || eligible.is_some_and(|(id, eligible)| {
                            !eligible && self.offer.as_ref().is_some_and(|offer| offer.id == id)
                        })
                    {
                        self.retire(&mut cmds);
                    }
                    self.saved_turn = Some(state);
                }
                Fact::Display(display) => self.display = Some(display),
                Fact::Discovered(discovery, candidate) => {
                    self.discovery = Some(discovery);
                    if self.accepting()
                        && let Some((ask, text)) = candidate
                    {
                        if can_form {
                            self.next_offer += 1;
                            let id = format!("shellboy-form-{prompt}-{}", self.next_offer);
                            self.offer = Some(Offer {
                                id: id.clone(),
                                ask: ask.clone(),
                            });
                            cmds.push(Cmd::Register { id, text });
                        } else {
                            self.notice(thread, &ask, &format!("Question for you: {text}\n\nReply to this question in Shellboy."));
                        }
                    }
                }
                Fact::Validated(id, result) => {
                    if self.accepting()
                        && matches!(&self.answer, Some(Answer::Validating { id: current, .. }) if *current == id)
                        && let Some(Answer::Validating { ask, text, .. }) = self.answer.take()
                    {
                        match result {
                            Ok(Some(operation)) => {
                                cmds.push(Cmd::Core(Call::Reply(
                                    id.clone(),
                                    ask.clone(),
                                    operation,
                                    text,
                                )));
                                self.answer = Some(Answer::Dispatched { id, ask });
                            }
                            Ok(None) => (),
                            Err(_) => self.notice(
                                thread,
                                &ask,
                                "No reply was sent. Check the question in Shellboy.",
                            ),
                        }
                    }
                }
                Fact::Replied(id, outcome) => {
                    if matches!(&self.answer, Some(Answer::Dispatched { id: current, .. }) if *current == id)
                        && let Some(Answer::Dispatched { ask, .. }) = self.answer.take()
                    {
                        self.notice(thread, &ask, reply_notice(outcome));
                    }
                }
            },
        }

        if let Some(saved) = &self.saved_turn
            && self
                .display
                .as_ref()
                .is_some_and(|d| d.frames.is_empty() && !d.more.is_empty())
        {
            cmds.push(Cmd::Core(Call::DisplayPage(
                self.display.take().unwrap(),
                string(saved, "turn_id")?.into(),
                saved.clone(),
            )));
        }
        match &self.phase {
            Phase::Baseline => {
                if !self.watch {
                    self.watch = true;
                    cmds.push(Cmd::Core(Call::Watch(None)));
                }
            }
            Phase::Queued(message) if self.cancel && !self.withdrew => {
                let message = message.clone();
                self.phase = Phase::Withdrawing(message.clone());
                cmds.push(Cmd::Core(Call::Withdraw(message)));
            }
            Phase::Queued(message) if self.dirty && !self.resolving => {
                self.resolving = true;
                self.dirty = false;
                self.event = None;
                cmds.push(Cmd::Core(Call::Resolve(message.clone())));
            }
            Phase::Following(turn) => {
                let turn = turn.clone();
                if self.cancel && !self.interrupted && self.saved_turn.as_ref().is_none_or(live) {
                    self.interrupted = true;
                    self.interrupting = true;
                    cmds.push(Cmd::Core(Call::Interrupt(turn.clone())));
                }
                if self.dirty && !self.reconciling && self.saved_turn.as_ref().is_none_or(live) {
                    self.dirty = false;
                    self.reconciling = true;
                    let offer = self.offer.as_ref().map(|o| (o.id.clone(), o.ask.clone()));
                    cmds.push(Cmd::Core(Call::Reconcile(turn.clone(), offer)));
                }
                if !self.reconciling
                    && let Some(saved) = &self.saved_turn
                {
                    let terminal = !live(saved);
                    if self
                        .display
                        .as_ref()
                        .is_some_and(|display| display.frames.is_empty())
                        && (self.event.is_some() || terminal)
                    {
                        cmds.push(Cmd::Core(Call::Display(
                            self.display.take().unwrap(),
                            turn.clone(),
                            self.event.take().unwrap_or(Value::Null),
                            saved.clone(),
                        )));
                        if terminal {
                            self.phase = Phase::Done;
                            self.completion = Some(terminal_response(saved));
                        }
                    }
                }
                if self.accepting()
                    && !self.reconciling
                    && self.answer.is_none()
                    && self.offer.is_none()
                    && self.dismissal.is_none()
                    && self.notice.is_none()
                    && let Some(discovery) = &mut self.discovery
                {
                    if std::mem::take(&mut self.discovery_dirty) {
                        discovery.mark_dirty();
                    }
                    if discovery.ready() {
                        cmds.push(Cmd::Core(Call::Discover(
                            self.discovery.take().unwrap(),
                            turn,
                        )));
                    }
                }
            }
            _ => (),
        }
        if !self.watch
            && self.event.is_none()
            && !self.reconciling
            && (matches!(self.phase, Phase::Following(_))
                || matches!(self.phase, Phase::Queued(_)) && !self.resolving && !self.dirty)
        {
            self.watch = true;
            cmds.push(Cmd::Core(Call::Watch(self.cursor.clone())));
        }
        if !self.output_ready()
            && self.display.is_some()
            && !self.interrupting
            && let Some(done) = self.completion.take()
        {
            cmds.push(Cmd::Done(done));
        }
        Ok(cmds)
    }
}

fn terminal_response(state: &Value) -> Result<Value> {
    match state["state"].as_str() {
        Some("completed") => Ok(json!({"stopReason":"end_turn"})),
        Some("stopped") => Ok(cancelled()),
        Some("failed") => Err("Shellboy Turn failed; see the saved Turn in Shellboy".into()),
        Some("recovery_wait") => {
            Err("Shellboy Turn needs an explicit recovery decision; inspect it in Shellboy".into())
        }
        _ => Err("Unknown Shellboy Turn state".into()),
    }
}

fn reply_notice(outcome: Result<Value>) -> &'static str {
    match outcome {
        Ok(value) if value["ok"] == true => "Your reply was saved.",
        Ok(value)
            if value["error"]["code"] == "invalid_state"
                && matches!(
                    value["error"]["details"]["reply_state"].as_str(),
                    Some("replied" | "ignored" | "cancelled" | "recipient_deleted")
                ) =>
        {
            "The question was already settled in Shellboy."
        }
        Ok(value) if value["error"]["code"].is_string() => {
            "Shellboy refused or could not confirm the reply. Check the question in Shellboy before trying again."
        }
        _ => "No reply receipt was confirmed. Check the question in Shellboy before trying again.",
    }
}

async fn validate(args: &Args, thread: &str, turn: &str, ask: &str) -> Result<Option<String>> {
    let status = Args::receipt(args.dispatch(&["status", "--limit", "1"])?, None).await?;
    if status["ok"] != true {
        return Err("Shellboy could not confirm the owner for this answer".into());
    }
    let epoch = string(&status["result"], "operation_epoch")?;
    let (_, nonce) = string(&status, "operation_id")?
        .split_once(':')
        .ok_or("Missing operation nonce")?;
    if live(&turn_state(args, thread, turn).await?)
        && questions::eligible(args, thread, turn, ask).await?
    {
        Ok(Some(format!("{epoch}:acp-reply-{nonce}")))
    } else {
        Ok(None)
    }
}

impl Actor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        args: Args,
        out: Output,
        thread: String,
        terminal: bool,
        can_form: bool,
        forms: questions::Responses,
        prompt_id: u64,
        cancel: oneshot::Receiver<()>,
    ) -> Self {
        Self {
            args,
            out,
            thread,
            terminal,
            can_form,
            forms,
            prompt_id,
            cancel,
        }
    }

    fn dispatch(
        &self,
        effects: &mut JoinSet<Result<Fact>>,
        call: Call,
        label: &str,
        text: &str,
    ) -> Result<()> {
        // Hand off mutations here, in the same mailbox turn that admitted them.
        // Reads can be started by their effect; they cannot mutate Core.
        let args = self.args.clone();
        let thread = self.thread.clone();
        match call {
            Call::Send => {
                let child = args.dispatch(&[
                    "message",
                    "send",
                    "--thread",
                    &thread,
                    "--sender-label",
                    label,
                    "--text-stdin",
                ])?;
                let text = text.to_owned();
                effects.spawn(async move {
                    let value = Args::receipt(child, Some(&text)).await?;
                    if value["ok"] != true {
                        return Err("Shellboy refused the prompt".into());
                    }
                    Ok(Fact::Sent(value["result"].clone()))
                });
            }
            Call::Withdraw(message) => {
                let child = args.dispatch(&["message", "cancel", "--message", &message])?;
                effects.spawn(async move {
                    let receipt = Args::receipt(child, None).await?;
                    Ok(Fact::Withdrawn(message, receipt["result"].clone()))
                });
            }
            Call::Interrupt(turn) => {
                let child = args.dispatch(&["turn", "interrupt", "--turn", &turn])?;
                effects.spawn(async move {
                    let receipt = Args::receipt(child, None).await?;
                    if receipt["ok"] == true || receipt["error"]["code"] == "invalid_state" {
                        Ok(Fact::Interrupted)
                    } else {
                        Err("Shellboy did not confirm the Turn interrupt".into())
                    }
                });
            }
            Call::Reply(id, ask, op, text) => {
                let child = args.dispatch(&[
                    "--operation-id",
                    &op,
                    "message",
                    "reply",
                    "--message",
                    &ask,
                    "--text-stdin",
                ])?;
                // A dispatched write belongs to Core even if the prompt ends before its receipt.
                let receipt = tokio::spawn(async move { Args::receipt(child, Some(&text)).await });
                effects.spawn(async move {
                    let outcome = receipt
                        .await
                        .unwrap_or_else(|_| Err("Reply effect failed".into()));
                    Ok(Fact::Replied(id, outcome))
                });
            }
            read => {
                effects.spawn(read.run(args, thread));
            }
        }
        Ok(())
    }

    pub async fn run(mut self, label: &str, text: &str) -> Result<Value> {
        let mut state = State::new(self.thread.clone(), self.terminal);
        let mut effects = JoinSet::new();
        let mut form: Option<questions::Form> = None;
        let mut cancel_open = true;
        let mut input = Input::Start;
        let tx = self.out.tx.clone();
        let mut permit: Option<tokio::sync::mpsc::Permit<Outbound>> = None;
        loop {
            let commands = state.transition(input, &self.thread, self.prompt_id, self.can_form)?;
            for cmd in commands {
                match cmd {
                    Cmd::Core(call) => self.dispatch(&mut effects, call, label, text)?,
                    Cmd::Register { id, text } => {
                        let registered = questions::Form::open(&self.forms, id);
                        let (frame, token) = registered.presentation(&self.thread, text);
                        form = Some(registered);
                        state.opening = Some(Frame(frame, Some(token)));
                    }
                    Cmd::Retire => {
                        if let Some(frame) = form.take().and_then(questions::Form::retire) {
                            state.dismissal = Some(Frame(frame, None));
                        }
                    }
                    Cmd::Output(Frame(message, offer)) => {
                        permit
                            .take()
                            .expect("output command has a slot")
                            .send(Outbound {
                                generation: self.out.generation.clone(),
                                offer,
                                message,
                            });
                    }
                    Cmd::Done(value) => return value,
                }
            }
            input = tokio::select! {
                biased;
                cancel = &mut self.cancel, if cancel_open => {
                    cancel_open = false;
                    if cancel.is_ok() { Input::Cancel } else { Input::Detached }
                }
                answer = receive_form(&mut form) => {
                    // The editor consumed its own form; there is nothing to dismiss.
                    form.take();
                    Input::Form(answer)
                }
                Some(fact) = effects.join_next() => Input::Effect(fact.map_err(|_| "ACP prompt effect failed")??),
                // Wait for capacity as another input, never from a transition.
                slot = tx.reserve(), if state.output_ready() => {
                    permit = Some(slot.map_err(|_| "ACP output closed")?);
                    Input::OutputReady
                }
            };
        }
    }
}

async fn receive_form(form: &mut Option<questions::Form>) -> Option<Value> {
    match form {
        Some(form) => (&mut form.answer).await.ok(),
        None => pending().await,
    }
}

impl Call {
    async fn run(self, args: Args, thread: String) -> Result<Fact> {
        Ok(match self {
            Self::Watch(cursor) => Fact::Watch(events(&args, &thread, cursor.as_deref()).await?),
            Self::Resolve(message) => {
                let exact = args
                    .cli(&["message", "get", "--message", &message], None)
                    .await?;
                Fact::Resolved(message, exact)
            }
            Self::Reconcile(turn, offer) => {
                let state = turn_state(&args, &thread, &turn).await?;
                let mut eligible = None;
                if live(&state)
                    && let Some((id, ask)) = offer
                {
                    eligible = Some((id, questions::eligible(&args, &thread, &turn, &ask).await?));
                }
                Fact::Reconciled(state, eligible)
            }
            Self::Display(mut display, turn, event, state) => {
                display.live(&event, &args, &turn).await?;
                display.cut(&args, &turn, &event).await?;
                finish_display(&mut display, &args, &state).await?;
                Fact::Display(display)
            }
            Self::DisplayPage(mut display, turn, state) => {
                let id = display.more.pop_front().expect("pending display page");
                display.shell(&args, &turn, &id).await?;
                finish_display(&mut display, &args, &state).await?;
                Fact::Display(display)
            }
            Self::Discover(mut discovery, turn) => {
                let candidate = discovery.step(&args, &thread, &turn).await?;
                let candidate =
                    if candidate.is_some() && !live(&turn_state(&args, &thread, &turn).await?) {
                        None
                    } else {
                        candidate
                    };
                Fact::Discovered(discovery, candidate)
            }
            Self::Validate(id, turn, ask) => {
                Fact::Validated(id, validate(&args, &thread, &turn, &ask).await)
            }
            _ => unreachable!("mutations are dispatched by the prompt actor"),
        })
    }
}

async fn finish_display(display: &mut Display, args: &Args, state: &Value) -> Result<()> {
    if live(state) || !display.more.is_empty() {
        return Ok(());
    }
    if let Some(node) = state["end_message_node_id"].as_str() {
        display.saved(args, &json!({"node_id":node})).await?;
    }
    if state["state"] == "stopped" {
        let active = display
            .shells
            .iter()
            .filter(|(_, s)| !s.background && !s.closed)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in active {
            display.finish_shell(&id, "failed", &Value::Null, true);
        }
    }
    Ok(())
}
