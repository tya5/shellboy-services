#[path = "storage/mod.rs"]
mod storage;

#[path = "chat/slack.rs"]
mod slack;
#[path = "chat/state.rs"]
mod state;
#[path = "chat/teams.rs"]
mod teams;

use clap::Parser;
use serde::Deserialize;
use serde_json::{Value, json};
use state::{Entry, Phase, Store};
use std::{
    collections::BTreeMap, io::Read, path::PathBuf, process::Stdio, sync::Mutex, time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{mpsc, oneshot, watch},
};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Parser)]
#[command(
    name = "shellboy-chat",
    version,
    about = "Relay chat mentions through configured Shellboy Threads",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/README.md#slack-mention-bridge\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    #[arg(long)]
    config: PathBuf,
    /// Serve a Teams Bot Connector endpoint instead of Slack Socket Mode.
    #[arg(long)]
    teams: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    core: PathBuf,
    data_dir: PathBuf,
    core_config: PathBuf,
    state_dir: PathBuf,
    app_token_file: PathBuf,
    bot_token_file: PathBuf,
    team: String,
    #[serde(default = "state::default_replay_window_hours")]
    replay_window_hours: u64,
    channels: BTreeMap<String, String>,
}

fn read_file(path: &std::path::Path, limit: u64) -> Result<String> {
    let mut content = String::new();
    std::fs::File::open(path)
        .map_err(|_| "Cannot open input file")?
        .take(limit + 1)
        .read_to_string(&mut content)
        .map_err(|_| "Cannot read input file")?;
    if content.len() as u64 > limit {
        return Err("Input file exceeds limit");
    }
    Ok(content)
}

