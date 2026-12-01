//! Native ACP terminals belong to the editor session, not to the CLI socket.
use super::{
    Args, Output,
    editor::{Calls, Operation},
    publish_card,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};
use tokio::{
    sync::{Semaphore, oneshot, watch},
    task::JoinSet,
};

use shellboy_cgi::editor_channel::Reply;
use shellboy_cgi::editor_channel::TERMINAL_OUTPUT_LIMIT as OUTPUT_BYTES;

#[derive(Clone)]
pub(super) struct Cards(watch::Sender<Option<PromptCards>>);

struct PromptCards {
    turn: String,
    published: HashMap<String, Arc<()>>,
}

impl Default for Cards {
    fn default() -> Self {
        Self(watch::channel(None).0)
    }
}

pub(super) struct ActiveCards(Cards);
impl Drop for ActiveCards {
    fn drop(&mut self) {
        self.0.0.send_replace(None);
    }
}

impl Cards {
    pub(super) fn begin(&self, turn: &str) -> ActiveCards {
        self.0.send_replace(Some(PromptCards {
            turn: turn.into(),
            published: HashMap::new(),
        }));
        ActiveCards(self.clone())
    }

    pub(super) fn published(&self, id: &str) {
        self.0.send_if_modified(|active| {
            active
                .as_mut()
                .is_some_and(|active| active.published.insert(id.into(), Arc::new(())).is_none())
        });
    }

    pub(super) fn finished(&self, id: &str) {
        self.0.send_if_modified(|active| {
            active
                .as_mut()
                .is_some_and(|active| active.published.remove(id).is_some())
        });
    }

    async fn qualify(
        &self,
        args: &Args,
        thread: &str,
        id: &str,
    ) -> Result<Admission, &'static str> {
        let mut state = self.0.subscribe();
        let turn = state
            .borrow()
            .as_ref()
            .ok_or("no_active_prompt")?
            .turn
            .clone();
        let shell = args
            .cli(&["shell", "get", "--execution", id], None)
            .await
            .map_err(|_| "no_active_prompt")?;
        if shell["execution_id"] != id
            || shell["thread_id"] != thread
            || shell["turn_id"] != turn
            || shell["state"] != "running"
        {
            return Err("no_active_prompt");
        }
        loop {
            {
                let active = state.borrow();
                let active = active
                    .as_ref()
                    .filter(|active| active.turn == turn)
                    .ok_or("no_active_prompt")?;
                if active.published.contains_key(id) {
                    break;
                }
            }
            state.changed().await.map_err(|_| "no_active_prompt")?;
        }
        Ok(Admission {
            state,
            turn,
            execution: id.into(),
        })
    }
}

struct Admission {
    state: watch::Receiver<Option<PromptCards>>,
    turn: String,
    execution: String,
}

impl Admission {
    fn active(&self) -> bool {
        self.state
            .borrow()
            .as_ref()
            .is_some_and(|active| active.turn == self.turn)
    }

    fn card(&self) -> Result<Weak<()>, &'static str> {
        self.state
            .borrow()
            .as_ref()
            .filter(|active| active.turn == self.turn)
            .and_then(|active| active.published.get(&self.execution))
            .map(Arc::downgrade)
            .ok_or("no_active_prompt")
    }

    async fn retired(&mut self) {
        while self.active() && self.state.changed().await.is_ok() {}
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    command: String,
    args: Vec<String>,
    execution_id: String,
    detach: bool,
}

#[derive(Clone, Copy)]
enum Cleanup {
    Kill,
    Release,
}

impl Cleanup {
    fn label(self) -> &'static str {
        match self {
            Self::Kill => "kill",
            Self::Release => "release",
        }
    }
}

enum Terminal {
    Owned(Cleanup),
    Publishing(watch::Receiver<bool>),
    Published(Cleanup),
}

type Registry = Arc<Mutex<HashMap<String, Terminal>>>;

pub(super) struct Terminals {
    pub(super) cards: Cards,
    closed: watch::Sender<bool>,
    jobs: Mutex<JoinSet<()>>,
    starting: Arc<Semaphore>,
    terminals: Registry,
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            cards: Cards::default(),
            closed: watch::channel(false).0,
            jobs: Mutex::new(JoinSet::new()),
            starting: Arc::new(Semaphore::new(1)),
            terminals: Arc::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Transport {
    pub(super) out: Output,
    pub(super) calls: Calls,
    pub(super) thread: String,
}

impl Transport {
    async fn rpc(&self, operation: Operation, id: &str) -> Result<Value, &'static str> {
        self.calls
            .call(
                &self.out,
                operation,
                json!({"sessionId": self.thread, "terminalId": id}),
            )
            .await
    }

