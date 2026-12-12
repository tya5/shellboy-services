//! One invocation of a locally configured team route.
#[path = "team/directory_wire.rs"]
mod directory_wire;
#[path = "team/exec_bridge.rs"]
mod exec_bridge;
#[path = "team/exec_route.rs"]
mod exec_route;
#[path = "storage/mod.rs"]
mod storage;
use directory_wire::Request as DirectoryRequest;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use directory_wire::{Admission, Check, Submission};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

const FRAME: usize = 65_536;
const STORAGE: &[&str] = &[
    "logical_live_bytes",
    "reclaimable_bytes",
    "db_bytes",
    "wal_bytes",
    "managed_bytes",
    "log_bytes",
    "filesystem_free_bytes",
    "warning_bytes",
    "limit_bytes",
];
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
struct Config {
    shellboy: PathBuf,
    data_dir: PathBuf,
    #[serde(default)]
    transport: Vec<String>,
    #[serde(default)]
    service_threads: Vec<String>,
    thread: Option<String>,
    route: Option<String>,
    recipient: Option<String>,
    state_dir: Option<PathBuf>,
    directory_socket: Option<PathBuf>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    submission_lock_dir: Option<PathBuf>,
    request_bytes: Option<usize>,
    answer_bytes: Option<usize>,
}

impl Config {
    fn bound(n: Option<usize>) -> Result<usize> {
        n.filter(|n| (1..=8192).contains(n))
            .ok_or("route byte bounds must be integers from 1 to 8192")
    }
    fn named_recipient(&self) -> Result<&str> {
        self.recipient
            .as_deref()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 256
                    && *s != "human"
                    && *s != "bridge-"
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            .ok_or("configure a dedicated lowercase recipient, never human")
    }
    fn bridge_recipient(&self) -> Result<&str> {
        self.named_recipient()
            .ok()
            .filter(|s| s.starts_with("bridge-"))
            .ok_or("use a dedicated bridge-* recipient, never human")
    }
    fn thread(&self) -> Result<&str> {
        exact(self.thread.as_deref()).ok_or("configure an exact destination Thread ID")
    }
    fn route(&self) -> Result<&str> {
        self.route
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
            .ok_or("invalid route label")
    }
}

fn exact(s: Option<&str>) -> Option<&str> {
    s.filter(|s| {
        s.len() == 36
            && s.bytes().enumerate().all(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
                }
            })
    })
}

async fn exchange(cmd: Command, input: &[u8], max: usize) -> Result<Vec<u8>> {
    let (success, output) = command_output(cmd, input, max).await?;
    success
        .then_some(output)
        .ok_or("command did not confirm the exchange")
}

async fn command_output(mut cmd: Command, input: &[u8], max: usize) -> Result<(bool, Vec<u8>)> {
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("SHELLBOY_") {
            cmd.env_remove(key);
        }
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "command unavailable")?;
    let mut stdin = child.stdin.take().ok_or("missing command input")?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("missing command output")?
        .take(max as u64 + 1);
    let mut output = Vec::new();
    let status = timeout(Duration::from_secs(20), async {
        let write = async {
            stdin.write_all(input).await?;
            drop(stdin);
            Ok::<_, io::Error>(())
        };
        tokio::try_join!(write, stdout.read_to_end(&mut output))?;
        if output.len() > max {
            return Err(io::Error::other("command output over bound"));
        }
        child.wait().await
    })
    .await
    .map_err(|_| "command timed out")?
    .map_err(|_| "command exchange failed")?;
    Ok((status.success(), output))
}

fn decode(data: &[u8]) -> Result<Value> {
    let value: Value = serde_json::from_slice(data).map_err(|_| "invalid command response")?;
    value
        .is_object()
        .then_some(value)
        .ok_or("invalid command response")
}

fn encode(value: &Value) -> Result<Vec<u8>> {
    let data = serde_json::to_vec(value).map_err(|_| "invalid transport frame")?;
    if data.len() > FRAME {
        return Err("transport frame too large");
    }
    Ok(data)
}

async fn cli(c: &Config, args: &[&str], text: &str, op: Option<&str>) -> Result<Value> {
    cli_exchange(core_command(c, args, op), text).await
}

