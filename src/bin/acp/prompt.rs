use super::{
    Args, ExchangeError, Outbound, Output, Result, notice_update, questions, read_saved_answer,
    saved_answer_update, send, string, thought_update,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    future::pending,
    sync::Weak,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinSet,
};

struct Prompt {
    full: String,
    references: Option<String>,
    attachments: Vec<Attachment>,
}

#[derive(Serialize)]
struct Attachment {
    name: String,
    media_type: String,
    data: String,
}

impl Attachment {
    fn from_block(
        name: String,
        block: &Value,
        key: &str,
        default_type: Option<&str>,
    ) -> Result<Self> {
        let media_type = match block.get("mimeType") {
            Some(_) => string(block, "mimeType")?,
            None => default_type.ok_or("Missing image MIME type")?,
        };
        Ok(Self {
            name,
            media_type: media_type.into(),
            data: string(block, key)?.into(),
        })
    }
}

fn resource_name(uri: &str) -> String {
    url::Url::parse(uri)
        .ok()
        .and_then(|url| url.path_segments()?.next_back().map(str::to_owned))
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 200
                && !name.ends_with(['.', ' '])
                && !name
                    .chars()
                    .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
        })
        .unwrap_or_else(|| "resource.bin".into())
}

pub(super) enum Failure {
    Bridge(String),
    Attachment(Value),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Bridge(error)
    }
}

impl From<&str> for Failure {
    fn from(error: &str) -> Self {
        Self::Bridge(error.into())
    }
}

pub(super) type Outcome<T> = std::result::Result<T, Failure>;

fn reference_path(uri: &str) -> String {
    let path = url::Url::parse(uri).ok().and_then(|url| {
        let mut path = url.to_file_path().ok()?.to_str()?.to_owned();
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        if let Some(fragment) = url.fragment() {
            path.push('#');
            path.push_str(fragment);
        }
        Some(path)
    });
    path.as_deref()
        .unwrap_or(uri)
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

fn compose(blocks: &Value) -> Result<Prompt> {
    use std::fmt::Write as _;
    let mut full = String::new();
    let mut references = String::new();
    let mut embedded = false;
    let mut attachments = Vec::new();
    for item in blocks.as_array().ok_or("Expected prompt blocks")? {
        match item["type"].as_str() {
            Some("image") => {
                attachments.push(Attachment::from_block("image".into(), item, "data", None)?)
            }
            Some("text") => {
                let text = item["text"].as_str().ok_or("Invalid text block")?;
                full.push_str(text);
                references.push_str(text);
            }
            Some("resource_link") => {
                let path = reference_path(string(item, "uri")?);
                let line = format!("\n\nReferenced: {path}\n\n");
                full.push_str(&line);
                references.push_str(&line);
            }
            Some("resource") => {
                let resource = &item["resource"];
                let uri = string(resource, "uri")?;
                if resource.get("blob").is_some() {
                    if resource.get("text").is_some() {
                        return Err("Embedded resource must contain either text or a blob".into());
                    }
                    attachments.push(Attachment::from_block(
                        resource_name(uri),
                        resource,
                        "blob",
                        Some("application/octet-stream"),
                    )?);
                    continue;
                }
                let path = reference_path(uri);
                let text = string(resource, "text")?;
                // A selection can itself contain Markdown fences.
                let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat(3.max(longest + 1));
                let newline = if text.ends_with('\n') { "" } else { "\n" };
                write!(full, "\n\n{path}\n{fence}\n{text}{newline}{fence}\n\n")
                    .expect("write to String");
                write!(references, "\n\nReferenced: {path}\n\n").expect("write to String");
                embedded = true;
            }
            _ => return Err("Unsupported ACP prompt block".into()),
        }
    }
    if full.trim().is_empty() {
        if attachments.is_empty() {
            return Err("Prompt is empty".into());
        }
        full = "See attached files.".into();
    }
    Ok(Prompt {
        full,
        references: embedded.then_some(references),
        attachments,
    })
}

impl Prompt {
    async fn for_owner(self, args: &Args) -> Outcome<PreparedPrompt> {
        let text = Self::text_for_owner(args, self.full, self.references).await?;
        Ok(PreparedPrompt {
            text,
            attachments: self.attachments,
        })
    }

    async fn text_for_owner(
        args: &Args,
        full: String,
        references: Option<String>,
    ) -> Result<String> {
        let Some(mut references) = references else {
            return Ok(full);
        };
        let config = args.cli(&["config", "get"], None).await?;
        let limit = config["loaded"]["values"]["limits"]["draft_bytes"]
            .as_u64()
            .ok_or("Missing Shellboy message byte limit")?;
        if full.len() as u64 <= limit {
            return Ok(full);
        }
        references.push_str("\n\nEmbedded context was replaced with references because it exceeded Shellboy's message limit.");
        if references.len() as u64 > limit {
            return Err("Prompt exceeds Shellboy's message limit even with references only".into());
        }
        Ok(references)
    }
}

#[derive(Default, Serialize)]
struct PreparedPrompt {
    text: String,
    attachments: Vec<Attachment>,
}

struct Display<'a> {
    out: &'a Output,
    thread: &'a str,
    terminal: bool,
    notices: bool,
    #[cfg(any(unix, windows))]
    cards: super::editor_terminal::Cards,
    previews: BTreeMap<String, Preview>,
    retired: HashSet<String>,
    shells: BTreeMap<String, Shell>,
    seen: HashSet<String>,
}

