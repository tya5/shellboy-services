//! One invocation of a locally configured team route.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shellboy_cgi::team_directory::{Receiver, View};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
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
    request_bytes: Option<usize>,
    answer_bytes: Option<usize>,
    directory: Option<Receiver>,
}

impl Config {
    fn bound(n: Option<usize>) -> Result<usize> {
        n.filter(|n| (1..=8192).contains(n))
            .ok_or("route byte bounds must be integers from 1 to 8192")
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
    let mut cmd = Command::new(&c.shellboy);
    cmd.arg("--data-dir").arg(&c.data_dir);
    if let Some(op) = op {
        cmd.args(["--operation-id", op]);
    }
    cmd.args(args);
    let value = decode(&exchange(cmd, text.as_bytes(), 8 * FRAME).await?)?;
    if value["ok"] != true {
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
        Some("rejected-no-edge") => Err("rejected-no-edge"),
        Some("rejected-inactive") => Err("rejected-inactive"),
        Some(_) => Err("receiver could not confirm the exchange"),
        None => Ok(response),
    }
}

async fn collect(c: &Config) -> Result<Value> {
    let status = cli(c, &["status", "--limit", "1"], "", None).await?;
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
    let version = std::str::from_utf8(&version)
        .map_err(|_| "invalid local version")?
        .trim();
    Ok(
        json!({"kind":"health", "version":version, "protocol":status["protocol_version"],
             "storage":facts, "service_failures":failures}),
    )
}

fn fields(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key)))
}

async fn receive_health(c: &Config, m: Value) -> Result<Value> {
    let valid_version = m["version"]
        .as_str()
        .and_then(|s| s.strip_prefix("shellboy "))
        .is_some_and(|s| {
            s.len() <= 64
                && s.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
        });
    if !fields(
        &m,
        &["kind", "version", "protocol", "storage", "service_failures"],
    ) || m["kind"] != "health"
        || !valid_version
        || m["protocol"].as_u64().is_none()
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
    let text = submitting
        .then(|| m["text"].as_str().ok_or("invalid bridge request"))
        .transpose()?;
    match &c.directory {
        Some(route) => directory_ask(c, route, key, text).await,
        None => exchange_ask(c, key, text).await,
    }
}

fn new_admission(c: &Config, key: &str, bytes: usize) -> Result<usize> {
    let mut request_bytes = Config::bound(c.request_bytes)?;
    let mut answer_bytes = Config::bound(c.answer_bytes)?;
    if let Some(route) = &c.directory {
        match route.authorize() {
            Ok(bounds) => {
                request_bytes = request_bytes.min(bounds.request_bytes);
                answer_bytes = answer_bytes.min(bounds.answer_bytes);
            }
            Err(reason) => {
                let outcome = match reason {
                    "rejected-no-edge" | "rejected-inactive" => reason,
                    _ => "failed",
                };
                append_activity(route, key, bytes, outcome)?;
                return Err(reason);
            }
        }
    }
    if bytes > request_bytes {
        if let Some(route) = &c.directory {
            append_activity(route, key, bytes, "too-large")?;
        }
        return Err("request exceeds the route byte bound");
    }
    Ok(answer_bytes)
}

fn open_activity(path: &Path) -> Result<fs::File> {
    if !path.is_absolute() {
        return Err("activity path must be absolute");
    }
    let mut options = OpenOptions::new();
    options.create(true);
    // Windows append-only handles cannot take the whole-file lock.
    #[cfg(windows)]
    options.write(true).truncate(false);
    #[cfg(not(windows))]
    options.append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| "cannot open activity log")?;
    let meta = file.metadata().map_err(|_| "cannot inspect activity log")?;
    if !meta.is_file() {
        return Err("activity log must be a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err("activity log must be private");
        }
    }
    Ok(file)
}

#[derive(Deserialize, Serialize)]
struct Activity {
    time: u64,
    request_id: String,
    from: String,
    to: String,
    relation: String,
    bytes: usize,
    outcome: String,
}

