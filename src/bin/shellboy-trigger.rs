#[path = "storage/mod.rs"]
mod storage;

use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Parser, Debug)]
#[command(
    name = "shellboy-trigger",
    version,
    about = "Poll a read-only event source and notify a Shellboy Thread",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/README.md#receiving-triggers\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    /// Required delay between polls; there is intentionally no guessed default.
    #[arg(long, value_parser = parse_interval)]
    interval_seconds: u64,
    /// Executable that prints normalized JSON events to stdout.
    #[arg(long)]
    source: PathBuf,
    #[arg(long)]
    thread: String,
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long, default_value = "shellboy")]
    shellboy: PathBuf,
    #[arg(long)]
    cursor: PathBuf,
}

fn parse_interval(s: &str) -> Result<u64, String> {
    let value = s
        .parse::<u64>()
        .map_err(|_| "interval must be positive seconds".to_owned())?;
    if value == 0 {
        Err("interval must be positive seconds".into())
    } else {
        Ok(value)
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum SourceOutput {
    Expired { auth_expired: bool },
    Events(Vec<Event>),
    Envelope { events: Vec<Event> },
}

#[derive(Clone, Debug, Deserialize)]
struct Event {
    id: String,
    url: String,
    title: String,
    #[serde(default)]
    summary: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    delivered: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sending: Option<PendingEvent>,
}

#[derive(Serialize, Deserialize)]
struct PendingEvent {
    event_id: String,
    operation_id: String,
    text: String,
}

#[derive(Debug, PartialEq, Eq)]
enum PollResult {
    Continue,
    StopAuthExpired,
}

fn load_cursor(path: &Path) -> io::Result<Cursor> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Cursor::default()),
        Err(e) => Err(e),
    }
}

fn cursor_next(path: &Path) -> PathBuf {
    storage::append(path, ".next")
}

fn cursor_file_size(path: &Path) -> io::Result<u64> {
    use std::path::Component;
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        if component == Component::ParentDir {
            // Do not normalize away a redirect or a missing component before '..'.
            if !storage::directory(&resolved)? {
                return Ok(0);
            }
            resolved.pop();
        } else {
            resolved.push(component.as_os_str());
        }
    }
    Ok(storage::file_size(&resolved)?.unwrap_or(0))
}

fn save_cursor(path: &Path, cursor: &Cursor) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = cursor_next(path);
    let mut file = fs::File::create(&temp)?;
    serde_json::to_writer(&mut file, cursor).map_err(io::Error::other)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(temp, path)
}

fn run_source(mut command: Command) -> io::Result<SourceOutput> {
    let output = command.stdin(Stdio::null()).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "source exited with {}",
            output.status
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(io::Error::other)
}

const CORE_CLI_RECEIPT_BUDGET: u64 = 512 * 1024;

struct CoreReply {
    success: bool,
    body: Option<Value>,
    failure: io::Error,
}

impl CoreReply {
    fn result(&self) -> Option<&Value> {
        self.body
            .as_ref()
            .filter(|body| self.success && body["ok"] == true)?
            .get("result")
    }

    fn refused(&self, code: &str) -> bool {
        self.body.as_ref().is_some_and(|body| {
            !self.success && body["ok"] == false && body["error"]["code"] == code
        })
    }

    fn refusal(&self) -> Option<&Value> {
        let body = self.body.as_ref()?;
        let error = body.get("error")?;
        (!self.success && body["ok"] == false && error["code"].is_string()).then_some(error)
    }
}