    async fn cleanup(&self, id: &str, step: Cleanup) -> Result<(), (Cleanup, &'static str)> {
        if matches!(step, Cleanup::Kill) {
            self.rpc(Operation::TerminalKill, id)
                .await
                .map_err(|code| (Cleanup::Kill, code))?;
        }
        self.rpc(Operation::TerminalRelease, id)
            .await
            .map_err(|code| (Cleanup::Release, code))?;
        Ok(())
    }

    async fn settle(
        &self,
        terminals: &Registry,
        id: String,
        step: Cleanup,
        published: bool,
    ) -> Result<(), (Cleanup, &'static str)> {
        let outcome = self.cleanup(&id, step).await;
        let mut terminals = terminals.lock().unwrap();
        match outcome {
            Ok(()) => {
                terminals.remove(&id);
                Ok(())
            }
            Err((step, code)) => {
                terminals.insert(
                    id,
                    if published {
                        Terminal::Published(step)
                    } else {
                        Terminal::Owned(step)
                    },
                );
                Err((step, code))
            }
        }
    }
}

impl Terminals {
    pub(super) async fn close(&self, client: Transport) {
        self.closed.send_replace(true);
        let mut jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
        while jobs.join_next().await.is_some() {}
        let ids = std::mem::take(&mut *self.terminals.lock().unwrap());
        for (id, terminal) in ids {
            let step = match terminal {
                Terminal::Owned(step) | Terminal::Published(step) => step,
                Terminal::Publishing(_) => {
                    unreachable!("Close joins terminal jobs before draining IDs")
                }
            };
            if matches!(step, Cleanup::Kill)
                && let Err(code) = client.rpc(Operation::TerminalKill, &id).await
            {
                report_cleanup(Cleanup::Kill, code);
            }
            if let Err(code) = client.rpc(Operation::TerminalRelease, &id).await {
                report_cleanup(Cleanup::Release, code);
            }
        }
    }

    pub(super) async fn start(
        &self,
        client: Transport,
        args: &Args,
        cwd: &std::path::Path,
        params: Value,
    ) -> Result<Reply, &'static str> {
        let start: Start = serde_json::from_value(params).map_err(|_| "invalid_request")?;
        if start.command.is_empty()
            || start.command.contains('\0')
            || start.args.iter().any(|arg| arg.contains('\0'))
            || start.execution_id.is_empty()
            || start.execution_id.len() > 64
            || start.execution_id.chars().any(char::is_control)
        {
            return Err("invalid_request");
        }
        let admission = self
            .cards
            .qualify(args, &client.thread, &start.execution_id)
            .await?;
        let (reply, wait) = oneshot::channel();
        {
            let mut jobs = self.jobs.lock().unwrap();
            while jobs.try_join_next().is_some() {}
            let closing = self.closed.subscribe();
            if *closing.borrow() {
                return Err("no_editor");
            }
            let permit = self
                .starting
                .clone()
                .try_acquire_owned()
                .map_err(|_| "editor_busy")?;
            let terminals = self.terminals.clone();
            let cwd = cwd.to_owned();
            jobs.spawn(async move {
                let _permit = permit;
                run(client, cwd, start, admission, closing, reply, terminals).await
            });
        }
        wait.await.map_err(|_| "no_editor")?
    }

    pub(super) async fn stop(
        &self,
        client: Transport,
        params: Value,
    ) -> Result<Value, &'static str> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Stop {
            id: String,
        }
        let Stop { id } = serde_json::from_value(params).map_err(|_| "invalid_request")?;
        // Stop is session-owned once accepted, even if its caller goes away.
        let (reply, wait) = oneshot::channel();
        loop {
            let mut publishing = {
                let mut jobs = self.jobs.lock().unwrap();
                while jobs.try_join_next().is_some() {}
                if *self.closed.borrow() {
                    return Err("no_editor");
                }
                let mut detached = self.terminals.lock().unwrap();
                match detached.get(&id) {
                    Some(Terminal::Publishing(receipt)) => receipt.clone(),
                    Some(Terminal::Published(step)) => {
                        let step = *step;
                        detached.insert(id.clone(), Terminal::Owned(step));
                        let terminals = self.terminals.clone();
                        jobs.spawn(async move {
                            let result = client
                                .settle(&terminals, id, step, true)
                                .await
                                .map_err(|(_, code)| code)
                                .map(|()| json!({"ok":true}));
                            let _ = reply.send(result);
                        });
                        break;
                    }
                    Some(Terminal::Owned(_)) | None => return Err("no_terminal"),
                }
            };
            // The peer can read the final byte before this process runs the
            // write-completion callback. Wait only for that exact ID's verdict.
            publishing
                .wait_for(|published| *published)
                .await
                .map_err(|_| "no_terminal")?;
        }
        wait.await.map_err(|_| "no_editor")?
    }
}