fn export_activity(path: &Path) -> Result<()> {
    let file = fs::File::open(path).map_err(|_| "cannot open activity export input")?;
    if !file
        .metadata()
        .map_err(|_| "cannot inspect activity export input")?
        .is_file()
    {
        return Err("activity export input must be a regular file");
    }
    let mut rows = BTreeMap::<String, Activity>::new();
    let mut skipped = 0;
    for line in BufReader::new(file).split(b'\n') {
        let line = line.map_err(|_| "cannot read activity export input")?;
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Activity>(&line) else {
            skipped += 1;
            continue;
        };
        if exact(Some(&row.request_id)).is_none() {
            skipped += 1;
            continue;
        }
        match rows.entry(row.request_id.clone()) {
            std::collections::btree_map::Entry::Occupied(mut previous) => {
                if previous.get().outcome != "accepted" {
                    previous.insert(row);
                }
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(row);
            }
        }
    }
    if skipped > 0 {
        eprintln!("Skipped malformed activity rows: {skipped}");
    }
    let mut output = io::stdout().lock();
    for row in rows.into_values() {
        serde_json::to_writer(&mut output, &row).map_err(|_| "cannot write activity export")?;
        output
            .write_all(b"\n")
            .map_err(|_| "cannot write activity export")?;
    }
    output.flush().map_err(|_| "cannot write activity export")
}

fn append_activity(route: &Receiver, request_id: &str, bytes: usize, outcome: &str) -> Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "activity clock unavailable")?
        .as_millis() as u64;
    let from = format!("{}/{}", route.team, route.from);
    let to = format!("{}/{}", route.team, route.to);
    // Isolate any unterminated tail without reading or rewriting history.
    let mut row = vec![b'\n'];
    serde_json::to_writer(
        &mut row,
        &Activity {
            time,
            request_id: request_id.into(),
            from,
            to,
            relation: "ask".into(),
            bytes,
            outcome: outcome.into(),
        },
    )
    .map_err(|_| "cannot encode activity row")?;
    row.push(b'\n');
    let mut file = open_activity(&route.activity)?;
    file.lock().map_err(|_| "cannot lock activity log")?;
    #[cfg(windows)]
    {
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::End(0))
            .map_err(|_| "cannot locate activity log end")?;
    }
    file.write_all(&row)
        .map_err(|_| "cannot append activity record")?;
    file.sync_data().map_err(|_| "cannot sync activity record")
}

#[derive(Deserialize, Serialize)]
struct Admission {
    operation: String,
    bytes: usize,
    answer_bytes: usize,
    confirmed: Option<String>,
}

type RouteAdmissions = BTreeMap<String, Admission>;

fn save_admissions(path: &Path, admissions: &RouteAdmissions) -> Result<()> {
    let dir = path.parent().ok_or("missing route state directory")?;
    let mut temp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "cannot prepare route admission state")?;
    serde_json::to_writer(&mut temp, admissions)
        .map_err(|_| "cannot write route admission state")?;
    temp.as_file()
        .sync_all()
        .map_err(|_| "cannot sync route admission state")?;
    temp.persist(path)
        .map_err(|_| "cannot publish route admission state")?;
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|_| "cannot sync route state directory")?;
    Ok(())
}

async fn exact_receipt(c: &Config, op: &str) -> Result<Option<String>> {
    let mut cmd = Command::new(&c.shellboy);
    cmd.arg("--data-dir")
        .arg(&c.data_dir)
        .args(["operation", "get", "--operation", op]);
    let (success, output) = command_output(cmd, b"", 8 * FRAME).await?;
    let value = decode(&output)?;
    let receipt = &value["result"];
    if success
        && value["ok"] == true
        && receipt["operation_id"] == op
        && receipt["result_uncertain"] == false
        && receipt["result_expired"] == false
        && let Some(id) = exact(receipt["outcome"]["result"]["message_id"].as_str())
    {
        return Ok(Some(id.into()));
    }
    // An old operation might have been applied and its receipt reclaimed.
    if value["ok"] == false
        && value["error"]["code"] == "operation_not_found"
        && epoch(op)
            .is_some_and(|saved| value["operation_id"].as_str().and_then(epoch) == Some(saved))
    {
        return Ok(None);
    }
    Err("remote admission is unresolved; reconcile the original receipt")
}

