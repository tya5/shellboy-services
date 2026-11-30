use super::{Args, Output, Result, questions, send, send_frame, string};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    future::{Future, pending},
    sync::Weak,
};
use tokio::{sync::oneshot, task::JoinHandle};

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

struct Display<'a> {
    out: &'a Output,
    thread: &'a str,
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

impl Display<'_> {
    async fn update(&self, update: Value) -> Result<()> {
        send(self.out, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":self.thread,"update":update}})).await
    }

    async fn chunk(&self, id: &str, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.update(json!({"sessionUpdate":"agent_message_chunk","messageId":id,"content":{"type":"text","text":text}})).await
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
            self.chunk(&id, &text).await?;
        }
        for end in event["attempt_ends"].as_array().into_iter().flatten() {
            let id = string(end, "attempt_id")?;
            if end["outcome"] == "not_adopted"
                && let Some(preview) = self.previews.remove(id)
                && !preview.text.is_empty()
            {
                self.retired.insert(id.into());
                self.chunk(id, "\n\n[This preview was not saved.]").await?;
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
                self.chunk(attempt, suffix).await?;
            } else {
                self.chunk(attempt, "\n\n[This preview differs from the saved answer.]")
                    .await?;
                self.chunk(id, text).await?;
            }
        } else {
            self.chunk(id, text).await?;
        }
        if !body["next_cursor"].is_null() {
            self.chunk(
                attempt.unwrap_or(id),
                "\n\n[Read the remaining saved answer in Shellboy History.]",
            )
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

pub struct Actor {
    args: Args,
    out: Output,
    thread: String,
    terminal: bool,
    can_form: bool,
    forms: questions::Responses,
    prompt_id: u64,
    cancelled: Option<oneshot::Receiver<()>>,
    stopping: bool,
    interrupt: Option<JoinHandle<Result<()>>>,
    form: Option<questions::Form>,
    answer: Answer,
    output: Option<JoinHandle<Result<()>>>,
}

// Each handle is owned by the phase that admitted it, so a completion cannot
// authorize a different offer. A dispatched write is never aborted.
enum Answer {
    Idle,
    Validating {
        ask: String,
        text: String,
        job: JoinHandle<Result<Option<String>>>,
    },
    Dispatched {
        ask: String,
        job: JoinHandle<Result<Value>>,
    },
}

enum AnswerFact {
    Validated(Result<Option<String>>),
    Receipt(Result<Value>),
}

impl Answer {
    async fn completed(&mut self) -> Result<AnswerFact> {
        match self {
            Self::Idle => pending().await,
            Self::Validating { job, .. } => Ok(AnswerFact::Validated(
                job.await.map_err(|_| "Answer validation task failed")?,
            )),
            Self::Dispatched { job, .. } => Ok(AnswerFact::Receipt(
                job.await.map_err(|_| "Answer effect task failed")?,
            )),
        }
    }

    fn revoke(&mut self) {
        if let Self::Validating { job, .. } = self {
            job.abort();
            *self = Self::Idle;
        }
    }
}

async fn receive_cancel(cancel: &mut Option<oneshot::Receiver<()>>) -> Result<()> {
    match cancel {
        Some(receiver) => receiver.await.map_err(|_| "ACP session closed".into()),
        None => pending().await,
    }
}

async fn form_answer(form: &mut Option<questions::Form>) -> Option<Value> {
    match form {
        Some(form) => (&mut form.answer).await.ok(),
        None => pending().await,
    }
}

async fn interrupt_result(interrupt: &mut Option<JoinHandle<Result<()>>>) -> Result<()> {
    match interrupt {
        Some(task) => task.await.map_err(|_| "Turn interrupt task failed")?,
        None => pending().await,
    }
}

async fn turn_state(args: &Args, thread: &str, turn: &str) -> Result<Value> {
    let state = args.cli(&["turn", "get", "--turn", turn], None).await?;
    if state["turn_id"] != turn || state["thread_id"] != thread {
        return Err("Turn ownership changed".into());
    }
    Ok(state)
}

fn live(state: &Value) -> bool {
    matches!(
        state["state"].as_str(),
        Some("preparing" | "running" | "waiting")
    )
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
        cancelled: oneshot::Receiver<()>,
    ) -> Self {
        Self {
            args,
            out,
            thread,
            terminal,
            can_form,
            forms,
            prompt_id,
            cancelled: Some(cancelled),
            stopping: false,
            interrupt: None,
            form: None,
            answer: Answer::Idle,
            output: None,
        }
    }

    async fn read<T>(&mut self, work: impl Future<Output = Result<T>>, turn: &str) -> Result<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                cancelled = receive_cancel(&mut self.cancelled) => {
                    cancelled?;
                    self.stop(turn)?;
                }
                settled = interrupt_result(&mut self.interrupt) => {
                    self.interrupt = None;
                    settled?;
                }
                result = &mut work => return result,
            }
        }
    }

    fn stop(&mut self, turn: &str) -> Result<()> {
        self.cancelled = None;
        self.stopping = true;
        let child = self.args.dispatch(&["turn", "interrupt", "--turn", turn])?;
        self.interrupt = Some(tokio::spawn(async move {
            let receipt = Args::receipt(child, None).await?;
            if receipt["ok"] == true || receipt["error"]["code"] == "invalid_state" {
                Ok(())
            } else {
                Err("Shellboy did not confirm the Turn interrupt".into())
            }
        }));
        self.retire_offer();
        Ok(())
    }

    fn output(&mut self, frame: Value, offer: Option<Weak<questions::Publication>>) {
        let out = self.out.clone();
        let previous = self.output.take();
        self.output = Some(tokio::spawn(async move {
            if let Some(previous) = previous {
                previous.await.map_err(|_| "ACP output effect failed")??;
            }
            send_frame(&out, frame, offer).await
        }));
    }

    fn retire_offer(&mut self) {
        self.answer.revoke();
        if let Some(frame) = self.form.take().and_then(questions::Form::retire) {
            self.output(frame, None);
        }
    }

    fn notice(&mut self, ask: &str, text: &str) {
        self.output(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":self.thread,
            "update":{"sessionUpdate":"agent_message_chunk","messageId":ask,"content":{"type":"text","text":text}}}}), None);
    }

    fn validate(&mut self, turn: &str, text: String, ask: String) {
        let args = self.args.clone();
        let thread = self.thread.clone();
        let turn = turn.to_owned();
        let selected = ask.clone();
        let job = tokio::spawn(async move {
            let status = Args::receipt(args.dispatch(&["status", "--limit", "1"])?, None).await?;
            if status["ok"] != true {
                return Err("Shellboy could not confirm the owner for this answer".into());
            }
            let epoch = string(&status["result"], "operation_epoch")?;
            let (_, nonce) = string(&status, "operation_id")?
                .split_once(':')
                .ok_or("Missing operation nonce")?;
            if live(&turn_state(&args, &thread, &turn).await?)
                && questions::eligible(&args, &thread, &turn, &selected).await?
            {
                Ok(Some(format!("{epoch}:acp-reply-{nonce}")))
            } else {
                Ok(None)
            }
        });
        self.answer = Answer::Validating { ask, text, job };
    }

    fn answer_fact(&mut self, fact: AnswerFact) -> Result<()> {
        match (std::mem::replace(&mut self.answer, Answer::Idle), fact) {
            (Answer::Validating { ask, text, .. }, AnswerFact::Validated(validation)) => {
                match validation {
                    Ok(Some(operation)) => {
                        let child = self.args.dispatch(&[
                            "--operation-id",
                            &operation,
                            "message",
                            "reply",
                            "--message",
                            &ask,
                            "--text-stdin",
                        ])?;
                        let job =
                            tokio::spawn(async move { Args::receipt(child, Some(&text)).await });
                        self.answer = Answer::Dispatched { ask, job };
                    }
                    Ok(None) => (),
                    Err(_) => {
                        self.notice(&ask, "No reply was sent. Check the question in Shellboy.")
                    }
                }
            }
            (Answer::Dispatched { ask, .. }, AnswerFact::Receipt(outcome)) => {
                let text = match outcome {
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
                    _ => {
                        "No reply receipt was confirmed. Check the question in Shellboy before trying again."
                    }
                };
                self.notice(&ask, text);
            }
            _ => unreachable!("answer completion came from the currently owned phase"),
        }
        Ok(())
    }

    pub async fn run(mut self, label: &str, text: &str) -> Result<Value> {
        let args = self.args.clone();
        let thread = self.thread.clone();
        let base = tokio::select! {
            biased;
            cancelled = receive_cancel(&mut self.cancelled) => {
                cancelled?;
                return Ok(json!({"stopReason":"cancelled"}));
            }
            result = events(&args, &thread, None) => result?,
        };
        let mut cursor = string(&base, "change_cursor")?.to_owned();
        let child = args.dispatch(&[
            "message",
            "send",
            "--thread",
            &thread,
            "--sender-label",
            label,
            "--text-stdin",
        ])?;
        let receipt = Args::receipt(child, Some(text));
        tokio::pin!(receipt);
        let accepted = tokio::select! {
            biased;
            cancelled = receive_cancel(&mut self.cancelled) => {
                cancelled?;
                self.cancelled = None;
                self.stopping = true;
                receipt.await?
            }
            result = &mut receipt => result?,
        };
        let accepted = &accepted["result"];
        if accepted["thread_id"] != thread {
            return Err("Shellboy did not confirm the requested Thread".into());
        }
        let message = string(accepted, "message_id")?;
        let mut turn = accepted["turn_id"].as_str().map(str::to_owned);
        let mut event = Value::Null;
        let mut withdrew = false;
        let turn = loop {
            if let Some(turn) = turn {
                break turn;
            }
            if self.stopping && !withdrew {
                let receipt = args
                    .cli(&["message", "cancel", "--message", message], None)
                    .await?;
                let item = &receipt["items"][0];
                match item["outcome"].as_str() {
                    Some("cancelled") => return Ok(json!({"stopReason":"cancelled"})),
                    Some("already_admitted") => withdrew = true,
                    _ => {
                        return Err(
                            "Shellboy did not confirm withdrawal of the queued prompt".into()
                        );
                    }
                }
            }
            let query = ["message", "get", "--message", message];
            let resolve = args.cli(&query, None);
            let exact = tokio::select! {
                biased;
                cancelled = receive_cancel(&mut self.cancelled) => {
                    cancelled?;
                    self.cancelled = None;
                    self.stopping = true;
                    continue;
                }
                result = resolve => result?,
            };
            turn = exact["turn_id"].as_str().map(str::to_owned);
            if turn.is_some() {
                continue;
            }
            event = tokio::select! {
                biased;
                cancelled = receive_cancel(&mut self.cancelled) => {
                    cancelled?;
                    self.cancelled = None;
                    self.stopping = true;
                    continue;
                }
                result = events(&args, &thread, Some(&cursor)) => result?,
            };
            cursor = string(&event, "change_cursor")?.into();
        };
        if self.stopping && live(&turn_state(&args, &thread, &turn).await?) {
            self.stop(&turn)?;
        }
        let result = self.observe(&turn, cursor, event).await;
        self.retire_offer();
        if let Some(output) = self.output.take() {
            output.await.map_err(|_| "ACP output effect failed")??;
        }
        result
    }

    async fn observe(&mut self, turn: &str, mut cursor: String, mut event: Value) -> Result<Value> {
        let args = &self.args.clone();
        let out = &self.out.clone();
        let thread = self.thread.clone();
        let thread = thread.as_str();
        let terminal = self.terminal;
        let mut display = Display {
            out,
            thread,
            terminal,
            previews: BTreeMap::new(),
            retired: HashSet::new(),
            shells: BTreeMap::new(),
            seen: HashSet::new(),
        };
        let mut discovery = questions::Discovery::default();
        let mut offer = 0u64;
        loop {
            let state = self.read(turn_state(args, thread, turn), turn).await?;
            if !live(&state) {
                self.retire_offer();
                self.cancelled = None;
            } else if let Some(ask) = self.form.as_ref().map(|form| form.ask.clone())
                && !self
                    .read(questions::eligible(args, thread, turn, &ask), turn)
                    .await?
            {
                self.retire_offer();
            }
            self.read(display.live(&event, args, turn), turn).await?;
            self.read(display.cut(args, turn, &event), turn).await?;
            match state["state"].as_str() {
                Some("completed" | "stopped") => {
                    if let Some(node) = state["end_message_node_id"].as_str() {
                        display.saved(args, &json!({"node_id":node})).await?;
                    }
                    let cancelled = state["state"] == "stopped";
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
                    return Ok(
                        json!({"stopReason":if cancelled { "cancelled" } else { "end_turn" }}),
                    );
                }
                Some("failed") => {
                    return Err("Shellboy Turn failed; see the saved Turn in Shellboy".into());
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
            discovery.mark_dirty();
            let watch_cursor = cursor.clone();
            let next_event = events(args, thread, Some(&watch_cursor));
            tokio::pin!(next_event);
            event = loop {
                tokio::select! {
                    biased;
                    cancelled = receive_cancel(&mut self.cancelled) => {
                        cancelled?;
                        self.stop(turn)?;
                    }
                    settled = interrupt_result(&mut self.interrupt) => {
                        self.interrupt = None;
                        settled?;
                    }
                    next = &mut next_event => break next?,
                    fact = self.answer.completed() => self.answer_fact(fact?)?,
                    sent = interrupt_result(&mut self.output) => {
                        self.output = None;
                        sent?;
                    }
                    answer = form_answer(&mut self.form) => {
                        let form = self.form.take().expect("answer has a form");
                        if let Some(answer) = answer.and_then(|value| questions::accepted(&value)) {
                            self.validate(turn, answer, form.ask.clone());
                        }
                    }
                    candidate = discovery.step(args, thread, turn), if discovery.ready() && self.form.is_none() && matches!(self.answer, Answer::Idle) && !self.stopping => {
                        if let Some((ask, question)) = candidate? {
                            if !live(&self.read(turn_state(args, thread, turn), turn).await?) || self.stopping {
                                continue;
                            }
                            if self.can_form {
                                offer += 1;
                                let id = format!("shellboy-form-{}-{offer}", self.prompt_id);
                                let form = questions::Form::open(&self.forms, id, ask);
                                let (message, token) = form.presentation(thread, question);
                                self.form = Some(form);
                                self.output(message, Some(token));
                            } else {
                                self.notice(&ask, &format!("Question for you: {question}\n\nReply to this question in Shellboy."));
                            }
                        }
                    }
                }
            };
            cursor = string(&event, "change_cursor")?.into();
        }
    }
}