fn core_command(c: &Config, args: &[&str], op: Option<&str>) -> Command {
    let mut cmd = Command::new(&c.shellboy);
    cmd.arg("--data-dir").arg(&c.data_dir);
    if let Some(op) = op {
        cmd.args(["--operation-id", op]);
    }
    cmd.args(args);
    cmd
}

async fn cli_exchange(cmd: Command, text: &str) -> Result<Value> {
    let (success, bytes) = command_output(cmd, text.as_bytes(), 8 * FRAME).await?;
    let value = decode(&bytes)?;
    if let Some(refusal) = shellboy_cgi::core_refusal::protocol_mismatch(&value) {
        eprintln!("shellboy-team: {refusal}");
    }
    if !success || value["ok"] != true {
        return Err("local owner did not confirm operation");
    }
    Ok(value)
}

async fn remote(c: &Config, request: Value) -> Result<Value> {
    let (program, args) = c.transport.split_first().ok_or("transport argv is empty")?;
    let mut cmd = Command::new(program);
    cmd.args(args);
    let response = decode(&exchange(cmd, &encode(&request)?, FRAME).await?)?;
    match response["blocked"].as_str() {
        Some("saved message exceeds the route byte bound") => {
            Err("saved answer exceeds the route byte bound")
        }
        Some("remote duty closed without an answer") => Err("remote duty closed without an answer"),
        Some("directory_unavailable") => Err("directory_unavailable"),
        Some("rejected-no-edge") => Err("rejected-no-edge"),
        Some("rejected-inactive") => Err("rejected-inactive"),
        Some("too-large") => Err("too-large"),
        Some("unsupported_platform") => Err("unsupported_platform"),
        Some(_) => Err("receiver could not confirm the exchange"),
        None => Ok(response),
    }
}

fn valid_health_version(version: &str) -> bool {
    version.len() <= 64
        && version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
}

#[derive(Debug, Deserialize, PartialEq, serde::Serialize)]
struct HealthVersion<'a> {
    version: &'a str,
    protocol: u32,
}

fn parse_core_version(line: &[u8]) -> Option<HealthVersion<'_>> {
    let line = std::str::from_utf8(line)
        .ok()?
        .trim_end_matches(['\r', '\n']);
    let (version, protocol) = line
        .strip_prefix("shellboy ")?
        .strip_suffix(')')?
        .split_once(" (protocol ")?;
    if !valid_health_version(version)
        || protocol.is_empty()
        || !protocol.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(HealthVersion {
        version,
        protocol: protocol.parse().ok()?,
    })
}

async fn collect(c: &Config) -> Result<Value> {
    cli(c, &["status", "--limit", "1"], "", None).await?;
    let storage = cli(c, &["storage", "status"], "", None).await?;
    let mut facts = serde_json::Map::new();
    for key in STORAGE {
        if let Some(v) = storage["result"][key].as_u64() {
            facts.insert((*key).into(), json!(v));
        }
    }
    let mut failures = Vec::new();
    for t in &c.service_threads {
        let t = exact(Some(t)).ok_or("configure exact service Thread IDs")?;
        let services = cli(c, &["service", "list", "--thread", t], "", None).await?;
        for row in services["result"]["items"]
            .as_array()
            .ok_or("invalid service list")?
        {
            let state = &row["latest"]["state"];
            if row["enabled"] == false && matches!(state.as_str(), Some("failed" | "exited")) {
                failures.push(json!({"service": row["schedule_id"], "state": state}));
            }
        }
    }
    let mut cmd = Command::new(&c.shellboy);
    cmd.arg("--version");
    let version = exchange(cmd, b"", 128).await?;
    let version = parse_core_version(&version).ok_or("invalid local version")?;
    #[derive(serde::Serialize)]
    struct Report<'a> {
        kind: &'static str,
        #[serde(flatten)]
        core: HealthVersion<'a>,
        storage: serde_json::Map<String, Value>,
        service_failures: Vec<Value>,
    }
    Ok(json!(Report {
        kind: "health",
        core: version,
        storage: facts,
        service_failures: failures
    }))
}

fn fields(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key)))
}

fn valid_health_facts(m: &Value) -> bool {
    HealthVersion::deserialize(m).is_ok_and(|facts| valid_health_version(facts.version))
}