fn epoch(op: &str) -> Option<&str> {
    let (prefix, _) = op.split_once(':')?;
    (!prefix.is_empty()).then_some(prefix)
}

async fn ask_core(c: &Config, op: &str, text: &str) -> Result<String> {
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
    exact(accepted["result"]["message_id"].as_str())
        .map(str::to_owned)
        .ok_or("missing admission ID")
}

fn lock_admissions(state: &Path) -> Result<fs::File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("lock"))
        .map_err(|_| "cannot open handoff lock")?;
    lock.try_lock()
        .map_err(|_| "handoff state is busy or unavailable")?;
    Ok(lock)
}

async fn directory_ask(
    c: &Config,
    route: &Receiver,
    key: &str,
    submission: Option<&str>,
) -> Result<Value> {
    let state = c
        .state_dir
        .as_deref()
        .ok_or("missing private route state directory")?;
    let _lock = lock_admissions(state)?;
    let path = state.join("admissions.json");
    let mut admissions: RouteAdmissions = match fs::File::open(&path) {
        Ok(file) => serde_json::from_reader(BufReader::new(file))
            .map_err(|_| "invalid route admission state")?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(_) => return Err("cannot open route admission state"),
    };
    if let Some(admission) = admissions.get(key) {
        if let Some(id) = exact(admission.confirmed.as_deref()) {
            return read_reply(c, id, admission.answer_bytes).await;
        }
        if let Some(id) = exact_receipt(c, &admission.operation).await? {
            let id = if let Some(text) = submission {
                ask_core(c, &admission.operation, text).await?
            } else {
                id
            };
            return finish_admission(c, route, &path, &mut admissions, key, id).await;
        }
    }
    let bytes = submission.map_or(0, str::len);
    let answer_bytes = new_admission(c, key, bytes)?;
    let Some(text) = submission else {
        return Ok(json!({"state":"absent"}));
    };
    let operation = match admissions.get(key) {
        Some(admission) => admission.operation.clone(),
        None => {
            let status = cli(c, &["status", "--limit", "1"], "", None).await?;
            let epoch = status["operation_id"]
                .as_str()
                .and_then(epoch)
                .ok_or("owner operation epoch unavailable")?;
            format!("{epoch}:team/{}/{}/{key}", c.route()?, c.thread()?)
        }
    };
    admissions.insert(
        key.into(),
        Admission {
            operation: operation.clone(),
            bytes,
            answer_bytes,
            confirmed: None,
        },
    );
    save_admissions(&path, &admissions)?;
    let id = ask_core(c, &operation, text).await?;
    finish_admission(c, route, &path, &mut admissions, key, id).await
}

async fn finish_admission(
    c: &Config,
    route: &Receiver,
    path: &Path,
    admissions: &mut RouteAdmissions,
    key: &str,
    id: String,
) -> Result<Value> {
    let admission = admissions.get_mut(key).ok_or("missing route admission")?;
    append_activity(route, key, admission.bytes, "accepted")?;
    let answer_bytes = admission.answer_bytes;
    admission.confirmed = Some(id.clone());
    // An unrecorded confirmation can repeat the append, but cannot revoke the ask.
    let _ = save_admissions(path, admissions);
    read_reply(c, &id, answer_bytes).await
}

