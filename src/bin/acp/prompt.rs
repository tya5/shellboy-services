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
    work: VecDeque<DisplayRead>,
    reading: bool,
    dirty: bool,
    preview_cursor: Option<String>,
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

    fn start(&mut self, turn: String, saved: &Value) {
        self.dirty = false;
        self.work.push_back(DisplayRead::Preview(
            turn.clone(),
            self.preview_cursor.clone(),
        ));
        self.work.push_back(DisplayRead::Cut(turn, saved.clone()));
    }

    fn preview(&mut self, turn: String, page: &Value) -> Result<()> {
        self.preview_cursor = Some(string(page, "change_cursor")?.into());
        for row in page["live_text"].as_array().into_iter().flatten().rev() {
            if row["thread_id"] == self.thread {
                self.work
                    .push_front(DisplayRead::Usage(row.clone(), turn.clone()));
            }
        }
        // The saved cut already scheduled after this read also handles a lost cursor or text gap.
        self.dirty |= page["more"] == true;
        Ok(())
    }

    fn live(&mut self, row: &Value) -> Result<()> {
        let id = string(row, "attempt_id")?;
        let mut updates = Vec::new();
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
                updates.push(text.to_owned());
            }
        }
        for text in updates {
            self.chunk(id, &text);
        }
        Ok(())
    }

    fn cut(&mut self, cut: &Value, turn: &str, state: Value) -> Result<()> {
        for row in cut["items"].as_array().ok_or("Missing History rows")? {
            if row["provenance"]["turn_id"] != turn {
                continue;
            }
            if row["kind"] == "assistant_response" {
                self.work.push_back(DisplayRead::Saved(row.clone()));
            }
        }
        if !live(&state)
            && let Some(node) = state["end_message_node_id"].as_str()
        {
            self.work
                .push_back(DisplayRead::Saved(json!({"node_id":node})));
        }
        self.work.extend(
            self.previews
                .keys()
                .cloned()
                .map(|id| DisplayRead::Attempt(id, !live(&state))),
        );
        self.work.push_back(DisplayRead::Shells(turn.into(), None));
        if state["state"] == "stopped" {
            self.work.push_back(DisplayRead::Stopped);
        }
        Ok(())
    }

    fn busy(&self) -> bool {
        self.reading || !self.work.is_empty() || !self.frames.is_empty()
    }

    fn next(&mut self) -> Result<Option<DisplayRead>> {
        while !self.reading && self.frames.is_empty() {
            let Some(read) = self.work.pop_front() else {
                break;
            };
            match &read {
                DisplayRead::Usage(row, _) => {
                    let id = string(row, "attempt_id")?;
                    if self.retired.contains(id) {
                        continue;
                    }
                    if self.previews.contains_key(id) {
                        self.live(row)?;
                        continue;
                    }
                }
                DisplayRead::Attempt(id, _) if !self.previews.contains_key(id) => continue,
                DisplayRead::Saved(row) if !self.seen.insert(string(row, "node_id")?.into()) => {
                    continue;
                }
                DisplayRead::Shell(id, _) if self.shells.get(id).is_some_and(|s| s.closed) => {
                    continue;
                }
                DisplayRead::Stopped => {
                    let active = self
                        .shells
                        .iter()
                        .filter(|(_, s)| !s.background && !s.closed)
                        .map(|(id, _)| id.clone())
                        .collect::<Vec<_>>();
                    for id in active {
                        self.finish_shell(&id, "failed", &Value::Null, true);
                    }
                    continue;
                }
                _ => (),
            }
            self.reading = true;
            return Ok(Some(read));
        }
        Ok(None)
    }

    fn complete(&mut self, read: DisplayRead, value: Value) -> Result<()> {
        self.reading = false;
        match read {
            DisplayRead::Usage(row, turn) => {
                if value["turn_id"] == turn && value["thread_id"] == self.thread {
                    self.previews
                        .insert(string(&row, "attempt_id")?.into(), Preview::default());
                    self.live(&row)?;
                }
            }
            DisplayRead::Preview(turn, _) => self.preview(turn, &value)?,
            DisplayRead::Cut(turn, state) => self.cut(&value, &turn, state)?,
            DisplayRead::Attempt(id, terminal) => {
                if (terminal || matches!(value["state"].as_str(), Some("cancelled" | "failed")))
                    && let Some(preview) = self.previews.remove(&id)
                {
                    self.retired.insert(id.clone());
                    if !preview.text.is_empty() {
                        self.chunk(&id, "\n\n[This preview was not saved.]");
                    }
                }
            }
            DisplayRead::Shells(turn, cursor) => {
                let next = value["next_cursor"].as_str().map(str::to_owned);
                if let Some(next) = next {
                    if cursor.as_ref() == Some(&next) {
                        return Err("Shell list cursor did not advance".into());
                    }
                    self.work
                        .push_front(DisplayRead::Shells(turn.clone(), Some(next)));
                }
                for row in value["items"]
                    .as_array()
                    .ok_or("Missing shell list rows")?
                    .iter()
                    .rev()
                {
                    if row["turn_id"] == turn && row["thread_id"] == self.thread {
                        self.work.push_front(DisplayRead::Shell(
                            string(row, "execution_id")?.into(),
                            turn.clone(),
                        ));
                    }
                }
            }
            DisplayRead::Saved(row) => self.saved(&row, &value)?,
            DisplayRead::Shell(id, turn) => self.shell(&turn, &id, value),
            DisplayRead::Output(id, fact, _) => self.shell_page(&id, fact, &value)?,
            DisplayRead::Stopped => unreachable!("pure display continuation"),
        }
        Ok(())
    }

    fn saved(&mut self, row: &Value, body: &Value) -> Result<()> {
        let id = string(row, "node_id")?;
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

    fn shell(&mut self, turn: &str, id: &str, fact: Value) {
        if fact["execution_id"] != id || fact["turn_id"] != turn || fact["thread_id"] != self.thread
        {
            return;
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
            self.queue_shell_page(id, fact);
        } else {
            self.shell_exit(id, &fact);
        }
    }

    fn queue_shell_page(&mut self, id: &str, fact: Value) {
        self.work.push_front(DisplayRead::Output(
            id.into(),
            fact,
            self.shells[id].cursor.clone(),
        ));
    }

    fn shell_page(&mut self, id: &str, fact: Value, page: &Value) -> Result<()> {
        if page["raw_bytes"] != 0 {
            let data = page["text"].as_str().ok_or("Missing shell output text")?;
            let cursor = string(page, "cursor")?;
            if self.shells[id].cursor.as_deref() == Some(cursor) {
                return Err("Shell output cursor did not advance".into());
            }
            self.shells.get_mut(id).expect("known shell").cursor = Some(cursor.into());
            if !data.is_empty() {
                self.update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"_meta":{"terminal_output":{"terminal_id":id,"data":data}}}));
            }
            if fact["output_complete"] == true && page["output_complete"] != true {
                self.queue_shell_page(id, fact);
                return Ok(());
            }
        }
        self.shell_exit(id, &fact);
        Ok(())
    }

    fn shell_exit(&mut self, id: &str, fact: &Value) {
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
}

