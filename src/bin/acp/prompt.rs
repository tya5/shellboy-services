use super::{Args, Output, Result, send, string};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use tokio::sync::watch;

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

pub async fn run(
    args: &Args,
    out: &Output,
    thread: &str,
    label: &str,
    terminal: bool,
    text: String,
    mut cancel: watch::Receiver<bool>,
) -> Result<Value> {
    let base = events(args, thread, None).await?;
    let mut cursor = string(&base, "change_cursor")?.to_owned();
    let accepted = args
        .cli(
            &[
                "message",
                "send",
                "--thread",
                thread,
                "--sender-label",
                label,
                "--text-stdin",
            ],
            Some(&text),
        )
        .await?;
    if accepted["thread_id"] != thread {
        return Err("Shellboy did not confirm the requested Thread".into());
    }
    let mut event = Value::Null;
    let message = string(&accepted, "message_id")?;
    let mut turn = accepted["turn_id"].as_str().map(str::to_owned);
    let mut interrupted = false;
    let mut display = Display {
        out,
        thread,
        terminal,
        previews: BTreeMap::new(),
        retired: HashSet::new(),
        shells: BTreeMap::new(),
        seen: HashSet::new(),
    };
    loop {
        if turn.is_none() {
            let item = args
                .cli(&["message", "get", "--message", message], None)
                .await?;
            turn = item["turn_id"].as_str().map(str::to_owned);
        }
        if let Some(turn) = &turn {
            if *cancel.borrow() && !interrupted {
                // An interrupt acknowledgement is not termination; check the exact saved Turn below.
                let result = args.cli(&["turn", "interrupt", "--turn", turn], None).await;
                if let Err(error) = result
                    && !error.ends_with("(invalid_state)")
                {
                    return Err(error);
                }
                interrupted = true;
            }
            let state = args.cli(&["turn", "get", "--turn", turn], None).await?;
            if state["turn_id"] != *turn || state["thread_id"] != thread {
                return Err("Turn ownership changed".into());
            }
            display.live(&event, args, turn).await?;
            display.cut(args, turn, &event).await?;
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
        }
        event = tokio::select! {
            event = events(args, thread, Some(&cursor)) => event?,
            changed = cancel.changed(), if turn.is_some() && !interrupted => {
                changed.map_err(|_| "ACP session closed")?;
                continue;
            }
        };
        cursor = string(&event, "change_cursor")?.into();
    }
}