async fn receive_health(c: &Config, m: Value) -> Result<Value> {
    if !fields(
        &m,
        &["kind", "version", "protocol", "storage", "service_failures"],
    ) || m["kind"] != "health"
        || !valid_health_facts(&m)
        || !m["storage"].as_object().is_some_and(|s| {
            s.iter()
                .all(|(k, v)| STORAGE.contains(&k.as_str()) && v.as_u64().is_some())
        })
        || !m["service_failures"].as_array().is_some_and(|a| {
            a.len() <= 64
                && a.iter().all(|f| {
                    fields(f, &["service", "state"])
                        && exact(f["service"].as_str()).is_some()
                        && matches!(f["state"].as_str(), Some("failed" | "exited"))
                })
        })
    {
        return Err("invalid health report");
    }
    let text = format!("Owner health from {}\n{m}", c.route()?);
    cli(
        c,
        &["message", "send", "--thread", c.thread()?, "--text-stdin"],
        &text,
        None,
    )
    .await?;
    Ok(json!({"accepted":true}))
}

async fn body(c: &Config, node: &str, bound: usize) -> Result<String> {
    let cap = bound.to_string();
    let page = cli(
        c,
        &["history", "read", "--node", node, "--limit-bytes", &cap],
        "",
        None,
    )
    .await?;
    let page = &page["result"];
    let text = page["text"]
        .as_str()
        .ok_or("saved message body unavailable")?;
    if !page["next_cursor"].is_null() || !page["next_offset"].is_null() || text.len() > bound {
        return Err("saved message exceeds the route byte bound");
    }
    Ok(text.into())
}

fn save_new(path: &Path, value: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "cannot create handoff record")?;
    file.write_all(value.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|_| "cannot persist handoff record")
}

async fn receive_ask(c: &Config, m: Value) -> Result<Value> {
    let key = exact(m["ask"].as_str()).ok_or("invalid exchange ID")?;
    let submitting = match m["kind"].as_str() {
        Some("ask") if fields(&m, &["kind", "ask", "text"]) => true,
        Some("observe") if fields(&m, &["kind", "ask"]) => false,
        _ => return Err("invalid bridge request"),
    };
    if c.directory_socket.is_some() {
        directory_wire::live_platform()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let socket = c
                .directory_socket
                .as_deref()
                .ok_or("directory_unavailable")?;
            let text = if submitting {
                Some(m["text"].as_str().ok_or("invalid bridge request")?)
            } else {
                None
            };
            return receive_directory_ask(c, socket, key, text).await;
        }
    }
    let state = c
        .state_dir
        .as_ref()
        .ok_or("missing private route state directory")?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("lock"))
        .map_err(|_| "cannot open handoff lock")?;
    lock.try_lock()
        .map_err(|_| "handoff state is busy or unavailable")?;
    let intent = state.join(format!("{key}.op"));
    let mapped = state.join(format!("{key}.message"));
    let op = match fs::read_to_string(&intent) {
        Ok(op) => op,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !submitting => {
            if mapped
                .try_exists()
                .map_err(|_| "cannot inspect handoff mapping")?
            {
                return Err("handoff intent is missing");
            }
            return Ok(json!({"state":"absent"}));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if mapped
                .try_exists()
                .map_err(|_| "cannot inspect handoff mapping")?
            {
                return Err("handoff intent is missing");
            }
            let text = m["text"]
                .as_str()
                .filter(|s| s.len() <= c.request_bytes.unwrap_or_default())
                .ok_or("request exceeds the route byte bound")?;
            // A read supplies a fresh same-instance operation ID. No mutation occurs before recording it.
            let observed = cli(c, &["status", "--limit", "1"], "", None).await?;
            let op = observed["operation_id"]
                .as_str()
                .ok_or("owner operation ID unavailable")?;
            save_new(&intent, op)?;
            let accepted = cli(
                c,
                &[
                    "message",
                    "ask",
                    "--thread",
                    c.thread()?,
                    "--sender-label",
                    c.route()?,
                    "--text-stdin",
                ],
                text,
                Some(op),
            )
            .await?;
            let id =
                exact(accepted["result"]["message_id"].as_str()).ok_or("missing admission ID")?;
            save_new(&mapped, id)?;
            op.into()
        }
        Err(_) => return Err("cannot read handoff intent"),
    };
    let id = match fs::read_to_string(&mapped) {
        Ok(id) if exact(Some(&id)).is_some() => id,
        Ok(_) => return Err("incomplete handoff mapping; reconcile the original receipt"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let receipt = cli(c, &["operation", "get", "--operation", &op], "", None).await?;
            let receipt = &receipt["result"];
            let id = exact(receipt["outcome"]["result"]["message_id"].as_str())
                .filter(|_| {
                    receipt["result_uncertain"] != true && receipt["result_expired"] != true
                })
                .ok_or("remote admission is unresolved; reconcile the original receipt")?;
            save_new(&mapped, id)?;
            id.into()
        }
        Err(_) => return Err("cannot read handoff mapping"),
    };
    read_reply(c, &id, Config::bound(c.answer_bytes)?).await
}