fn report_cleanup(step: Cleanup, code: &'static str) {
    eprintln!("terminal_cleanup_unconfirmed: {}: {code}", step.label());
}

async fn run(
    client: Transport,
    cwd: PathBuf,
    start: Start,
    mut admission: Admission,
    mut closing: watch::Receiver<bool>,
    mut reply: oneshot::Sender<Result<Reply, &'static str>>,
    terminals: Registry,
) {
    if !admission.active() {
        let _ = reply.send(Err("no_active_prompt"));
        return;
    }
    if reply.is_closed() || *closing.borrow() {
        return;
    }
    // Keep the create request alive through caller EOF: only its reply supplies the cleanup ID.
    let result = client.calls.call(&client.out, Operation::TerminalCreate, json!({
        "sessionId": client.thread, "command":start.command, "args":start.args, "cwd":cwd, "outputByteLimit":OUTPUT_BYTES,
    })).await.and_then(|result| {
        result["terminalId"].as_str().filter(|id| !id.is_empty() && id.len() <= 256).map(str::to_owned).ok_or("invalid_editor_response")
    });
    let id = match result {
        Ok(id) => id,
        Err(code) => {
            let _ = reply.send(Err(code));
            return;
        }
    };
    let card = admission.card();
    let mut cleanup = Cleanup::Kill;
    let result = tokio::select! {
        biased;
        _ = reply.closed() => None,
        _ = closing.wait_for(|closed| *closed) => None,
        _ = admission.retired() => None,
        result = async {
            publish_card(&client.out, card?, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":client.thread,"update":{
                "sessionUpdate":"tool_call_update","toolCallId":start.execution_id,"content":[{"type":"terminal","terminalId":id}]
            }}})).await?;
            if start.detach { return Ok(json!({"ok":true,"terminal_id":id})); }
            let status = client.rpc(Operation::TerminalWait, &id).await?;
            cleanup = Cleanup::Release;
            let result = client.rpc(Operation::TerminalOutput, &id).await?;
            let output = result["output"].as_str().filter(|text| text.len() <= OUTPUT_BYTES).ok_or("invalid_editor_response")?;
            let truncated = result["truncated"].as_bool().ok_or("invalid_editor_response")?;
            let exit_code = status["exitCode"].as_u64().filter(|n| u32::try_from(*n).is_ok());
            let signal = status["signal"].as_str().filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control));
            if exit_code.is_none() && signal.is_none() { return Err("invalid_editor_response"); }
            Ok(json!({"ok":true,"output":output,"truncated":truncated,"exit_code":exit_code,"signal":signal}))
        } => Some(result),
    };
    match result {
        Some(Ok(value)) if start.detach => {
            let (publish, mut published) = watch::channel(false);
            terminals
                .lock()
                .unwrap()
                .insert(id.clone(), Terminal::Publishing(published.clone()));
            let detached_id = id.clone();
            let state = terminals.clone();
            let response = Reply::on_published(value, move || {
                state
                    .lock()
                    .unwrap()
                    .insert(detached_id, Terminal::Published(Cleanup::Kill));
                publish.send_replace(true);
            });
            // When write fails, dropping the callback closes the same verdict
            // without a true value. Drop an undelivered response here too.
            drop(reply.send(Ok(response)));
            if published.wait_for(|published| *published).await.is_err()
                && let Err((step, code)) = client.settle(&terminals, id, Cleanup::Kill, false).await
            {
                report_cleanup(step, code);
            }
        }
        result => {
            let settled = client.settle(&terminals, id, cleanup, false).await;
            let receipt = match (result, settled) {
                (Some(Ok(mut value)), Err((step, code))) => {
                    value["cleanup_error"] = json!({"operation":step.label(), "code":code});
                    Ok(value.into())
                }
                (result, settled) => {
                    if let Err((step, code)) = settled {
                        report_cleanup(step, code);
                    }
                    result.unwrap_or(Err("no_active_prompt")).map(Into::into)
                }
            };
            let _ = reply.send(receipt);
        }
    }
}