fn token(path: &std::path::Path, prefix: &str) -> Result<String> {
    let raw = read_file(path, 4096)?;
    let value = raw.trim();
    if !value.starts_with(prefix)
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid Slack credential file");
    }
    Ok(value.into())
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("storage")) {
        return match storage_command() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("shellboy-chat: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let args = Args::parse();
    match run(args).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shellboy-chat: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn storage_command() -> std::io::Result<()> {
    use clap::Subcommand;
    use std::io::Error;
    #[derive(Parser)]
    #[command(name = "shellboy-chat storage")]
    struct Storage {
        #[command(subcommand)]
        command: Action,
    }
    #[derive(Subcommand)]
    enum Action {
        Status {
            #[arg(long)]
            config: PathBuf,
            #[arg(long)]
            teams: bool,
        },
        Remove {
            #[arg(value_parser = ["checkpoints"])]
            group: String,
            #[arg(long)]
            config: PathBuf,
            #[arg(long)]
            teams: bool,
            /// Confirm deletion and reset of the saved replay boundary.
            #[arg(long)]
            confirm: bool,
        },
    }
    let args = Storage::parse_from(
        std::iter::once("shellboy-chat storage".into()).chain(std::env::args_os().skip(2)),
    );
    let (config, teams, remove) = match args.command {
        Action::Status { config, teams } => (config, teams, false),
        Action::Remove {
            config,
            teams,
            confirm: true,
            ..
        } => (config, teams, true),
        Action::Remove { .. } => {
            return Err(Error::other(
                "Pass --confirm to delete the checkpoint and reset the replay boundary",
            ));
        }
    };
    let (dir, stem) = if teams {
        teams::checkpoint(&config).map_err(Error::other)?
    } else {
        let cfg: Config = serde_json::from_str(&read_file(&config, 65536).map_err(Error::other)?)?;
        (cfg.state_dir, "chat".into())
    };
    if remove {
        let result = state::remove_checkpoint(&dir, &stem)?;
        println!("{}", json!({"checkpoints": result}));
        if result.failed() {
            return Err(Error::other(
                "Checkpoint removal incomplete; see per-path result",
            ));
        }
    } else {
        let bytes = state::checkpoint_size(&dir, &stem)?;
        println!(
            "{}",
            json!({"checkpoints": {"bytes": bytes, "removal": "Requires inactivity, a finished checkpoint, and explicit confirmation"}})
        );
    }
    Ok(())
}

async fn run(args: Args) -> Result<()> {
    if args.teams {
        return teams::run(&args.config).await;
    }
    let cfg: Config = serde_json::from_str(&read_file(&args.config, 65536)?)
        .map_err(|_| "Invalid chat config")?;
    if [
        &cfg.core,
        &cfg.data_dir,
        &cfg.core_config,
        &cfg.state_dir,
        &cfg.app_token_file,
        &cfg.bot_token_file,
    ]
    .iter()
    .any(|p| !p.is_absolute())
        || cfg.replay_window_hours < state::MIN_REPLAY_WINDOW_HOURS
        || cfg.channels.is_empty()
        || cfg.channels.len() > 64
        || !slack::id(&cfg.team)
        || cfg
            .channels
            .iter()
            .any(|(channel, thread)| !slack::id(channel) || thread.is_empty() || thread.len() > 256)
    {
        return Err("Configure absolute paths, one Slack team, and 1 to 64 valid channel routes");
    }
    let slack = slack::Slack::new(
        token(&cfg.app_token_file, "xapp-")?,
        token(&cfg.bot_token_file, "xoxb-")?,
    )?;
    let store = Store::open(&cfg.state_dir)?;
    bridge(
        &cfg,
        &slack,
        &Core::new(&cfg.core, &cfg.core_config, &cfg.data_dir),
        store,
    )
    .await
}

trait Owner {
    async fn call(&self, args: &[&str], input: Option<&str>) -> Result<Value>;
}

struct Core<'a> {
    binary: &'a std::path::Path,
    config: &'a std::path::Path,
    data: &'a std::path::Path,
}
impl<'a> Core<'a> {
    fn new(
        binary: &'a std::path::Path,
        config: &'a std::path::Path,
        data: &'a std::path::Path,
    ) -> Self {
        Self {
            binary,
            config,
            data,
        }
    }
}
impl Owner for Core<'_> {
    async fn call(&self, args: &[&str], input: Option<&str>) -> Result<Value> {
        let mut cmd = Command::new(self.binary);
        cmd.arg("--config")
            .arg(self.config)
            .arg("--data-dir")
            .arg(self.data)
            .args(args)
            .env_clear()
            .kill_on_drop(true)
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        for key in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "SYSTEMROOT",
            "TEMP",
            "TMP",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        // A batched wait can return a snapshot for every checkpointed Ask.
        let response_limit = if args.first() == Some(&"wait") {
            8 * 1024 * 1024
        } else {
            1024 * 1024
        };
        let mut child = cmd
            .spawn()
            .map_err(|_| "Cannot start configured Shellboy CLI")?;
        tokio::time::timeout(Duration::from_secs(35), async {
            if let Some(text) = input {
                child.stdin.take().ok_or("Missing CLI stdin")?.write_all(text.as_bytes()).await.map_err(|_| "Cannot write Core CLI stdin")?;
            }
            let mut bytes = Vec::new();
            child.stdout.take().ok_or("Missing CLI stdout")?.take(response_limit + 1).read_to_end(&mut bytes).await.map_err(|_| "Cannot read Core response")?;
            if bytes.len() as u64 > response_limit { return Err("Core response exceeds bridge limit"); }
            let status = child.wait().await.map_err(|_| "Cannot wait for Core CLI")?;
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid Core response")?;
            if let Some(refusal) = shellboy_cgi::core_refusal::protocol_mismatch(&value) {
                eprintln!("shellboy-chat: {refusal}");
            }
            if !status.success() || value["ok"] != true { return Err("Core refused operation; inspect receipt before changing the saved operation ID"); }
            value.get("result").cloned().ok_or("Missing Core result")
        }).await.map_err(|_| "Core CLI deadline expired")?
    }
}

struct Request {
    platform: &'static str,
    key: String,
    created: u64,
    channel: String,
    parent: String,
    text: String,
    current_route: Option<String>,
}

