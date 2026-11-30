//! The prompt owns its one active form, discovery continuation, and answer admission.
use super::{Args, Result, string};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU8, Ordering},
    },
};
use tokio::sync::oneshot;

pub type Responses = Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>;

#[derive(Default)]
pub struct Publication(AtomicU8);

impl Publication {
    pub fn begin(&self) -> bool {
        self.0
            .compare_exchange(0, 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }

    fn retire(&self) -> bool {
        self.0.swap(2, Ordering::Relaxed) == 1
    }
}

pub struct Form {
    id: String,
    responses: Responses,
    published: Arc<Publication>,
    pub answer: oneshot::Receiver<Value>,
}

impl Drop for Form {
    fn drop(&mut self) {
        self.responses.lock().unwrap().remove(&self.id);
    }
}

impl Form {
    pub fn open(responses: &Responses, id: String) -> Self {
        let (route, answer) = oneshot::channel();
        responses.lock().unwrap().insert(id.clone(), route);
        Self {
            id,
            responses: responses.clone(),
            published: Arc::new(Publication::default()),
            answer,
        }
    }

    pub fn presentation(&self, thread: &str, question: String) -> (Value, Weak<Publication>) {
        let message = json!({
            "jsonrpc":"2.0", "id":self.id, "method":"elicitation/create",
            "params":{"sessionId":thread,"mode":"form","message":question,
                "requestedSchema":{"type":"object","properties":{"reply":{"type":"string"}},"required":["reply"]}}
        });
        (message, Arc::downgrade(&self.published))
    }

    pub fn retire(self) -> Option<Value> {
        self.published.retire().then(
            || json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":self.id}}),
        )
    }
}

pub fn accepted(frame: &Value) -> Option<String> {
    (frame["result"]["action"] == "accept")
        .then(|| frame["result"]["content"]["reply"].as_str())
        .flatten()
        .filter(|answer| !answer.trim().is_empty())
        .map(str::to_owned)
}

pub fn eligible(item: &Value, thread: &str, turn: &str, ask: &str) -> bool {
    item["message_id"] == ask
        && item["thread_id"] == thread
        && item["sender"]["turn_id"] == turn
        && item["to_human"] == true
        && item["expect_reply"] == true
        && item["reply"]["state"] == "pending"
}

pub enum Scan {
    Page(Option<String>),
    Check(String),
    Body(String),
    Confirm(String, String),
}

impl Scan {
    pub async fn read(&self, args: &Args, thread: &str) -> Result<Value> {
        match self {
            Self::Page(cursor) => {
                let mut query = vec![
                    "message",
                    "list",
                    "--asked-by-thread",
                    thread,
                    "--to",
                    "human",
                    "--awaiting",
                ];
                if let Some(cursor) = cursor {
                    query.extend(["--cursor", cursor]);
                }
                args.cli(&query, None).await
            }
            Self::Check(ask) | Self::Confirm(ask, _) => {
                args.cli(&["message", "get", "--message", ask], None).await
            }
            Self::Body(ask) => {
                args.cli(
                    &["history", "read", "--node", ask, "--limit-bytes", "65536"],
                    None,
                )
                .await
            }
        }
    }
}

#[derive(Default)]
pub struct Discovery {
    seen: HashSet<String>,
    rows: VecDeque<String>,
    cursor: Option<String>,
    dirty: bool,
    generation: u64,
    active: bool,
    next: Option<Scan>,
}

impl Discovery {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.generation += 1;
        // Recheck the front row; the unread page and opaque cursor still belong to this pass.
        self.next = None;
    }

    pub fn step(&mut self) -> Option<(u64, Scan)> {
        if self.active {
            return None;
        }
        while self.rows.front().is_some_and(|id| self.seen.contains(id)) {
            self.rows.pop_front();
        }
        let step = self
            .next
            .take()
            .or_else(|| self.rows.front().cloned().map(Scan::Check))
            .or_else(|| {
                (self.dirty || self.cursor.is_some()).then(|| Scan::Page(self.cursor.clone()))
            })?;
        self.active = true;
        Some((self.generation, step))
    }

    pub fn complete(
        &mut self,
        generation: u64,
        step: Scan,
        result: Result<Value>,
        thread: &str,
        turn: &str,
    ) -> Result<Option<(String, String)>> {
        self.active = false;
        if generation != self.generation {
            return Ok(None);
        }
        let item = result?;
        match step {
            Scan::Page(cursor) => {
                if cursor.is_none() {
                    self.dirty = false;
                }
                let next = item["next_cursor"].as_str().map(str::to_owned);
                if next.is_some() && next == cursor {
                    return Err("Pending-question cursor did not advance".into());
                }
                self.cursor = next;
                for row in item["items"]
                    .as_array()
                    .ok_or("Missing pending questions")?
                {
                    self.rows.push_back(string(row, "message_id")?.into());
                }
            }
            Scan::Check(ask) if eligible(&item, thread, turn, &ask) => {
                self.next = Some(Scan::Body(ask))
            }
            Scan::Body(ask) if item["next_cursor"].is_null() => {
                self.next = Some(Scan::Confirm(ask, string(&item, "text")?.into()))
            }
            Scan::Confirm(ask, text) if eligible(&item, thread, turn, &ask) => {
                self.rows.pop_front();
                self.seen.insert(ask.clone());
                return Ok(Some((ask, text)));
            }
            Scan::Check(_) | Scan::Body(_) | Scan::Confirm(_, _) => {
                self.rows.pop_front();
            }
        }
        Ok(None)
    }
}
