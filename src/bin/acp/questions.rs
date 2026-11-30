//! The prompt owns its one active form, discovery continuation, and answer admission.
use super::{Args, Output, Result, send, string};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;

pub type Responses = Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>;

pub struct Form {
    id: String,
    pub ask: String,
    responses: Responses,
    pub answer: oneshot::Receiver<Value>,
}

impl Drop for Form {
    fn drop(&mut self) {
        self.responses.lock().unwrap().remove(&self.id);
    }
}

impl Form {
    pub fn cancel_frame(&self) -> Value {
        json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":self.id}})
    }
}

pub async fn present(
    out: &Output,
    responses: &Responses,
    id: String,
    thread: &str,
    ask: String,
    question: String,
) -> Result<Form> {
    let (route, answer) = oneshot::channel();
    responses.lock().unwrap().insert(id.clone(), route);
    let form = Form {
        id,
        ask,
        responses: responses.clone(),
        answer,
    };
    send(out, json!({
        "jsonrpc":"2.0", "id":form.id, "method":"elicitation/create",
        "params":{"sessionId":thread,"mode":"form","message":question,
            "requestedSchema":{"type":"object","properties":{"reply":{"type":"string"}},"required":["reply"]}}
    })).await?;
    Ok(form)
}

pub fn accepted(frame: &Value) -> Option<String> {
    (frame["result"]["action"] == "accept")
        .then(|| frame["result"]["content"]["reply"].as_str())
        .flatten()
        .filter(|answer| !answer.trim().is_empty())
        .map(str::to_owned)
}

pub async fn eligible(args: &Args, thread: &str, turn: &str, ask: &str) -> Result<bool> {
    let item = args
        .cli(&["message", "get", "--message", ask], None)
        .await?;
    Ok(item["message_id"] == ask
        && item["thread_id"] == thread
        && item["sender"]["turn_id"] == turn
        && item["to_human"] == true
        && item["expect_reply"] == true
        && item["reply"]["state"] == "pending")
}

#[derive(Default)]
pub struct Discovery {
    seen: HashSet<String>,
    rows: VecDeque<String>,
    cursor: Option<String>,
    dirty: bool,
}

impl Discovery {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn ready(&self) -> bool {
        self.dirty || !self.rows.is_empty() || self.cursor.is_some()
    }

    pub async fn step(
        &mut self,
        args: &Args,
        thread: &str,
        turn: &str,
    ) -> Result<Option<(String, String)>> {
        if let Some(ask) = self.rows.front() {
            let candidate = if !self.seen.contains(ask) && eligible(args, thread, turn, ask).await?
            {
                let body = args
                    .cli(
                        &["history", "read", "--node", ask, "--limit-bytes", "65536"],
                        None,
                    )
                    .await?;
                if body["next_cursor"].is_null() && eligible(args, thread, turn, ask).await? {
                    Some(string(&body, "text")?.to_owned())
                } else {
                    self.seen.insert(ask.clone());
                    None
                }
            } else {
                None
            };
            let ask = self.rows.pop_front().expect("candidate is at the front");
            return Ok(candidate.map(|question| {
                self.seen.insert(ask.clone());
                (ask, question)
            }));
        }
        let mut query = vec![
            "message",
            "list",
            "--asked-by-thread",
            thread,
            "--to",
            "human",
            "--awaiting",
        ];
        if let Some(cursor) = self.cursor.as_deref() {
            query.extend(["--cursor", cursor]);
        }
        let page = args.cli(&query, None).await?;
        if self.cursor.is_none() {
            self.dirty = false;
        }
        let next = page["next_cursor"].as_str().map(str::to_owned);
        if next.is_some() && next == self.cursor {
            return Err("Pending-question cursor did not advance".into());
        }
        self.cursor = next;
        for item in page["items"]
            .as_array()
            .ok_or("Missing pending questions")?
        {
            self.rows.push_back(string(item, "message_id")?.to_owned());
        }
        Ok(None)
    }
}