enum DisplayRead {
    Usage(Value, String),
    Preview(String, Option<String>),
    Cut(String, Value),
    Attempt(String, bool),
    Shells(String, Option<String>),
    Saved(Value),
    Shell(String, String),
    Output(String, Value, Option<String>),
    Stopped,
}

impl DisplayRead {
    async fn read(&self, args: &Args, thread: &str) -> Result<Value> {
        match self {
            Self::Usage(row, _) => {
                args.cli(
                    &["usage", "get", "--attempt", string(row, "attempt_id")?],
                    None,
                )
                .await
            }
            Self::Preview(_, cursor) => events(args, thread, cursor.as_deref(), false).await,
            Self::Attempt(id, _) => args.cli(&["usage", "get", "--attempt", id], None).await,
            Self::Shells(_, cursor) => {
                let mut query = vec!["shell", "list", "--thread", thread];
                if let Some(cursor) = cursor {
                    query.extend(["--cursor", cursor]);
                }
                args.cli(&query, None).await
            }
            Self::Cut(..) => {
                args.cli(
                    &[
                        "history", "window", "--thread", thread, "--before", "63", "--after", "0",
                    ],
                    None,
                )
                .await
            }
            Self::Saved(row) => {
                args.cli(
                    &[
                        "history",
                        "read",
                        "--node",
                        string(row, "node_id")?,
                        "--limit-bytes",
                        "65536",
                    ],
                    None,
                )
                .await
            }
            Self::Shell(id, _) => args.cli(&["shell", "get", "--execution", id], None).await,
            Self::Output(id, _, cursor) => {
                let mut query = vec!["shell", "read", "--execution", id, "--limit-bytes", "16384"];
                if let Some(cursor) = cursor {
                    query.extend(["--cursor", cursor]);
                }
                args.cli(&query, None).await
            }
            Self::Stopped => unreachable!("pure display continuation"),
        }
    }
}