#[derive(Default)]
struct Preview {
    gap: bool,
}

struct Shell {
    cursor: Option<String>,
    background: bool,
    closed: bool,
}

impl Display<'_> {
    async fn update(&self, update: Value) -> Result<()> {
        send(self.out, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":self.thread,"update":update}})).await
    }

    async fn chunk(&self, id: &str, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.update(saved_answer_update(id, text)).await
    }

    async fn live(&mut self, event: &Value, args: &Args, turn: &str) -> Result<()> {
        let mut thoughts = Vec::new();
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
                // Core's change cursor orders pages; offsets include omitted reasoning.
                let text = delta["text"].as_str().ok_or("Missing live text")?;
                if delta["reasoning"] != true && !text.is_empty() {
                    thoughts.push(text);
                }
            }
        }
        for text in thoughts {
            self.update(thought_update(text)).await?;
        }
        for end in event["attempt_ends"].as_array().into_iter().flatten() {
            if end["outcome"] == "not_adopted" {
                let id = string(end, "attempt_id")?;
                if self.previews.remove(id).is_some() {
                    self.retired.insert(id.into());
                }
            }
        }
        Ok(())
    }

    async fn saved(&mut self, args: &Args, row: &Value) -> Result<()> {
        let id = string(row, "node_id")?;
        if !self.seen.insert(id.into()) {
            return Ok(());
        }
        let body = read_saved_answer(args, id, "65536").await?;
        let text = body["text"].as_str().ok_or("Missing saved answer text")?;
        let attempt = row["provenance"]["attempt_id"]
            .as_str()
            .or(body["provenance"]["attempt_id"].as_str());
        if let Some(attempt) = attempt {
            self.retired.insert(attempt.into());
            self.previews.remove(attempt);
        }
        self.chunk(id, text).await?;
        if !body["next_cursor"].is_null() {
            self.update(notice_update(
                self.notices,
                "info",
                "Read the remaining saved answer in Shellboy History",
            ))
            .await?;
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
            self.update(card).await?;
            #[cfg(any(unix, windows))]
            self.cards.published(id);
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
            loop {
                let mut query = vec!["shell", "read", "--execution", id, "--limit-bytes", "16384"];
                if let Some(cursor) = self.shells[id].cursor.as_deref() {
                    query.extend(["--cursor", cursor]);
                }
                let page = args.cli(&query, None).await?;
                let data = page["text"].as_str().ok_or("Missing shell output text")?;
                if page["raw_bytes"] == 0 {
                    break;
                }
                let cursor = string(&page, "cursor")?;
                if self.shells[id].cursor.as_deref() == Some(cursor) {
                    return Err("Shell output cursor did not advance".into());
                }
                self.shells.get_mut(id).expect("known shell").cursor = Some(cursor.into());
                if !data.is_empty() {
                    self.update(json!({"sessionUpdate":"tool_call_update","toolCallId":id,"_meta":{"terminal_output":{"terminal_id":id,"data":data}}})).await?;
                }
                if fact["output_complete"] != true || page["output_complete"] == true {
                    break;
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
            self.finish_shell(id, status, &fact["exit_code"], false)
                .await?;
        }
        Ok(())
    }

    async fn finish_shell(
        &mut self,
        id: &str,
        status: &str,
        code: &Value,
        cancelled: bool,
    ) -> Result<()> {
        #[cfg(any(unix, windows))]
        self.cards.finished(id);
        let mut patch = json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":status});
        if self.terminal {
            patch["_meta"] = json!({"terminal_exit":{"terminal_id":id,"exit_code":code}});
        }
        if cancelled {
            patch["title"] = json!("Shell (Turn interrupted)");
        }
        self.update(patch).await?;
        self.shells.get_mut(id).expect("known shell").closed = true;
        Ok(())
    }

    async fn cut(&mut self, args: &Args, turn: &str, event: &Value) -> Result<()> {
        let cut = args
            .cli(
                &[
                    "history",
                    "window",
                    "--thread",
                    self.thread,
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

struct Admission {
    turn: String,
    cursor: String,
    event: Value,
}

#[allow(clippy::too_many_arguments)]
async fn observe(
    args: &Args,
    out: &Output,
    thread: &str,
    terminal: bool,
    notices: bool,
    admission: Admission,
    progress: watch::Sender<u64>,
    snapshot: Option<super::diffs::Snapshot>,
    #[cfg(any(unix, windows))] cards: super::editor_terminal::Cards,
) -> Result<Value> {
    let Admission {
        turn,
        mut cursor,
        mut event,
    } = admission;
    let turn = &turn;
    #[cfg(any(unix, windows))]
    let _active_cards = cards.begin(turn);
    let mut display = Display {
        out,
        thread,
        terminal,
        notices,
        #[cfg(any(unix, windows))]
        cards,
        previews: BTreeMap::new(),
        retired: HashSet::new(),
        shells: BTreeMap::new(),
        seen: HashSet::new(),
    };
    loop {
        let state = args.cli(&["turn", "get", "--turn", turn], None).await?;
        if state["turn_id"] != *turn || state["thread_id"] != thread {
            return Err("Turn ownership changed".into());
        }
        let state_name = state["state"].as_str();
        let finished = matches!(state_name, Some("completed" | "stopped"));
        let settled = finished || state_name == Some("failed");
        let cancelled = state_name == Some("stopped");
        let present = async {
            display.live(&event, args, turn).await?;
            display.cut(args, turn, &event).await?;
            if finished && let Some(node) = state["end_message_node_id"].as_str() {
                display.saved(args, &json!({"node_id":node})).await?;
            }
            if cancelled {
                let active = display
                    .shells
                    .iter()
                    .filter(|(_, s)| !s.background && !s.closed)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                for id in active {
                    display
                        .finish_shell(&id, "failed", &Value::Null, true)
                        .await?;
                }
            }
            Ok::<_, String>(())
        };
        let report = if settled && let Some(snapshot) = &snapshot {
            // Start observing at settlement, but don't gate existing updates on Git.
            // Both effects belong to this prompt and are dropped on session Close.
            let (report, ()) = tokio::try_join!(biased;
                async { Ok(snapshot.report(thread, turn).await) },
                present,
            )?;
            report
        } else {
            present.await?;
            None
        };
        match state_name {
            Some("completed" | "stopped" | "failed") => {
                if let Some(report) = report {
                    send(out, report).await?;
                }
                if state["state"] == "failed" {
                    return Err("Shellboy Turn failed; see the saved Turn in Shellboy".into());
                }
                return Ok(json!({"stopReason":if cancelled { "cancelled" } else { "end_turn" }}));
            }
            Some("recovery_wait") => {
                return Err(
                    "Shellboy Turn needs an explicit recovery decision; inspect it in Shellboy"
                        .into(),
                );
            }
            Some("preparing" | "running" | "waiting") => (),
            _ => return Err("Unknown Shellboy Turn state".into()),
        }
        event = events(args, thread, Some(&cursor)).await?;
        if matches!(
            event["status"].as_str(),
            Some("changed" | "text" | "resync_required")
        ) {
            progress.send_modify(|seq| *seq += 1);
        }
        cursor = string(&event, "change_cursor")?.into();
    }
}

async fn question_hints(args: &Args, thread: &str, cursor: &str) -> Result<Value> {
    args.cli(
        &[
            "events",
            "wait",
            "--thread",
            thread,
            "--change-cursor",
            cursor,
            "--timeout-ms",
            "30000",
        ],
        None,
    )
    .await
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
    notices: bool,
    can_form: bool,
    forms: questions::Responses,
    prompt_id: u64,
    cancel: oneshot::Receiver<()>,
    #[cfg(any(unix, windows))]
    cards: super::editor_terminal::Cards,
}

enum Phase {
    Preparing,
    Baseline(PreparedPrompt),
    Sending,
    Queued(String),
    Withdrawing,
    Following(String),
    Done,
}

enum Input {
    Start(Value),
    Cancel,
    Detached,
    Form(Option<Value>),
    Effect(Fact),
    OutputReady,
    Retired(Option<Frame>),
    ObserverEvent(u64),
}

enum Call {
    Prepare(Value),
    AdmissionWatch(Option<String>),
    QuestionWatch(String),
    Send(PreparedPrompt),
    Resolve(String),
    Withdraw(String),
    Interrupt(String),
    ObserveTurn(String),
    CheckOffer(String, String, String),
    Discover(u64, questions::Scan),
    Validate(String, String, String, Validation),
    Reply(String, String, String, String),
}

enum Fact {
    Prepared(Outcome<PreparedPrompt>),
    Watch(Value),
    QuestionHint(Result<Value>, u64),
    Sent(Outcome<Value>),
    Resolved(String, Value),
    Withdrawn(String, Value),
    Interrupted,
    TurnObserved(Result<Value>),
    OfferChecked(String, Result<bool>),
    DisplayDone(Result<Value>),
    Discovered(u64, questions::Scan, Result<Value>),
    Validated(String, Validation, Result<Value>),
    ReplyStarted(String, bool),
    Replied(String, std::result::Result<Value, ExchangeError>),
}

struct Frame(Value, Option<Weak<questions::Publication>>);

enum Cmd {
    Core(Call),
    Observe(Admission),
    Register { id: String, text: String },
    Retire,
    Output { frame: Frame, dismissal: bool },
    Done(Result<Value>),
}

enum Answer {
    Validating {
        id: String,
        ask: String,
        text: String,
    },
    Dispatching {
        id: String,
        ask: String,
    },
    Dispatched {
        id: String,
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
    questions_active: bool,
    question_watch_paused_at: Option<u64>,
    observer_event: u64,
    retiring: bool,
    turn_dirty: bool,
    turn_reading: bool,
    offer_dirty: bool,
    offer_reading: bool,
    saved_turn: Option<Value>,
    admission_event: Value,
    discovery: questions::Discovery,
    announced: HashSet<String>,
    offer: Option<Offer>,
    next_offer: u64,
    answer: Option<Answer>,
    dismissal: Option<Frame>,
    opening: Option<Frame>,
    notice: Option<Frame>,
    completion: Option<Result<Value>>,
}

impl State {
    fn new() -> Self {
        Self {
            phase: Phase::Preparing,
            cancel: false,
            interrupted: false,
            interrupting: false,
            withdrew: false,
            resolving: false,
            watch: false,
            cursor: None,
            admission_dirty: false,
            questions_active: false,
            question_watch_paused_at: None,
            observer_event: 0,
            retiring: false,
            turn_dirty: false,
            turn_reading: false,
            offer_dirty: false,
            offer_reading: false,
            saved_turn: None,
            admission_event: Value::Null,
            discovery: questions::Discovery::default(),
            announced: HashSet::new(),
            offer: None,
            next_offer: 0,
            answer: None,
            dismissal: None,
            opening: None,
            notice: None,
            completion: None,
        }
    }

    fn follow(&mut self, turn: &str, cmds: &mut Vec<Cmd>) -> Result<()> {
        let cursor = self.cursor.clone().ok_or("Missing admission cursor")?;
        self.phase = Phase::Following(turn.into());
        self.saved_hint();
        cmds.push(Cmd::Observe(Admission {
            turn: turn.into(),
            cursor,
            event: std::mem::take(&mut self.admission_event),
        }));
        Ok(())
    }

    fn saved_hint(&mut self) {
        self.questions_active = !self.cancel && self.saved_turn.as_ref().is_none_or(live);
        self.turn_dirty = true;
        self.offer_dirty = true;
        self.discovery.mark_dirty();
    }

    fn retire(&mut self, cmds: &mut Vec<Cmd>) {
        self.opening = None;
        if self.offer.take().is_some() {
            self.retiring = true;
            cmds.push(Cmd::Retire);
        }
        if matches!(self.answer, Some(Answer::Validating { .. })) {
            self.answer = None;
        }
    }

    fn close_questions(&mut self, cmds: &mut Vec<Cmd>) {
        self.questions_active = false;
        self.turn_dirty = false;
        self.offer_dirty = false;
        self.discovery.suspend();
        self.retire(cmds);
    }

    fn questions_closed(&self) -> bool {
        !self.questions_active && !self.retiring && self.offer.is_none() && self.dismissal.is_none()
    }

    fn accepting(&self) -> bool {
        self.questions_active
            && !self.retiring
            && matches!(self.phase, Phase::Following(_))
            && self.saved_turn.as_ref().is_some_and(live)
    }

    fn output_ready(&self) -> bool {
        self.dismissal.is_some() || self.opening.is_some() || self.notice.is_some()
    }

    fn notice(&mut self, thread: &str, notices: bool, text: &str) {
        self.notice = Some(Frame(
            update_frame(thread, notice_update(notices, "info", text)),
            None,
        ));
    }

    fn transition(
        &mut self,
        input: Input,
        thread: &str,
        prompt: u64,
        can_form: bool,
        notices: bool,
    ) -> Outcome<Vec<Cmd>> {
        let mut cmds = Vec::new();
        match input {
            Input::Start(blocks) => {
                cmds.push(Cmd::Core(Call::Prepare(blocks)));
            }
            Input::ObserverEvent(seq) => {
                self.observer_event = seq;
                if self
                    .question_watch_paused_at
                    .is_some_and(|failed_at| seq > failed_at)
                {
                    self.question_watch_paused_at = None;
                }
            }
            Input::Detached | Input::Cancel if matches!(self.phase, Phase::Done) => (),
            Input::Detached => return Err("ACP session closed".into()),
            Input::Cancel if matches!(self.phase, Phase::Preparing | Phase::Baseline(_)) => {
                self.phase = Phase::Done;
                self.completion = Some(Ok(cancelled()));
            }
            Input::Cancel => {
                self.cancel = true;
                self.close_questions(&mut cmds);
            }
            Input::Retired(dismissal) => {
                self.retiring = dismissal.is_some();
                self.dismissal = dismissal;
            }
            Input::OutputReady => {
                if let Some(frame) = self.dismissal.take() {
                    cmds.push(Cmd::Output {
                        frame,
                        dismissal: true,
                    });
                } else if let Some(frame) = self.opening.take().or_else(|| self.notice.take()) {
                    cmds.push(Cmd::Output {
                        frame,
                        dismissal: false,
                    });
                }
            }
            Input::Form(response) => {
                let Some(offer) = self.offer.take() else {
                    return Ok(cmds);
                };
                self.opening = None;
                let answer = response.as_ref().and_then(questions::accepted);
                if response
                    .as_ref()
                    .is_some_and(|value| value["result"]["action"] == "decline")
                {
                    self.discovery.handled(&offer.ask);
                }
                if self.accepting()
                    && let Phase::Following(turn) = &self.phase
                    && let Some(text) = answer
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
            Input::Effect(fact) => match fact {
                Fact::Prepared(result) => {
                    if matches!(self.phase, Phase::Preparing) {
                        self.phase = Phase::Baseline(result?);
                    }
                }
                Fact::Watch(event) => {
                    self.watch = false;
                    let cursor = string(&event, "change_cursor")?.to_owned();
                    self.cursor = Some(cursor);
                    match &mut self.phase {
                        Phase::Baseline(text) => {
                            let text = std::mem::take(text);
                            self.phase = Phase::Sending;
                            cmds.push(Cmd::Core(Call::Send(text)));
                        }
                        Phase::Queued(_) | Phase::Withdrawing => {
                            self.admission_event = event;
                            self.admission_dirty = true;
                        }
                        _ => (),
                    }
                }
                Fact::QuestionHint(result, observer_event) => {
                    self.watch = false;
                    if matches!(self.phase, Phase::Following(_)) {
                        match result.and_then(|event| {
                            Ok((string(&event, "change_cursor")?.to_owned(), event))
                        }) {
                            Ok((cursor, event)) => {
                                self.cursor = Some(cursor);
                                if matches!(
                                    event["status"].as_str(),
                                    Some("changed" | "resync_required")
                                ) {
                                    self.saved_hint();
                                }
                            }
                            Err(_) => {
                                self.question_watch_paused_at = (self.observer_event
                                    <= observer_event)
                                    .then_some(observer_event);
                                self.close_questions(&mut cmds);
                            }
                        }
                    }
                }
                Fact::Sent(receipt) => {
                    let receipt = receipt?;
                    if receipt["thread_id"] != thread {
                        return Err("Shellboy did not confirm the requested Thread".into());
                    }
                    if let Some(turn) = receipt["turn_id"].as_str() {
                        self.follow(turn, &mut cmds)?;
                    } else {
                        self.phase = Phase::Queued(string(&receipt, "message_id")?.into());
                        self.admission_dirty = true;
                    }
                }
                Fact::Resolved(message, exact) => {
                    self.resolving = false;
                    if matches!(&self.phase, Phase::Queued(id) if id == &message) {
                        if exact["message_id"] != message || exact["thread_id"] != thread {
                            return Err("Queued message ownership changed".into());
                        }
                        if let Some(turn) = exact["turn_id"].as_str() {
                            self.follow(turn, &mut cmds)?;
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
                                "Shellboy did not confirm withdrawal of the queued prompt".into()
                            );
                        }
                    }
                }
                Fact::Interrupted => self.interrupting = false,
                Fact::TurnObserved(result) => {
                    self.turn_reading = false;
                    match result {
                        Ok(state) => {
                            if !live(&state) {
                                self.close_questions(&mut cmds);
                            }
                            self.saved_turn = Some(state);
                        }
                        Err(_) if self.questions_active => self.close_questions(&mut cmds),
                        Err(_) => (),
                    }
                }
                Fact::OfferChecked(id, result) => {
                    self.offer_reading = false;
                    if self.offer.as_ref().is_some_and(|offer| offer.id == id) {
                        match result {
                            Ok(false) => self.retire(&mut cmds),
                            Ok(true) => (),
                            Err(_) => self.close_questions(&mut cmds),
                        }
                    }
                }
                Fact::DisplayDone(result) => {
                    self.close_questions(&mut cmds);
                    self.phase = Phase::Done;
                    self.completion = Some(result);
                }
                Fact::Discovered(generation, step, value) => {
                    if let Phase::Following(turn) = &self.phase {
                        match self
                            .discovery
                            .complete(generation, step, value, thread, turn)
                        {
                            Err(_) => self.close_questions(&mut cmds),
                            Ok(Some((ask, text))) if self.accepting() => {
                                if can_form {
                                    self.next_offer += 1;
                                    let id = format!("shellboy-form-{prompt}-{}", self.next_offer);
                                    self.offer = Some(Offer {
                                        id: id.clone(),
                                        ask: ask.clone(),
                                    });
                                    self.offer_dirty = false;
                                    cmds.push(Cmd::Register { id, text });
                                } else if self.announced.insert(ask.clone()) {
                                    self.notice(thread, notices, &format!("Question for you: {text}\n\nReply to this question in Shellboy."));
                                }
                            }
                            Ok(_) => (),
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
                            Ok(ValidationNext::Read(step)) => cmds.push(Cmd::Core(Call::Validate(
                                id,
                                turn.clone(),
                                ask.clone(),
                                step,
                            ))),
                            Ok(ValidationNext::Dispatch(operation)) => {
                                cmds.push(Cmd::Core(Call::Reply(
                                    id.clone(),
                                    ask.clone(),
                                    operation,
                                    text.clone(),
                                )));
                                self.answer = Some(Answer::Dispatching {
                                    id,
                                    ask: ask.clone(),
                                });
                            }
                            Ok(ValidationNext::Settled) => self.answer = None,
                            Err(_) => {
                                self.close_questions(&mut cmds);
                                self.notice(
                                    thread,
                                    notices,
                                    "No reply was sent. Check the question in Shellboy.",
                                );
                            }
                        }
                    }
                }
                Fact::ReplyStarted(id, started) => {
                    if matches!(&self.answer, Some(Answer::Dispatching { id: current, .. }) if *current == id)
                        && let Some(Answer::Dispatching { ask, .. }) = self.answer.take()
                    {
                        if started {
                            self.discovery.handled(&ask);
                            self.answer = Some(Answer::Dispatched { id });
                        } else {
                            self.close_questions(&mut cmds);
                            self.notice(
                                thread,
                                notices,
                                "No reply was sent. Check the question in Shellboy.",
                            );
                        }
                    }
                }
                Fact::Replied(id, outcome) => {
                    if matches!(&self.answer, Some(Answer::Dispatched { id: current }) if *current == id)
                    {
                        self.answer = None;
                        self.notice(thread, notices, &reply_notice(outcome));
                    }
                }
            },
        }

        match &self.phase {
            Phase::Baseline(_) => {
                if !self.watch {
                    self.watch = true;
                    cmds.push(Cmd::Core(Call::AdmissionWatch(None)));
                }
            }
            Phase::Queued(message) if self.cancel && !self.withdrew => {
                let message = message.clone();
                self.phase = Phase::Withdrawing;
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
                if self.questions_active
                    && self.turn_dirty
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
        if !self.watch {
            let watch = match self.phase {
                Phase::Following(_)
                    if self.question_watch_paused_at.is_none()
                        && !self.cancel
                        && self.saved_turn.as_ref().is_none_or(live) =>
                {
                    Some(Call::QuestionWatch(
                        self.cursor.clone().ok_or("Missing watch cursor")?,
                    ))
                }
                Phase::Queued(_) if !self.resolving && !self.admission_dirty => {
                    Some(Call::AdmissionWatch(self.cursor.clone()))
                }
                _ => None,
            };
            if let Some(watch) = watch {
                self.watch = true;
                cmds.push(Cmd::Core(watch));
            }
        }
        if self.questions_closed()
            && !self.output_ready()
            && !self.interrupting
            && let Some(done) = self.completion.take()
        {
            cmds.push(Cmd::Done(done));
        }
        Ok(cmds)
    }
}

fn reply_notice(outcome: std::result::Result<Value, ExchangeError>) -> Cow<'static, str> {
    const UNCONFIRMED: &str =
        "No reply receipt was confirmed. Check the question in Shellboy before trying again.";
    let message = match outcome {
        Err(ExchangeError::Mismatch(error)) => {
            return if error.not_applied {
                error.guidance.into()
            } else {
                format!("{} {UNCONFIRMED}", error.guidance).into()
            };
        }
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
        _ => UNCONFIRMED,
    };
    message.into()
}

#[cfg(test)]
#[test]
fn reply_notice_preserves_uncertainty_unless_non_application_is_confirmed() {
    use super::ProtocolMismatch;

    let guidance = "CLI protocol 91, owner protocol 92; use matching builds.";
    let outcome = |not_applied| {
        Err(ExchangeError::Mismatch(ProtocolMismatch {
            guidance: guidance.into(),
            not_applied,
        }))
    };
    let unconfirmed = reply_notice(Err(ExchangeError::Other("missing receipt".into())));
    let uncertain = reply_notice(outcome(false));
    assert!(uncertain.contains(guidance));
    assert!(uncertain.contains(unconfirmed.as_ref()));
    assert_eq!(reply_notice(outcome(true)), guidance);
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
            Self::Owner => {
                Ok(Args::receipt(args.dispatch(&["status", "--limit", "1"])?, None).await?)
            }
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
        notices: bool,
        forms: questions::Responses,
        prompt_id: u64,
        cancel: oneshot::Receiver<()>,
        #[cfg(any(unix, windows))] cards: super::editor_terminal::Cards,
    ) -> Self {
        Self {
            args,
            out,
            thread,
            terminal,
            notices,
            can_form,
            forms,
            prompt_id,
            cancel,
            #[cfg(any(unix, windows))]
            cards,
        }
    }

    fn dispatch(
        &self,
        effects: &mut JoinSet<Result<Fact>>,
        writes: &tokio::sync::mpsc::Sender<Result<Fact>>,
        call: Call,
        label: &str,
        progress: &watch::Receiver<u64>,
    ) -> Result<Option<Fact>> {
        // Hand off the single prompt admission in the mailbox turn that authorized it.
        let args = self.args.clone();
        let thread = self.thread.clone();
        match call {
            Call::Send(prompt) => {
                let (mode, input) = if prompt.attachments.is_empty() {
                    ("--text-stdin", prompt.text)
                } else {
                    let input = serde_json::to_string(&prompt)
                        .map_err(|_| "Cannot encode Shellboy prompt")?;
                    ("--stdin-json", input)
                };
                let child = args.dispatch(&[
                    "message",
                    "send",
                    "--thread",
                    &thread,
                    "--sender-label",
                    label,
                    mode,
                ])?;
                effects.spawn(async move {
                    let mut value =
                        Args::receipt_with_input(child, Some(Cow::Owned(input))).await?;
                    let result = if value["ok"] == true {
                        Ok(value["result"].take())
                    } else if mode == "--stdin-json" && value["error"]["message"].is_string() {
                        Err(Failure::Attachment(value["error"].take()))
                    } else {
                        Err("Shellboy refused the prompt".into())
                    };
                    Ok(Fact::Sent(result))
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
                    let result = Args::receipt(child, None)
                        .await
                        .map_err(String::from)
                        .and_then(|receipt| {
                            if receipt["ok"] == true || receipt["error"]["code"] == "invalid_state"
                            {
                                Ok(Fact::Interrupted)
                            } else {
                                Err("Shellboy did not confirm the Turn interrupt".into())
                            }
                        });
                    let _ = writes.send(result).await;
                });
            }
            Call::Reply(id, ask, op, text) => {
                let Ok(child) = args.dispatch(&[
                    "--operation-id",
                    &op,
                    "message",
                    "reply",
                    "--message",
                    &ask,
                    "--text-stdin",
                ]) else {
                    return Ok(Some(Fact::ReplyStarted(id, false)));
                };
                let writes = writes.clone();
                let reply_id = id.clone();
                tokio::spawn(async move {
                    let outcome = Args::receipt(child, Some(&text)).await;
                    let _ = writes.send(Ok(Fact::Replied(reply_id, outcome))).await;
                });
                return Ok(Some(Fact::ReplyStarted(id, true)));
            }
            read => {
                effects.spawn(read.run(args, thread, progress.clone()));
            }
        }
        Ok(None)
    }

    pub async fn run(
        mut self,
        label: &str,
        prompt: Value,
        cwd: &std::path::Path,
    ) -> Outcome<Value> {
        let mut snapshot = tokio::select! {
            biased;
            cancel = &mut self.cancel => {
                return if cancel.is_ok() { Ok(cancelled()) } else { Err("ACP session closed".into()) };
            }
            snapshot = super::diffs::Snapshot::capture(cwd) => snapshot,
        };
        let mut state = State::new();
        let mut effects = JoinSet::new();
        let (display_progress, mut progress) = watch::channel(0);
        let (writes, mut receipts) = tokio::sync::mpsc::channel(2);
        let mut form: Option<questions::Form> = None;
        let mut cancel_open = true;
        let mut input = Input::Start(prompt);
        let tx = self.out.tx.clone();
        let mut permit: Option<tokio::sync::mpsc::Permit<Outbound>> = None;
        loop {
            let commands = state.transition(
                input,
                &self.thread,
                self.prompt_id,
                self.can_form,
                self.notices,
            )?;
            let mut followup = None;
            for cmd in commands {
                match cmd {
                    Cmd::Core(call) => {
                        if let Some(fact) =
                            self.dispatch(&mut effects, &writes, call, label, &progress)?
                        {
                            followup = Some(Input::Effect(fact));
                        }
                    }
                    Cmd::Observe(admission) => {
                        let (args, out, thread, terminal) = (
                            self.args.clone(),
                            self.out.clone(),
                            self.thread.clone(),
                            self.terminal,
                        );
                        let notices = self.notices;
                        let progress = display_progress.clone();
                        let snapshot = snapshot.take();
                        #[cfg(any(unix, windows))]
                        let cards = self.cards.clone();
                        effects.spawn(async move {
                            Ok(Fact::DisplayDone(
                                observe(
                                    &args,
                                    &out,
                                    &thread,
                                    terminal,
                                    notices,
                                    admission,
                                    progress,
                                    snapshot,
                                    #[cfg(any(unix, windows))]
                                    cards,
                                )
                                .await,
                            ))
                        });
                    }
                    Cmd::Register { id, text } => {
                        let registered = questions::Form::open(&self.forms, id);
                        let (frame, token) = registered.presentation(&self.thread, text);
                        form = Some(registered);
                        state.opening = Some(Frame(frame, Some(token)));
                    }
                    Cmd::Retire => {
                        followup = Some(Input::Retired(
                            form.take()
                                .and_then(questions::Form::retire)
                                .map(|frame| Frame(frame, None)),
                        ));
                    }
                    Cmd::Output {
                        frame: Frame(message, offer),
                        dismissal,
                    } => {
                        permit
                            .take()
                            .expect("output command has a slot")
                            .send(Outbound {
                                generation: self.out.generation.clone(),
                                offer,
                                selector: None,
                                message,
                                published: None,
                            });
                        if dismissal {
                            followup = Some(Input::Retired(None));
                        }
                    }
                    Cmd::Done(value) => return Ok(value?),
                }
            }
            if let Some(followup) = followup {
                input = followup;
                continue;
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
                Ok(()) = progress.changed() => Input::ObserverEvent(*progress.borrow_and_update()),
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
    async fn run(self, args: Args, thread: String, progress: watch::Receiver<u64>) -> Result<Fact> {
        Ok(match self {
            Self::Prepare(blocks) => Fact::Prepared(match compose(&blocks) {
                Ok(prompt) => prompt.for_owner(&args).await,
                Err(error) => Err(error.into()),
            }),
            Self::AdmissionWatch(cursor) => {
                Fact::Watch(events(&args, &thread, cursor.as_deref()).await?)
            }
            Self::QuestionWatch(cursor) => {
                let result = question_hints(&args, &thread, &cursor).await;
                Fact::QuestionHint(result, *progress.borrow())
            }
            Self::Resolve(message) => {
                let exact = args
                    .cli(&["message", "get", "--message", &message], None)
                    .await?;
                Fact::Resolved(message, exact)
            }
            Self::ObserveTurn(turn) => Fact::TurnObserved(turn_state(&args, &thread, &turn).await),
            Self::CheckOffer(id, ask, turn) => {
                let result = args
                    .cli(&["message", "get", "--message", &ask], None)
                    .await
                    .map(|item| questions::eligible(&item, &thread, &turn, &ask));
                Fact::OfferChecked(id, result)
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