async fn exchange_ask(c: &Config, key: &str, submission: Option<&str>) -> Result<Value> {
    let state = c
        .state_dir
        .as_ref()
        .ok_or("missing private route state directory")?;
    let _lock = lock_admissions(state)?;
    let intent_path = state.join(format!("{key}.op"));
    let mapped = state.join(format!("{key}.message"));
    let existing = match fs::read_to_string(&mapped) {
        Ok(id) if exact(Some(&id)).is_some() => Some(id),
        Ok(_) => return Err("incomplete handoff mapping; reconcile the original receipt"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err("cannot read handoff mapping"),
    };
    let (operation, fresh) = match fs::read_to_string(&intent_path) {
        Ok(raw) => (raw, None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if existing.is_some() {
                return Err("handoff intent is missing");
            }
            new_admission(c, key, submission.map_or(0, str::len))?;
            let Some(text) = submission else {
                return Ok(json!({"state":"absent"}));
            };
            let observed = cli(c, &["status", "--limit", "1"], "", None).await?;
            let op = observed["operation_id"]
                .as_str()
                .ok_or("owner operation ID unavailable")?;
            save_new(&intent_path, op)?;
            let id = ask_core(c, op, text).await?;
            (op.into(), Some(id))
        }
        Err(_) => return Err("cannot read handoff intent"),
    };
    let answer_bytes = Config::bound(c.answer_bytes)?;
    let id = if let Some(id) = existing {
        id
    } else {
        let id = if let Some(id) = fresh {
            id
        } else {
            let receipt = cli(
                c,
                &["operation", "get", "--operation", &operation],
                "",
                None,
            )
            .await?;
            let receipt = &receipt["result"];
            exact(receipt["outcome"]["result"]["message_id"].as_str())
                .filter(|_| {
                    receipt["result_uncertain"] != true && receipt["result_expired"] != true
                })
                .ok_or("remote admission is unresolved; reconcile the original receipt")?
                .to_owned()
        };
        save_new(&mapped, &id)?;
        id
    };
    read_reply(c, &id, answer_bytes).await
}

async fn read_reply(c: &Config, id: &str, answer_bytes: usize) -> Result<Value> {
    let answer_bytes = Config::bound(Some(answer_bytes))?;
    let detail = cli(c, &["message", "get", "--message", id], "", None).await?;
    let reply = &detail["result"]["reply"];
    match reply["state"].as_str() {
        Some("replied") => {
            let node = exact(reply["node_id"].as_str()).ok_or("missing reply node")?;
            Ok(json!({"state":"replied", "text":body(c, node, answer_bytes).await?}))
        }
        Some("pending" | "awaiting_own_ask") => Ok(json!({"state":"pending"})),
        _ => Err("remote duty closed without an answer"),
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
    let name = c
        .recipient
        .as_deref()
        .filter(|s| {
            s.strip_prefix("bridge-").is_some_and(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
        })
        .ok_or("use a dedicated bridge-* recipient, never human")?;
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

fn discover(mode: &str, args: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    use clap::Parser;
    #[derive(Parser)]
    struct Options {
        #[arg(long)]
        view: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        incoming: bool,
        #[arg(long)]
        relation: Option<String>,
        member: Option<String>,
    }
    let opts = Options::try_parse_from(std::iter::once(mode.into()).chain(args))
        .map_err(|_| "invalid discovery arguments; see shellboy-team --help")?;
    let view = View::load(&opts.view)?;
    match (
        mode,
        opts.member.as_deref(),
        opts.incoming,
        opts.relation.as_deref(),
    ) {
        ("members", None, false, None) => {
            if opts.json {
                println!(
                    "{}",
                    json!({"revision":view.revision,"members":view.members})
                );
            } else {
                for member in &view.members {
                    println!(
                        "{}\t{}\t{}{}",
                        member.id,
                        member.display_name,
                        member.description,
                        if member.active { "" } else { " (inactive)" }
                    );
                }
            }
        }
        ("show", Some(id), false, None) => {
            let member = view.peer(id).ok_or("member is not visible")?;
            let outgoing = view
                .reach(&view.outgoing, "ask")
                .filter(|edge| edge.peer == id)
                .collect::<Vec<_>>();
            let incoming = view
                .reach(&view.incoming, "ask")
                .filter(|edge| edge.peer == id)
                .collect::<Vec<_>>();
            if opts.json {
                println!(
                    "{}",
                    json!({"revision":view.revision,"member":member,"outgoing":outgoing,"incoming":incoming})
                );
            } else {
                println!(
                    "{}\t{}\t{}{}",
                    member.id,
                    member.display_name,
                    member.description,
                    if member.active { "" } else { " (inactive)" }
                );
                for edge in outgoing {
                    println!("Outgoing {}: {}", edge.relation, edge.recipient);
                }
                for edge in incoming {
                    println!("Incoming {}: {}", edge.relation, edge.peer);
                }
            }
        }
        ("reach", None, incoming, None | Some("ask")) => {
            let edges = view.reach(
                if incoming {
                    &view.incoming
                } else {
                    &view.outgoing
                },
                "ask",
            );
            if opts.json {
                println!(
                    "{}",
                    json!({"revision":view.revision,"incoming":incoming,"edges":edges.collect::<Vec<_>>()})
                );
            } else {
                for edge in edges {
                    println!(
                        "{}\t{}\t{}",
                        edge.peer,
                        edge.recipient,
                        view.peer(&edge.peer)
                            .map_or("", |member| &member.description)
                    );
                }
            }
        }
        _ => return Err("invalid discovery arguments; see shellboy-team --help"),
    }
    Ok(())
}

const USAGE: &str = "Usage: shellboy-team MODE CONFIG

CONFIG is a JSON file. All modes require absolute shellboy and data_dir paths.

  report CONFIG           Sender: transport argv and optional service_threads.
  receive-health CONFIG   Receiver: admin thread and sender route label.
  bridge CONFIG           Sender: bridge-* recipient, transport argv, and byte bounds.
  receive-ask CONFIG      Receiver: destination thread, sender route label,
                          private state_dir, and byte bounds.

Byte bounds are request_bytes and answer_bytes (1 through 8192).

  members --view PATH [--json]
  show TEAM/MEMBER --view PATH [--json]
  reach --view PATH [--relation ask] [--incoming] [--json]
  activity-export PATH    Local: export one JSONL row per request ID.
";

async fn run() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let mode = args.next();
    if mode.is_none()
        || (matches!(
            mode.as_deref().and_then(|s| s.to_str()),
            Some("--help" | "-h")
        ) && args.peek().is_none())
    {
        print!("{USAGE}");
        return Ok(());
    }
    let mode = mode
        .as_deref()
        .and_then(|s| s.to_str())
        .ok_or("invalid mode")?;
    if matches!(mode, "members" | "show" | "reach") {
        return discover(mode, args);
    }
    let path = args.next().ok_or("missing route config")?;
    if args.next().is_some() {
        return Err("unexpected command arguments");
    }
    if mode == "activity-export" {
        return export_activity(Path::new(&path));
    }
    let c: Config =
        serde_json::from_slice(&fs::read(path).map_err(|_| "cannot read route config")?)
            .map_err(|_| "invalid route config")?;
    if !c.shellboy.is_absolute() || !c.data_dir.is_absolute() {
        return Err("CLI and owner data paths must be absolute");
    }
    if matches!(mode, "bridge" | "receive-ask") {
        Config::bound(c.request_bytes)?;
        Config::bound(c.answer_bytes)?;
    }
    match mode {
        "report" if remote(&c, collect(&c).await?).await? == json!({"accepted":true}) => Ok(()),
        "report" => Err("health report was not accepted"),
        "bridge" => bridge(&c).await,
        "receive-health" | "receive-ask" => {
            let mut input = Vec::new();
            io::stdin()
                .take(FRAME as u64 + 1)
                .read_to_end(&mut input)
                .map_err(|_| "cannot read request")?;
            let result = match decode(&input) {
                _ if input.len() > FRAME => Err("transport frame too large"),
                Ok(body) if mode == "receive-ask" => receive_ask(&c, body).await,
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