async fn events(args: &Args, thread: &str, cursor: Option<&str>, watch: bool) -> Result<Value> {
    let mut query = vec![
        "events",
        "wait",
        "--thread",
        thread,
        "--text",
        "--timeout-ms",
        if watch { "30000" } else { "0" },
    ];
    if watch {
        query.push("--output");
    }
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
    ObserveTurn(String),
    CheckOffer(String, String, String),
    Display(DisplayRead),
    Discover(u64, questions::Scan),
    Validate(String, String, String, Validation),
    Reply(String, String, String, String),
}

enum Fact {
    Watch(Value),
    Sent(Value),
    Resolved(String, Value),
    Withdrawn(String, Value),
    Interrupted,
    TurnObserved(Value),
    OfferChecked(String, bool),
    Display(DisplayRead, Value),
    Discovered(u64, questions::Scan, Result<Value>),
    Validated(String, Validation, Result<Value>),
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
    admission_dirty: bool,
    turn_dirty: bool,
    turn_reading: bool,
    offer_dirty: bool,
    offer_reading: bool,
    saved_turn: Option<Value>,
    display: Display,
    discovery: questions::Discovery,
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
            admission_dirty: false,
            turn_dirty: false,
            turn_reading: false,
            offer_dirty: false,
            offer_reading: false,
            saved_turn: None,
            display: Display {
                frames: VecDeque::new(),
                work: VecDeque::new(),
                reading: false,
                dirty: false,
                preview_cursor: None,
                thread,
                terminal,
                previews: BTreeMap::new(),
                retired: HashSet::new(),
                shells: BTreeMap::new(),
                seen: HashSet::new(),
            },
            discovery: questions::Discovery::default(),
            offer: None,
            next_offer: 0,
            answer: None,
            dismissal: None,
            opening: None,
            notice: None,
            completion: None,
        }
    }

    fn saved_hint(&mut self) {
        self.admission_dirty = true;
        self.turn_dirty = true;
        self.display.dirty = true;
        self.offer_dirty = true;
        self.discovery.mark_dirty();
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
            || !self.display.frames.is_empty()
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
                    .or_else(|| self.display.frames.pop_front().map(|msg| Frame(msg, None)));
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
                        Validation::Owner,
                    )));
                    self.answer = Some(Answer::Validating {
                        id: offer.id,
                        ask: offer.ask,
                        text,
                    });
                }
            }
            Input::Effect(fact) => {
                match fact {
                    Fact::Watch(event) => {
                        self.watch = false;
                        let cursor = string(&event, "change_cursor")?.to_owned();
                        self.cursor = Some(cursor.clone());
                        if self.phase == Phase::Baseline {
                            self.display.preview_cursor = Some(cursor);
                            self.phase = Phase::Sending;
                            cmds.push(Cmd::Core(Call::Send));
                        } else if matches!(
                            event["status"].as_str(),
                            Some("changed" | "resync_required")
                        ) {
                            self.saved_hint();
                        } else if event["status"] == "text" {
                            self.display.dirty = true;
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
                        self.saved_hint();
                    }
                    Fact::Resolved(message, exact) => {
                        self.resolving = false;
                        if self.phase == Phase::Queued(message.clone()) {
                            if exact["message_id"] != message || exact["thread_id"] != thread {
                                return Err("Queued message ownership changed".into());
                            }
                            if let Some(turn) = exact["turn_id"].as_str() {
                                self.phase = Phase::Following(turn.into());
                                self.saved_hint();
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
                                self.admission_dirty = true;
                            }
                            _ => {
                                return Err(
                                    "Shellboy did not confirm withdrawal of the queued prompt"
                                        .into(),
                                );
                            }
                        }
                    }
                    Fact::Interrupted => self.interrupting = false,
                    Fact::TurnObserved(state) => {
                        self.turn_reading = false;
                        if !live(&state) {
                            self.retire(&mut cmds);
                            self.display.dirty = true;
                        }
                        self.saved_turn = Some(state);
                    }
                    Fact::OfferChecked(id, eligible) => {
                        self.offer_reading = false;
                        if !eligible && self.offer.as_ref().is_some_and(|offer| offer.id == id) {
                            self.retire(&mut cmds);
                        }
                    }
                    Fact::Display(read, value) => self.display.complete(read, value)?,
                    Fact::Discovered(generation, step, value) => {
                        if self.accepting()
                            && let Phase::Following(turn) = &self.phase
                            && let Some((ask, text)) = self
                                .discovery
                                .complete(generation, step, value, thread, turn)?
                        {
                            if can_form {
                                self.next_offer += 1;
                                let id = format!("shellboy-form-{prompt}-{}", self.next_offer);
                                self.offer = Some(Offer {
                                    id: id.clone(),
                                    ask: ask.clone(),
                                });
                                self.offer_dirty = false;
                                cmds.push(Cmd::Register { id, text });
                            } else {
                                self.notice(thread, &ask, &format!("Question for you: {text}\n\nReply to this question in Shellboy."));
                            }
                        }
                    }
                    Fact::Validated(id, stage, result) => {
                        if self.accepting()
                            && let Phase::Following(turn) = &self.phase
                            && let Some(Answer::Validating {
                                id: current,
                                ask,
                                text,
                            }) = &self.answer
                            && *current == id
                        {
                            let next =
                                result.and_then(|value| stage.advance(&value, thread, turn, ask));
                            match next {
                                Ok(ValidationNext::Read(step)) => cmds.push(Cmd::Core(
                                    Call::Validate(id, turn.clone(), ask.clone(), step),
                                )),
                                Ok(ValidationNext::Dispatch(operation)) => {
                                    cmds.push(Cmd::Core(Call::Reply(
                                        id.clone(),
                                        ask.clone(),
                                        operation,
                                        text.clone(),
                                    )));
                                    self.answer = Some(Answer::Dispatched {
                                        id,
                                        ask: ask.clone(),
                                    });
                                }
                                Ok(ValidationNext::Settled) => self.answer = None,
                                Err(_) => {
                                    let ask = ask.clone();
                                    self.answer = None;
                                    self.notice(
                                        thread,
                                        &ask,
                                        "No reply was sent. Check the question in Shellboy.",
                                    );
                                }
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
                }
            }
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
            Phase::Queued(message) if self.admission_dirty && !self.resolving => {
                self.resolving = true;
                self.admission_dirty = false;
                cmds.push(Cmd::Core(Call::Resolve(message.clone())));
            }
            Phase::Following(turn) => {
                let turn = turn.clone();
                if self.cancel && !self.interrupted && self.saved_turn.as_ref().is_none_or(live) {
                    self.interrupted = true;
                    self.interrupting = true;
                    cmds.push(Cmd::Core(Call::Interrupt(turn)));
                    // Deliver the admitted interrupt before planning any fallible observation.
                    return Ok(cmds);
                }
                if self.turn_dirty
                    && !self.turn_reading
                    && self.saved_turn.as_ref().is_none_or(live)
                {
                    self.turn_dirty = false;
                    self.turn_reading = true;
                    cmds.push(Cmd::Core(Call::ObserveTurn(turn.clone())));
                }
                if self.accepting()
                    && self.offer_dirty
                    && !self.offer_reading
                    && let Some(offer) = &self.offer
                {
                    self.offer_dirty = false;
                    self.offer_reading = true;
                    cmds.push(Cmd::Core(Call::CheckOffer(
                        offer.id.clone(),
                        offer.ask.clone(),
                        turn.clone(),
                    )));
                }
                if self.accepting()
                    && self.answer.is_none()
                    && self.offer.is_none()
                    && self.dismissal.is_none()
                    && self.notice.is_none()
                    && let Some((generation, step)) = self.discovery.step()
                {
                    cmds.push(Cmd::Core(Call::Discover(generation, step)));
                }
            }
            _ => (),
        }
        let mut display_read = self.display.next()?;
        if display_read.is_none()
            && self.display.dirty
            && !self.display.busy()
            && let Phase::Following(turn) = &self.phase
            && let Some(saved) = &self.saved_turn
        {
            self.display.start(turn.clone(), saved);
            display_read = self.display.next()?;
            if !live(saved) {
                self.phase = Phase::Done;
                self.completion = Some(terminal_response(saved));
            }
        }
        if let Some(step) = display_read {
            cmds.push(Cmd::Core(Call::Display(step)));
        }
        if !self.watch
            && (matches!(self.phase, Phase::Following(_))
                || matches!(self.phase, Phase::Queued(_))
                    && !self.resolving
                    && !self.admission_dirty)
        {
            self.watch = true;
            cmds.push(Cmd::Core(Call::Watch(self.cursor.clone())));
        }
        if !self.output_ready()
            && !self.display.busy()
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

enum Validation {
    Owner,
    Turn(String),
    Ask(String),
}

enum ValidationNext {
    Read(Validation),
    Dispatch(String),
    Settled,
}

impl Validation {
    async fn read(&self, args: &Args, thread: &str, turn: &str, ask: &str) -> Result<Value> {
        match self {
            Self::Owner => Args::receipt(args.dispatch(&["status", "--limit", "1"])?, None).await,
            Self::Turn(_) => turn_state(args, thread, turn).await,
            Self::Ask(_) => args.cli(&["message", "get", "--message", ask], None).await,
        }
    }

    fn advance(self, value: &Value, thread: &str, turn: &str, ask: &str) -> Result<ValidationNext> {
        Ok(match self {
            Self::Owner => {
                if value["ok"] != true {
                    return Err("Shellboy could not confirm the owner for this answer".into());
                }
                let epoch = string(&value["result"], "operation_epoch")?;
                let (_, nonce) = string(value, "operation_id")?
                    .split_once(':')
                    .ok_or("Missing operation nonce")?;
                ValidationNext::Read(Self::Turn(format!("{epoch}:acp-reply-{nonce}")))
            }
            Self::Turn(op) if live(value) => ValidationNext::Read(Self::Ask(op)),
            Self::Ask(op) if questions::eligible(value, thread, turn, ask) => {
                ValidationNext::Dispatch(op)
            }
            _ => ValidationNext::Settled,
        })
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
        writes: &tokio::sync::mpsc::Sender<Result<Fact>>,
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
            // These two writes survive the observation JoinSet and its actor.
            Call::Interrupt(turn) => {
                let child = args.dispatch(&["turn", "interrupt", "--turn", &turn])?;
                let writes = writes.clone();
                tokio::spawn(async move {
                    let result = Args::receipt(child, None).await.and_then(|receipt| {
                        if receipt["ok"] == true || receipt["error"]["code"] == "invalid_state" {
                            Ok(Fact::Interrupted)
                        } else {
                            Err("Shellboy did not confirm the Turn interrupt".into())
                        }
                    });
                    let _ = writes.send(result).await;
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
                let writes = writes.clone();
                tokio::spawn(async move {
                    let outcome = Args::receipt(child, Some(&text)).await;
                    let _ = writes.send(Ok(Fact::Replied(id, outcome))).await;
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
        let (writes, mut receipts) = tokio::sync::mpsc::channel(2);
        let mut form: Option<questions::Form> = None;
        let mut cancel_open = true;
        let mut input = Input::Start;
        let tx = self.out.tx.clone();
        let mut permit: Option<tokio::sync::mpsc::Permit<Outbound>> = None;
        loop {
            let commands = state.transition(input, &self.thread, self.prompt_id, self.can_form)?;
            for cmd in commands {
                match cmd {
                    Cmd::Core(call) => self.dispatch(&mut effects, &writes, call, label, text)?,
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
                Some(receipt) = receipts.recv() => Input::Effect(receipt?),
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
            Self::Watch(cursor) => {
                Fact::Watch(events(&args, &thread, cursor.as_deref(), true).await?)
            }
            Self::Resolve(message) => {
                let exact = args
                    .cli(&["message", "get", "--message", &message], None)
                    .await?;
                Fact::Resolved(message, exact)
            }
            Self::ObserveTurn(turn) => Fact::TurnObserved(turn_state(&args, &thread, &turn).await?),
            Self::CheckOffer(id, ask, turn) => {
                let item = args
                    .cli(&["message", "get", "--message", &ask], None)
                    .await?;
                Fact::OfferChecked(id, questions::eligible(&item, &thread, &turn, &ask))
            }
            Self::Display(step) => {
                let value = step.read(&args, &thread).await?;
                Fact::Display(step, value)
            }
            Self::Discover(generation, step) => {
                let value = step.read(&args, &thread).await;
                Fact::Discovered(generation, step, value)
            }
            Self::Validate(id, turn, ask, step) => {
                let value = step.read(&args, &thread, &turn, &ask).await;
                Fact::Validated(id, step, value)
            }
            _ => unreachable!("mutations are dispatched by the prompt actor"),
        })
    }
}