struct Event {
    request: Request,
    ack: oneshot::Sender<()>,
    deadline: Option<tokio::time::Instant>,
}

trait ReplyEdge {
    type Prepared: Send;
    async fn prepare_reply(&self, entry: &Entry, text: &str) -> Result<Self::Prepared>;
    async fn post_reply(&self, prepared: Self::Prepared) -> Result<()>;
}

async fn bridge(
    cfg: &Config,
    slack: &slack::Slack,
    owner: &impl Owner,
    store: Store,
) -> Result<()> {
    let (tx, events) = mpsc::channel(16);
    tokio::try_join!(
        slack.listen(cfg, tx),
        work(events, owner, slack, store, cfg.replay_window_hours)
    )
    .map(|_: ((), ())| ())
}

async fn work(
    mut events: mpsc::Receiver<Event>,
    owner: &impl Owner,
    edge: &impl ReplyEdge,
    store: Store,
    hours: u64,
) -> Result<()> {
    // The store lock covers snapshots and their writes, not Core or transport I/O.
    let store = Mutex::new(store);
    let (admitted, mut changes) = watch::channel(());
    let admissions = async {
        while let Some(Event {
            request,
            mut ack,
            deadline,
        }) = events.recv().await
        {
            let expire = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                _ = ack.closed() => {},
                _ = expire => {},
                result = async { admit(owner, &store, request, state::now()?, hours).await } => {
                    match result {
                        Ok(waiting_added) => {
                            if waiting_added { admitted.send_replace(()); }
                            let _ = ack.send(());
                        }
                        Err(cause) => eprintln!("shellboy-chat: {cause}; mention not acknowledged"),
                    }
                }
            }
        }
        Err("Chat intake ended")
    };
    let deliveries = async {
        loop {
            changes.borrow_and_update();
            let pending = waiting_asks(&store)?;
            if pending.is_empty() {
                changes.changed().await.map_err(|_| "Chat intake ended")?;
                continue;
            }
            let settled = tokio::select! {
                biased;
                result = wait_replies(owner, &pending) => result?,
                // Drop only the observation; do not cancel an in-flight post on admission.
                _ = changes.changed() => continue,
            };
            for (message, node) in settled {
                deliver_reply(
                    owner,
                    edge,
                    &store,
                    &pending[&message],
                    &message,
                    node.as_deref(),
                )
                .await?;
            }
        }
    };
    tokio::select! { result = admissions => result, result = deliveries => result }
}

async fn admit(
    owner: &impl Owner,
    store: &Mutex<Store>,
    request: Request,
    now: u64,
    hours: u64,
) -> Result<bool> {
    let Request {
        platform,
        key,
        created,
        channel,
        parent,
        text,
        current_route,
    } = request;
    let existing = store.lock().expect("chat store").entries.get(&key).cloned();
    let mut entry = if let Some(entry) = existing {
        if !matches!(entry.phase, Phase::Admitting) {
            return Ok(false);
        }
        entry
    } else {
        let Some(thread) = current_route else {
            return Ok(false);
        };
        if !store
            .lock()
            .expect("chat store")
            .allows_new(created, now, hours)
        {
            return Ok(false);
        }
        let status = owner.call(&["status"], None).await?;
        let epoch = field(&status, "operation_epoch")?;
        let entry = Entry {
            created,
            thread,
            operation: format!("{epoch}:{platform}-{key}"),
            channel,
            parent,
            phase: Phase::Admitting,
        };
        store
            .lock()
            .expect("chat store")
            .admit(key.clone(), entry.clone(), now, hours)?;
        entry
    };
    let result = owner
        .call(
            &[
                "--operation-id",
                &entry.operation,
                "message",
                "ask",
                "--thread",
                &entry.thread,
                "--text-stdin",
            ],
            Some(&text),
        )
        .await?;
    entry.phase = Phase::Waiting {
        message: field(&result, "message_id")?.into(),
    };
    store.lock().expect("chat store").set(key, entry)?;
    Ok(true)
}

fn field<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Missing expected response field")
}