async fn read_reply(c: &Config, id: &str, bound: usize) -> Result<Value> {
    let detail = cli(c, &["message", "get", "--message", id], "", None).await?;
    let reply = &detail["result"]["reply"];
    match reply["state"].as_str() {
        Some("replied") => {
            let node = exact(reply["node_id"].as_str()).ok_or("missing reply node")?;
            Ok(json!({"state":"replied", "text":body(c, node, bound).await?}))
        }
        Some("pending" | "awaiting_own_ask") => Ok(json!({"state":"pending"})),
        _ => Err("remote duty closed without an answer"),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
enum Receipt {
    Admitted(String),
    Absent,
    Unknown,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn receipt(c: &Config, operation: &str) -> Receipt {
    let mut cmd = Command::new(&c.shellboy);
    cmd.arg("--data-dir")
        .arg(&c.data_dir)
        .args(["operation", "get", "--operation", operation]);
    let Ok((success, bytes)) = command_output(cmd, b"", 8 * FRAME).await else {
        return Receipt::Unknown;
    };
    let Ok(value) = decode(&bytes) else {
        return Receipt::Unknown;
    };
    if let Some(refusal) = shellboy_cgi::core_refusal::protocol_mismatch(&value) {
        eprintln!("shellboy-team: {refusal}");
    }
    let result = &value["result"];
    if success
        && value["ok"] == true
        && result["operation_id"] == operation
        && result["result_expired"] == false
        && result["result_uncertain"] == false
        && let Some(id) = exact(result["outcome"]["result"]["message_id"].as_str())
    {
        return Receipt::Admitted(id.into());
    }
    if value["ok"] == false
        && value["error"]["code"] == "operation_not_found"
        && operation.split_once(':').is_some_and(|(saved, _)| {
            value["operation_id"]
                .as_str()
                .and_then(|id| id.split_once(':'))
                .is_some_and(|(epoch, _)| epoch == saved)
        })
    {
        return Receipt::Absent;
    }
    Receipt::Unknown
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn saved_reply(c: &Config, admission: Admission) -> Result<Value> {
    let message = exact(admission.message.as_deref()).ok_or("directory_unavailable")?;
    read_reply(c, message, Config::bound(Some(admission.answer_bytes))?).await
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn confirm(
    c: &Config,
    socket: &Path,
    key: &str,
    operation: String,
    message: String,
) -> Result<Value> {
    let confirmed = directory_wire::call(
        socket,
        DirectoryRequest::Confirm {
            key: key.into(),
            operation,
            message,
        },
    )
    .await?;
    match confirmed {
        Check::Confirmed { admission } => saved_reply(c, admission).await,
        _ => Err("directory_unavailable"),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn lock_submission(c: &Config, key: &str) -> Result<Option<fs::File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = c
        .submission_lock_dir
        .as_deref()
        .filter(|path| path.is_absolute())
        .ok_or("invalid_directory_input")?;
    let meta = fs::symlink_metadata(path).map_err(|_| "directory_unavailable")?;
    if !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || meta.uid() != unsafe { libc::geteuid() }
        || c.state_dir.is_some()
    {
        return Err("invalid_directory_input");
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.join(key))
        .map_err(|_| "directory_unavailable")?;
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.nlink() == 1)
    {
        return Err("directory_unavailable");
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(_)) => Err("directory_unavailable"),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn receive_directory_ask(
    c: &Config,
    socket: &Path,
    key: &str,
    text: Option<&str>,
) -> Result<Value> {
    let pending = || Ok(json!({"state":"pending"}));
    // Keep this descriptor across receipt recovery, policy admission, and Core submission.
    let Some(submission_lock) = lock_submission(c, key)? else {
        return pending();
    };
    let state = directory_wire::call(socket, DirectoryRequest::Lookup { key: key.into() }).await?;
    let saved_operation = match state {
        Check::Confirmed { admission } => return saved_reply(c, admission).await,
        Check::Prepared { admission } => match receipt(c, &admission.operation).await {
            Receipt::Admitted(message) => {
                return confirm(c, socket, key, admission.operation, message).await;
            }
            Receipt::Unknown => return pending(),
            Receipt::Absent => Some(admission.operation),
        },
        Check::Absent => None,
    };
    let submission =
        if let Some(text) = text {
            let epoch=match &saved_operation {
            Some(op)=>op.split_once(':').ok_or("directory_unavailable")?.0.to_owned(),
            None=>cli(c, &["status","--limit","1"], "", None).await?["result"]["operation_epoch"]
                .as_str().ok_or("owner operation epoch unavailable")?.to_owned(),
        };
            Some(Submission {
                epoch,
                saved_operation,
                bytes: text.len(),
                request_limit: Config::bound(c.request_bytes)?,
                answer_limit: Config::bound(c.answer_bytes)?,
            })
        } else {
            None
        };
    let checked = directory_wire::call(
        socket,
        DirectoryRequest::Check {
            key: key.into(),
            submission,
        },
    )
    .await?;
    match checked {
        Check::Absent => Ok(json!({"state":"absent"})),
        Check::Confirmed { admission } => saved_reply(c, admission).await,
        Check::Prepared { admission } => {
            let text = text.ok_or("directory_unavailable")?;
            use std::os::fd::AsRawFd;
            let mut cmd = core_command(
                c,
                &[
                    "message",
                    "ask",
                    "--thread",
                    c.thread()?,
                    "--sender-label",
                    c.route()?,
                    "--text-stdin",
                ],
                Some(&admission.operation),
            );
            let lock_fd = submission_lock.as_raw_fd();
            // If the receiver dies first, its still-running Core CLI owns the same lock.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::fcntl(lock_fd, libc::F_SETFD, 0) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let result = cli_exchange(cmd, text).await;
            if result.is_err() {
                return pending();
            }
            match receipt(c, &admission.operation).await {
                Receipt::Admitted(message) => {
                    confirm(c, socket, key, admission.operation, message).await
                }
                Receipt::Unknown | Receipt::Absent => pending(),
            }
        }
    }
}

async fn relay_ask(c: &Config, ask: &str) -> Result<()> {
    let mut result = remote(c, json!({"kind":"observe", "ask":ask})).await?;
    if result == json!({"state":"absent"}) {
        let text = body(c, ask, Config::bound(c.request_bytes)?).await?;
        result = remote(c, json!({"kind":"ask", "ask":ask, "text":text})).await?;
    }
    match result["state"].as_str() {
        Some("replied") => {
            let cap = Config::bound(c.answer_bytes)?;
            let text = result["text"]
                .as_str()
                .filter(|s| s.len() <= cap)
                .ok_or("saved answer exceeds the route byte bound")?;
            cli(
                c,
                &["message", "reply", "--message", ask, "--text-stdin"],
                text,
                None,
            )
            .await?;
        }
        Some("pending") => (),
        _ => return Err("unexpected bridge response"),
    }
    Ok(())
}

async fn bridge(c: &Config) -> Result<()> {
    let name = c.named_recipient()?;
    let mut cursor = None::<String>;
    let mut blocked = false;
    loop {
        let mut args = vec!["message", "list", "--awaiting", "--to", name];
        if let Some(cursor) = cursor.as_deref() {
            args.extend(["--cursor", cursor]);
        }
        let page = cli(c, &args, "", None).await?;
        let page = &page["result"];
        for item in page["items"].as_array().ok_or("invalid pending list")? {
            let ask = exact(item["message_id"].as_str()).ok_or("invalid local ask ID")?;
            if let Err(e) = relay_ask(c, ask).await {
                eprintln!("{ask}: {e}");
                blocked = true;
            }
        }
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    if blocked {
        Err("one or more bridge exchanges need attention")
    } else {
        Ok(())
    }
}

const USAGE: &str = "Usage: shellboy-team MODE CONFIG

CONFIG is a JSON file. All modes require absolute shellboy and data_dir paths.

  report CONFIG           Sender: transport argv and optional service_threads.
  receive-health CONFIG   Receiver: admin thread and sender route label.
  bridge CONFIG           Sender: dedicated recipient, transport argv, and byte bounds.
  exec-bridge SOCKET      Admin: run the committed, fixed container binding.
  receive-ask CONFIG      Receiver: destination thread, sender route label,
                          directory_socket with submission_lock_dir (or standalone state_dir),
                          and byte bounds.
  storage status         Size of specified configured Team state locations.
  reach --socket PATH [--incoming]  Live directory discovery (JSON).

Byte bounds are request_bytes and answer_bytes (1 through 8192).

Docs: https://github.com/tya5/shellboy-services/blob/main/docs/team-reporting.md
Bridge guide: https://github.com/tya5/shellboy-services/blob/main/docs/team-bridge.md
Repository: https://github.com/tya5/shellboy-services
";

async fn run() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let mode = args.next();
    if mode.as_deref() == Some(std::ffi::OsStr::new("--version")) && args.peek().is_none() {
        println!("shellboy-team {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if mode.is_none()
        || (matches!(
            mode.as_deref().and_then(|s| s.to_str()),
            Some("--help" | "-h")
        ) && args.peek().is_none())
    {
        print!("{USAGE}");
        return Ok(());
    }
    let mode = mode.expect("mode checked above");
    if mode == "storage" {
        use clap::Parser;
        #[derive(Parser)]
        #[command(name = "shellboy-team storage")]
        struct Storage {
            #[arg(value_parser = ["status"])]
            action: String,
            #[arg(long)]
            state_dir: Option<PathBuf>,
            #[arg(long)]
            submission_lock_dir: Option<PathBuf>,
            #[arg(long)]
            database: Option<PathBuf>,
        }
        let args = Storage::parse_from(std::iter::once("shellboy-team storage".into()).chain(args));
        if args.state_dir.is_none() && args.submission_lock_dir.is_none() && args.database.is_none()
        {
            return Err("Specify at least one configured Team storage location");
        }
        let mut sizes = serde_json::Map::new();
        if let Some(path) = args.state_dir {
            let bytes = storage::sum_directory(&path, |name| {
                name.rsplit_once('.').is_some_and(|(id, ext)| {
                    exact(Some(id)).is_some() && matches!(ext, "op" | "message")
                })
            })
            .map_err(|_| "Cannot measure Team storage")?;
            sizes.insert("handoff_records".into(), json!(bytes));
        }
        if let Some(path) = args.submission_lock_dir {
            let bytes = storage::sum_directory(&path, |name| exact(Some(name)).is_some())
                .map_err(|_| "Cannot measure Team submission locks")?;
            sizes.insert("submission_locks".into(), json!(bytes));
        }
        if let Some(path) = args.database {
            let bytes = storage::file_size(&path)
                .map_err(|_| "Cannot measure Team database")?
                .unwrap_or(0)
                .saturating_add(
                    storage::file_size(&storage::append(&path, "-journal"))
                        .map_err(|_| "Cannot measure Team journal")?
                        .unwrap_or(0),
                );
            sizes.insert("directory_database".into(), json!(bytes));
        }
        println!(
            "{}",
            json!({"team_state": {"bytes_by_group": sizes, "removable": false, "reason": "No whole-Team inactivity proof"}})
        );
        return Ok(());
    }
    if mode == "reach" {
        directory_wire::live_platform()?;
        if args.next().as_deref() != Some(std::ffi::OsStr::new("--socket")) {
            return Err("expected reach --socket PATH [--incoming]");
        }
        let socket = args.next().ok_or("missing directory socket")?;
        let incoming = match args.next().as_deref() {
            None => false,
            Some(arg) if arg == "--incoming" && args.next().is_none() => true,
            _ => return Err("expected reach --socket PATH [--incoming]"),
        };
        let reach: Value =
            directory_wire::call(Path::new(&socket), DirectoryRequest::Reach { incoming }).await?;
        println!("{reach}");
        return Ok(());
    }
    if mode == "exec-bridge" || mode == "exec-sender" || mode == "receive-exec-ask" {
        directory_wire::live_platform()?;
    }
    let path = args.next().ok_or("missing route config")?;
    if args.next().is_some() {
        return Err("unexpected command arguments");
    }
    if mode == "exec-bridge" {
        return exec_bridge::run(Path::new(&path)).await;
    }
    let c: Config =
        serde_json::from_slice(&fs::read(path).map_err(|_| "cannot read route config")?)
            .map_err(|_| "invalid route config")?;
    if !c.shellboy.is_absolute() || !c.data_dir.is_absolute() {
        return Err("CLI and owner data paths must be absolute");
    }
    let mode = mode.to_str().ok_or("invalid mode")?;
    if matches!(
        mode,
        "bridge" | "receive-ask" | "receive-exec-ask" | "exec-sender"
    ) {
        Config::bound(c.request_bytes)?;
        Config::bound(c.answer_bytes)?;
    }
    match mode {
        "report" if remote(&c, collect(&c).await?).await? == json!({"accepted":true}) => Ok(()),
        "report" => Err("health report was not accepted"),
        "bridge" => bridge(&c).await,
        "receive-health" | "receive-ask" | "receive-exec-ask" | "exec-sender" => {
            let mut input = Vec::new();
            io::stdin()
                .take(FRAME as u64 + 1)
                .read_to_end(&mut input)
                .map_err(|_| "cannot read request")?;
            let result = match decode(&input) {
                _ if input.len() > FRAME => Err("transport frame too large"),
                Ok(body) if mode == "exec-sender" => exec_bridge::sender(&c, body).await,
                Ok(_) if mode == "receive-exec-ask" && c.directory_socket.is_none() => {
                    Err("directory_unavailable")
                }
                Ok(body) if matches!(mode, "receive-ask" | "receive-exec-ask") => {
                    receive_ask(&c, body).await
                }
                Ok(body) => receive_health(&c, body).await,
                Err(e) => Err(e),
            };
            let response = result.unwrap_or_else(|e| json!({"blocked":e}));
            io::stdout()
                .write_all(&encode(&response)?)
                .map_err(|_| "cannot write response")
        }
        _ => Err("unknown mode"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_alias_does_not_extend_directory_sender_names() {
        let config = |name| -> Config {
            serde_json::from_value(
                json!({"shellboy":"/core", "data_dir":"/data", "recipient":name}),
            )
            .unwrap()
        };
        assert_eq!(config("mini").named_recipient(), Ok("mini"));
        assert!(config("mini").bridge_recipient().is_err());
        assert_eq!(config("bridge-b").bridge_recipient(), Ok("bridge-b"));
        for name in ["human", "", "bridge-", "MINI", "mini@host", "mini/other"] {
            assert!(config(name).named_recipient().is_err(), "{name}");
        }
        assert!(config(&"x".repeat(257)).named_recipient().is_err());
    }

    #[test]
    fn core_version_line_yields_separate_health_facts() {
        assert_eq!(
            parse_core_version(b"shellboy 0.24.0 (protocol 95)\n"),
            Some(HealthVersion {
                version: "0.24.0",
                protocol: 95
            })
        );
        assert_eq!(
            parse_core_version(b"shellboy 1.2.3-rc.1+build (protocol 101)\r\n"),
            Some(HealthVersion {
                version: "1.2.3-rc.1+build",
                protocol: 101
            })
        );
        assert!(!valid_health_version("shellboy 0.24.0 (protocol 95)"));
    }

    #[test]
    fn health_facts_round_trip_and_reject_protocol_outside_core_range() {
        let facts = parse_core_version(b"shellboy 0.24.0 (protocol 95)\n").unwrap();
        let encoded = json!(facts);
        assert_eq!(encoded, json!({"version":"0.24.0", "protocol":95}));
        assert!(valid_health_facts(&encoded));
        assert!(!valid_health_facts(
            &json!({"version":"0.24.0", "protocol":4294967296_u64})
        ));
    }

    #[test]
    fn rejects_malformed_core_version_lines() {
        for line in [
            "shellboy 0.24.0",
            "shellboy 0.24.0 (protocol +95)",
            "shellboy 0.24.0 (protocol 4294967296)",
            "shellboy 0.24.0 (protocol 95) extra",
            "shellboy 0.24.0 (protocol 95)\nextra",
            "shellboy 0.24.0 bad (protocol 95)",
        ] {
            assert_eq!(parse_core_version(line.as_bytes()), None, "{line}");
        }
    }
}