async fn exchange(shellboy: Command, text: &str) -> io::Result<CoreReply> {
    let mut child = tokio::process::Command::from(shellboy)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    async fn capture(
        mut stream: impl tokio::io::AsyncRead + Unpin,
        limit: u64,
    ) -> io::Result<(Vec<u8>, bool)> {
        let mut bytes = Vec::new();
        (&mut stream).take(limit).read_to_end(&mut bytes).await?;
        // Keep draining so a large response cannot prevent the CLI from reporting its exit status.
        let overflow = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await? != 0;
        Ok((bytes, overflow))
    }
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let write = async move { stdin.write_all(text.as_bytes()).await };
    let (input, stdout, stderr, status) = tokio::join!(
        write,
        capture(stdout, CORE_CLI_RECEIPT_BUDGET),
        capture(stderr, CORE_CLI_RECEIPT_BUDGET),
        child.wait(),
    );
    let success = status?.success();
    input?;
    let (stdout, stdout_overflow) = stdout?;
    let (stderr, stderr_overflow) = stderr?;
    let body = (!stdout_overflow)
        .then(|| serde_json::from_slice(&stdout).ok())
        .flatten();
    let failure = if let Some(refusal) = body
        .as_ref()
        .and_then(shellboy_cgi::core_refusal::protocol_mismatch)
    {
        io::Error::other(refusal)
    } else if stdout_overflow || stderr_overflow {
        io::Error::other("Shellboy CLI failed with output over bound")
    } else if success {
        io::Error::other("Shellboy CLI did not return an acceptance receipt")
    } else {
        io::Error::other(format!(
            "shellboy CLI failed: {}",
            String::from_utf8_lossy(&stderr).trim()
        ))
    };
    Ok(CoreReply {
        success,
        body,
        failure,
    })
}

fn core(mut shellboy: Command, data_dir: &Path) -> Command {
    shellboy.arg("--data-dir").arg(data_dir);
    shellboy
}

async fn send(
    shellboy: Command,
    args: &Args,
    text: &str,
    operation: Option<&str>,
) -> io::Result<CoreReply> {
    let mut command = core(shellboy, &args.data_dir);
    if let Some(operation) = operation {
        command.args(["--operation-id", operation]);
    }
    command.args(["message", "send", "--thread", &args.thread, "--text-stdin"]);
    exchange(command, text).await
}

async fn fresh_operation(shellboy: Command, data_dir: &Path) -> io::Result<String> {
    let mut command = core(shellboy, data_dir);
    command.args(["status", "--limit", "1"]);
    let reply = exchange(command, "").await?;
    let Some(epoch) = reply
        .result()
        .and_then(|result| result["operation_epoch"].as_str())
        .filter(|epoch| !epoch.is_empty())
    else {
        return Err(reply.failure);
    };
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| io::Error::other("Cannot create trigger operation ID"))?;
    let nonce = u128::from_be_bytes(nonce);
    Ok(format!("{epoch}:trigger-{nonce:032x}"))
}

enum SendOutcome {
    Delivered,
    Refused(io::Error),
    Forgotten(io::Error),
}