fn waiting_asks(store: &Mutex<Store>) -> Result<BTreeMap<String, String>> {
    let store = store.lock().expect("chat store");
    let mut pending = BTreeMap::new();
    for (key, entry) in &store.entries {
        if let Phase::Waiting { message } = &entry.phase
            && pending.insert(message.clone(), key.clone()).is_some()
        {
            return Err("Duplicate Ask ID in chat checkpoint");
        }
    }
    Ok(pending)
}

async fn wait_replies(
    owner: &impl Owner,
    pending: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, Option<String>>> {
    let conditions: Vec<_> = pending
        .keys()
        .map(|message| json!({"type":"reply_received","message_id":message}))
        .collect();
    let result = owner
        .call(
            &["wait", "--conditions-stdin", "--timeout-ms", "30000"],
            Some(&json!(conditions).to_string()),
        )
        .await?;
    let matched = result["matched"]
        .as_array()
        .ok_or("Missing Core wait matches")?;
    match field(&result, "status")? {
        "timeout" if matched.is_empty() => return Ok(BTreeMap::new()),
        "satisfied" if !matched.is_empty() => {}
        _ => return Err("Core reply wait ended without a valid settlement or timeout"),
    }
    let conditions = result["snapshot"]["conditions"]
        .as_array()
        .ok_or("Missing Core wait snapshot")?;
    let mut by_id = BTreeMap::new();
    for condition in conditions {
        let id = field(condition, "message_id")?;
        if condition["type"] != "reply"
            || !pending.contains_key(id)
            || by_id.insert(id, condition).is_some()
        {
            return Err("Unexpected Ask in Core wait snapshot");
        }
    }
    let mut settled = BTreeMap::new();
    for hit in matched {
        let id = field(hit, "message_id")?;
        let condition = by_id
            .get(id)
            .ok_or("Missing matched Ask in Core wait snapshot")?;
        let node = match field(condition, "state")? {
            "ignored" | "cancelled" | "recipient_deleted" => None,
            "replied" => Some(field(condition, "reply_node_id")?.to_owned()),
            _ => return Err("Unexpected Core reply state; nothing posted"),
        };
        if hit["type"] != "reply_received" || settled.insert(id.to_owned(), node).is_some() {
            return Err("Unexpected match in Core reply wait");
        }
    }
    Ok(settled)
}

async fn deliver_reply(
    owner: &impl Owner,
    edge: &impl ReplyEdge,
    store: &Mutex<Store>,
    key: &str,
    message: &str,
    node: Option<&str>,
) -> Result<()> {
    let mut entry = store.lock().expect("chat store").entries[key].clone();
    if let Some(node) = node {
        let text = reply_text(owner, node).await?;
        let prepared = edge.prepare_reply(&entry, &text).await?;
        // Once dispatch may have happened, never resend an uncertain post.
        entry.phase = Phase::Posting {
            message: message.into(),
        };
        store
            .lock()
            .expect("chat store")
            .set(key.into(), entry.clone())?;
        edge.post_reply(prepared).await?;
    }
    entry.phase = Phase::Finished;
    store.lock().expect("chat store").set(key.into(), entry)
}

async fn reply_text(owner: &impl Owner, node: &str) -> Result<String> {
    let mut text = String::new();
    let mut cursor = String::new();
    for _ in 0..32 {
        let mut args = vec!["history", "read", "--node", node, "--limit-bytes", "65536"];
        if !cursor.is_empty() {
            args.extend(["--cursor", &cursor]);
        }
        let page = owner.call(&args, None).await?;
        text.push_str(field(&page, "text")?);
        if page["next_cursor"].is_null() {
            return Ok(text);
        }
        let next = field(&page, "next_cursor")?;
        if cursor == next {
            return Err("Core reply cursor did not advance; nothing posted");
        }
        cursor = next.into();
    }
    Err("Reply exceeds the bridge read limit; nothing posted")
}

#[cfg(test)]
#[path = "chat/tests.rs"]
mod tests;