async fn send_pending(
    args: &Args,
    shellboy: &impl Fn() -> Command,
    pending: &PendingEvent,
) -> io::Result<SendOutcome> {
    let reply = send(shellboy(), args, &pending.text, Some(&pending.operation_id)).await?;
    if reply.result().is_some_and(|result| {
        result["message_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
            && result["thread_id"] == args.thread
    }) {
        return Ok(SendOutcome::Delivered);
    }
    let Some(error) = reply.refusal() else {
        return Err(reply.failure);
    };
    let expired = reply.refused("operation_expired");
    if !expired && error["details"]["request_may_have_been_applied"] == true {
        return Err(reply.failure);
    }
    // A send error can describe only this attempt; check the recorded operation
    // before treating the event itself as refused.
    let mut command = core(shellboy(), &args.data_dir);
    command.args(["operation", "get", "--operation", &pending.operation_id]);
    let lookup = exchange(command, "").await?;
    if let Some(row) = lookup
        .result()
        .filter(|row| row["operation_id"] == pending.operation_id)
    {
        if row["state"] == "failed" {
            return Ok(SendOutcome::Refused(reply.failure));
        }
        if expired {
            // A retained row with no known failure is treated as delivered after expiry.
            return Ok(SendOutcome::Delivered);
        }
    } else if expired && lookup.refused("operation_not_found") {
        return Ok(SendOutcome::Forgotten(reply.failure));
    }
    Err(reply.failure)
}

async fn replace_pending_id(
    args: &Args,
    shellboy: &impl Fn() -> Command,
    cursor: &mut Cursor,
) -> io::Result<()> {
    let operation_id = fresh_operation(shellboy(), &args.data_dir).await?;
    cursor.sending.as_mut().expect("pending event").operation_id = operation_id;
    save_cursor(&args.cursor, cursor)
}

async fn deliver_pending(
    args: &Args,
    shellboy: &impl Fn() -> Command,
    cursor: &mut Cursor,
) -> io::Result<()> {
    let Some(pending) = cursor.sending.as_ref() else {
        return Ok(());
    };
    let outcome = match send_pending(args, shellboy, pending).await? {
        SendOutcome::Forgotten(_) => {
            replace_pending_id(args, shellboy, cursor).await?;
            send_pending(
                args,
                shellboy,
                cursor.sending.as_ref().expect("pending event"),
            )
            .await?
        }
        outcome => outcome,
    };
    match outcome {
        SendOutcome::Delivered => {}
        SendOutcome::Refused(error) => {
            replace_pending_id(args, shellboy, cursor).await?;
            return Err(error);
        }
        SendOutcome::Forgotten(error) => return Err(error),
    }
    let pending = cursor.sending.take().expect("pending event");
    cursor.delivered.insert(pending.event_id);
    save_cursor(&args.cursor, cursor)
}

async fn poll_once(
    args: &Args,
    source: Command,
    shellboy: impl Fn() -> Command,
) -> io::Result<PollResult> {
    let mut cursor = load_cursor(&args.cursor)?;
    deliver_pending(args, &shellboy, &mut cursor).await?;
    let output = run_source(source)?;
    let events = match output {
        SourceOutput::Expired { auth_expired: true } => {
            let notice = "The event source authentication has expired. The receiving trigger has stopped; renew the existing login, then restart the service.";
            let result = send(shellboy(), args, notice, None)
                .await
                .and_then(|reply| {
                    if reply.success {
                        Ok(())
                    } else {
                        Err(reply.failure)
                    }
                });
            if let Err(error) = result {
                eprintln!(
                    "shellboy-trigger: could not deliver the one-time auth-expiry notice: {error}"
                );
            }
            return Ok(PollResult::StopAuthExpired);
        }
        SourceOutput::Events(events) | SourceOutput::Envelope { events } => events,
        SourceOutput::Expired {
            auth_expired: false,
        } => return Err(io::Error::other("invalid auth_expired response")),
    };
    for event in events {
        if event.id.is_empty() || event.url.is_empty() {
            return Err(io::Error::other("event id and source URL are required"));
        }
        if cursor.delivered.contains(&event.id) {
            continue;
        }
        let text = if event.summary.is_empty() {
            format!("New event: {}\nSource: {}", event.title, event.url)
        } else {
            format!(
                "New event: {}\n{}\nSource: {}",
                event.title, event.summary, event.url
            )
        };
        cursor.sending = Some(PendingEvent {
            event_id: event.id,
            operation_id: fresh_operation(shellboy(), &args.data_dir).await?,
            text,
        });
        save_cursor(&args.cursor, &cursor)?;
        deliver_pending(args, &shellboy, &mut cursor).await?;
    }
    Ok(PollResult::Continue)
}

fn main() -> std::process::ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("storage")) {
        #[derive(Parser)]
        #[command(name = "shellboy-trigger storage")]
        struct Storage {
            #[arg(value_parser = ["status"])]
            action: String,
            #[arg(long)]
            cursor: PathBuf,
        }
        let args = Storage::parse_from(
            std::iter::once("shellboy-trigger storage".into()).chain(std::env::args_os().skip(2)),
        );
        return match cursor_file_size(&args.cursor)
            .and_then(|size| Ok(size.saturating_add(cursor_file_size(&cursor_next(&args.cursor))?)))
        {
            Ok(bytes) => {
                println!(
                    "{}",
                    serde_json::json!({"trigger_cursor": {"bytes": bytes, "removable": false, "reason": "Trigger polls do not hold an interprocess lease"}})
                );
                std::process::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("shellboy-trigger: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let args = Args::parse();
    let interval = Duration::from_secs(args.interval_seconds);
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("shellboy-trigger: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        loop {
            match poll_once(&args, Command::new(&args.source), || {
                Command::new(&args.shellboy)
            })
            .await
            {
                Ok(PollResult::Continue) => tokio::time::sleep(interval).await,
                Ok(PollResult::StopAuthExpired) => return std::process::ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!(
                        "shellboy-trigger: poll failed; next attempt in {} seconds: {error}",
                        args.interval_seconds
                    );
                    tokio::time::sleep(interval).await;
                }
            }
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    async fn poll_fixture(args: &Args) -> io::Result<PollResult> {
        let shell = |path: &Path| {
            let mut command = Command::new("sh");
            command.arg(path);
            command
        };
        poll_once(args, shell(&args.source), || {
            let mut command = Command::new("sh");
            command.args([
                "-c",
                r#"
case "$4" in
    status) printf '%s' '{"ok":true,"result":{"operation_epoch":"fixture.0"}}'; exit ;;
esac
script=$1; shift; exec sh "$script" "$@"
"#,
                "fixture",
            ]);
            command.arg(&args.shellboy);
            command
        })
        .await
    }

    fn fixture(root: &Path, output: &str) -> Args {
        let source = root.join("source.sh");
        fs::write(
            &source,
            format!("printf '%s' '{}'\n", output.replace('\'', "'\\''")),
        )
        .unwrap();
        let fake_shellboy = root.join("shellboy.sh");
        let log_path = root.join("notices.log");
        let log_shell = log_path.to_string_lossy().replace('\'', "'\\''");
        fs::write(
            &fake_shellboy,
            format!(
                r#"
shift 2
if [ "$1" = '--operation-id' ]; then shift 2; fi
[ "$1 $2" = 'message send' ] || exit 31
cat >> '{log_shell}'
printf '\n---\n' >> '{log_shell}'
printf '%s' '{{"ok":true,"result":{{"message_id":"m","thread_id":"thread-test"}}}}'
"#
            ),
        )
        .unwrap();
        Args {
            interval_seconds: 1,
            source,
            thread: "thread-test".into(),
            data_dir: root.join("data"),
            shellboy: fake_shellboy,
            cursor: root.join("cursor.json"),
        }
    }

    #[tokio::test]
    async fn new_events_are_delivered_with_urls_and_duplicate_ids_are_skipped_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let output = r#"[{"id":"n-1","url":"https://github.com/notifications/1","title":"Mention","summary":"Please review"}]"#;
        let args = fixture(root.path(), output);
        let log = root.path().join("notices.log");
        assert_eq!(poll_fixture(&args).await.unwrap(), PollResult::Continue);
        assert_eq!(poll_fixture(&args).await.unwrap(), PollResult::Continue);
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(text.matches("New event:").count(), 1);
        assert!(text.contains("Source: https://github.com/notifications/1"));
        let cursor: Cursor = serde_json::from_slice(&fs::read(args.cursor).unwrap()).unwrap();
        assert!(cursor.delivered.contains("n-1"));
    }

    #[tokio::test]
    async fn accepted_event_is_not_applied_twice_after_cursor_write_fails() {
        let root = tempfile::tempdir().unwrap();
        let args = fixture(
            root.path(),
            r#"[{"id":"n-1","url":"https://example.org/1","title":"Mention","summary":"Please review"}]"#,
        );
        let next = cursor_next(&args.cursor);
        fs::create_dir(&next).unwrap();
        assert!(poll_fixture(&args).await.is_err());
        assert!(
            !root.path().join("notices.log").exists(),
            "no send before the intent is stored"
        );
        fs::remove_dir(&next).unwrap();

        let script = args.shellboy.with_extension("body");
        fs::write(
            &script,
            r#"
shift 2
[ "$1" = '--operation-id' ] || exit 31
operation=$2
shift 2
[ "$1 $2" = 'message send' ] || exit 31
if [ ! -f "$APPLIED_ID" ]; then
    printf '%s' "$operation" > "$APPLIED_ID"
    cat > "$APPLIED_TEXT"
    mkdir "$BLOCK_WRITE"
else
    [ "$operation" = "$(cat "$APPLIED_ID")" ] || exit 32
    cat | cmp - "$APPLIED_TEXT" || exit 33
fi
printf '%s' '{"ok":true,"result":{"message_id":"m","thread_id":"thread-test"}}'
"#,
        )
        .unwrap();
        let applied_id = root.path().join("applied-id");
        let applied_text = root.path().join("applied-text");
        fs::write(
            &args.shellboy,
            format!(
                "APPLIED_ID='{}' APPLIED_TEXT='{}' BLOCK_WRITE='{}' sh '{}' \"$@\"\n",
                applied_id.display(),
                applied_text.display(),
                next.display(),
                script.display()
            ),
        )
        .unwrap();
        assert!(poll_fixture(&args).await.is_err());
        assert!(
            fs::read_to_string(&applied_text)
                .unwrap()
                .contains("Please review")
        );
        fs::remove_dir(next).unwrap();
        fs::write(&args.source, "printf '%s' '[]'\n").unwrap();
        assert_eq!(poll_fixture(&args).await.unwrap(), PollResult::Continue);
        let cursor = load_cursor(&args.cursor).unwrap();
        assert!(cursor.delivered.contains("n-1"));
        assert!(cursor.sending.is_none());
    }

    #[tokio::test]
    async fn expired_operation_only_gets_a_new_id_if_the_receipt_row_is_missing() {
        for row_exists in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let args = fixture(root.path(), "[]");
            let old = "old.0:prepared";
            save_cursor(
                &args.cursor,
                &Cursor {
                    delivered: BTreeSet::new(),
                    sending: Some(PendingEvent {
                        event_id: "event".into(),
                        operation_id: old.into(),
                        text: "Original text".into(),
                    }),
                },
            )
            .unwrap();
            let fresh = root.path().join("fresh");
            let lookup = if row_exists {
                r#"printf '%s' '{"ok":true,"result":{"operation_id":"old.0:prepared","result_expired":true,"outcome":null}}'; exit 0"#
            } else {
                r#"printf '%s' '{"ok":false,"error":{"code":"operation_not_found"}}'; exit 1"#
            };
            fs::write(
                &args.shellboy,
                format!(
                    r#"
shift 2
if [ "$1 $2" = 'operation get' ]; then
    [ "$4" = '{old}' ] || exit 31
    {lookup}
fi
[ "$1" = '--operation-id' ] && [ "$3 $4" = 'message send' ] || exit 32
[ "$(cat)" = 'Original text' ] || exit 33
if [ "$2" = '{old}' ]; then
    printf '%s' '{{"ok":false,"error":{{"code":"operation_expired"}}}}'
    exit 1
fi
printf '%s' "$2" > '{fresh}'
printf '%s' '{{"ok":true,"result":{{"message_id":"m","thread_id":"thread-test"}}}}'
"#,
                    fresh = fresh.display()
                ),
            )
            .unwrap();
            assert_eq!(poll_fixture(&args).await.unwrap(), PollResult::Continue);
            if row_exists {
                assert!(!fresh.exists());
            } else {
                assert_ne!(fs::read_to_string(fresh).unwrap(), old);
            }
            let cursor = load_cursor(&args.cursor).unwrap();
            assert!(cursor.delivered.contains("event"));
            assert!(cursor.sending.is_none());
        }
    }

    async fn refused_event_retries_next_poll(expired: bool) {
        let root = tempfile::tempdir().unwrap();
        let args = fixture(root.path(), "[]");
        let old = "fixture.0:refused";
        save_cursor(
            &args.cursor,
            &Cursor {
                delivered: BTreeSet::new(),
                sending: Some(PendingEvent {
                    event_id: "event".into(),
                    operation_id: old.into(),
                    text: "Original text".into(),
                }),
            },
        )
        .unwrap();
        let code = if expired {
            "operation_expired"
        } else {
            "not_found"
        };
        let accepted = root.path().join("accepted");
        fs::write(&args.shellboy, format!(r#"
shift 2
if [ "$1 $2" = 'operation get' ]; then
    [ "$4" = '{old}' ] || exit 31
    printf '%s' '{{"ok":true,"result":{{"operation_id":"{old}","state":"failed","result_expired":{expired},"outcome":{outcome}}}}}'
    exit 0
fi
[ "$1" = '--operation-id' ] && [ "$3 $4" = 'message send' ] || exit 32
[ "$(cat)" = 'Original text' ] || exit 33
if [ "$2" = '{old}' ]; then
    printf '%s' '{{"ok":false,"error":{{"code":"{code}"}}}}'
    exit 1
fi
printf '%s' "$2" > '{accepted}'
printf '%s' '{{"ok":true,"result":{{"message_id":"m","thread_id":"thread-test"}}}}'
"#, accepted = accepted.display(), outcome = if expired { "null" } else { r#"{"error":{"code":"not_found"}}"# })).unwrap();
        assert!(poll_fixture(&args).await.is_err());
        assert!(
            !accepted.exists(),
            "the replacement is not sent on the refused poll"
        );
        let cursor = load_cursor(&args.cursor).unwrap();
        assert!(!cursor.delivered.contains("event"));
        let replacement = cursor.sending.unwrap().operation_id;
        assert_ne!(replacement, old);
        assert_eq!(poll_fixture(&args).await.unwrap(), PollResult::Continue);
        assert_eq!(fs::read_to_string(accepted).unwrap(), replacement);
        let cursor = load_cursor(&args.cursor).unwrap();
        assert!(cursor.delivered.contains("event"));
        assert!(cursor.sending.is_none());
    }

    #[tokio::test]
    async fn saved_refusal_is_followed_by_an_accepted_retry() {
        refused_event_retries_next_poll(false).await;
    }

    #[tokio::test]
    async fn expired_failed_receipt_is_a_refusal_not_delivery() {
        refused_event_retries_next_poll(true).await;
    }

    #[tokio::test]
    async fn auth_expiry_sends_one_notice_and_returns_stop() {
        let root = tempfile::tempdir().unwrap();
        let args = fixture(root.path(), r#"{"auth_expired":true}"#);
        let log = root.path().join("notices.log");
        assert_eq!(
            poll_fixture(&args).await.unwrap(),
            PollResult::StopAuthExpired
        );
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(text.matches("authentication has expired").count(), 1);
    }

    #[tokio::test]
    async fn core_exchange_preserves_refusals_and_status_with_bounded_output() {
        let command = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let refusal = command(
            r#"cat >/dev/null; printf '%s' '{"ok":false,"error":{"code":"protocol_mismatch","message":"version facts","hint":"matching build"}}'; exit 1"#,
        );
        let error = exchange(refusal, "text").await.unwrap().failure;
        let diagnostic = error.to_string();
        assert!(diagnostic.contains("version facts"));
        assert!(diagnostic.contains("matching build"));
        let oversized = CORE_CLI_RECEIPT_BUDGET + 1;
        let output = r#"[{"id":"event","url":"https://example.org/event","title":"Mention","summary":"Please review"}]"#;
        for exit in [0, 1] {
            let case = tempfile::tempdir().unwrap();
            let args = fixture(case.path(), output);
            fs::write(&args.shellboy, format!(
                "cat >/dev/null; head -c {oversized} /dev/zero; head -c {oversized} /dev/zero >&2; exit {exit}"
            )).unwrap();
            assert!(poll_fixture(&args).await.is_err());
            let cursor = load_cursor(&args.cursor).unwrap();
            assert!(!cursor.delivered.contains("event"));
            assert!(cursor.sending.is_some());
        }
    }

    #[tokio::test]
    async fn core_exchange_does_not_skip_event_when_zero_exit_closes_stdin_early() {
        let root = tempfile::tempdir().unwrap();
        let output = serde_json::json!([{
            "id": "event",
            "url": "https://example.org/event",
            "title": "Mention",
            // More than a pipe can buffer without a reader, regardless of scheduling.
            "summary": "x".repeat(2 * 1024 * 1024),
        }]);
        let args = fixture(root.path(), &output.to_string());
        fs::write(&args.shellboy, "exec 0<&-; exit 0\n").unwrap();
        assert!(poll_fixture(&args).await.is_err());
        assert!(
            !load_cursor(&args.cursor)
                .unwrap()
                .delivered
                .contains("event")
        );

        fs::write(&args.shellboy, r#"cat >/dev/null; printf '%s' '{"ok":true,"result":{"message_id":"m","thread_id":"thread-test"}}'"#).unwrap();
        assert_eq!(poll_fixture(&args).await.unwrap(), PollResult::Continue);
        assert!(
            load_cursor(&args.cursor)
                .unwrap()
                .delivered
                .contains("event")
        );
    }

    #[test]
    fn poll_interval_is_required_and_must_be_positive() {
        assert!(
            Args::try_parse_from([
                "shellboy-trigger",
                "--source",
                "x",
                "--thread",
                "t",
                "--data-dir",
                "d",
                "--cursor",
                "c"
            ])
            .is_err()
        );
        assert!(parse_interval("0").is_err());
        assert_eq!(parse_interval("12").unwrap(), 12);
    }
}
