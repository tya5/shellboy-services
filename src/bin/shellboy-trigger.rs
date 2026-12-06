#[path = "storage/mod.rs"]
mod storage;

use clap::Parser;
use serde::{Deserialize, Serialize};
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

async fn send(shellboy: Command, data_dir: &Path, thread: &str, text: &str) -> io::Result<()> {
    let mut child = tokio::process::Command::from(shellboy)
        .args(["message", "send", "--data-dir"])
        .arg(data_dir)
        .args(["--thread", thread, "--text-stdin"])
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
    if input.is_ok() && status.as_ref().is_ok_and(|status| status.success()) {
        return Ok(());
    }
    if let Ok((bytes, false)) = &stdout
        && let Ok(receipt) = serde_json::from_slice(bytes)
        && let Some(refusal) = shellboy_cgi::core_refusal::protocol_mismatch(&receipt)
    {
        return Err(io::Error::other(refusal));
    }
    status?;
    input?;
    let (stderr, stderr_overflow) = stderr?;
    if matches!(stdout, Ok((_, true))) || stderr_overflow {
        return Err(io::Error::other(
            "Shellboy CLI failed with output over bound",
        ));
    }
    Err(io::Error::other(format!(
        "shellboy message send failed: {}",
        String::from_utf8_lossy(&stderr).trim()
    )))
}

async fn poll_once(
    args: &Args,
    source: Command,
    shellboy: impl Fn() -> Command,
) -> io::Result<PollResult> {
    let output = run_source(source)?;
    let events = match output {
        SourceOutput::Expired { auth_expired: true } => {
            let notice = "The event source authentication has expired. The receiving trigger has stopped; renew the existing login, then restart the service.";
            if let Err(error) = send(shellboy(), &args.data_dir, &args.thread, notice).await {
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
    let mut cursor = load_cursor(&args.cursor)?;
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
        send(shellboy(), &args.data_dir, &args.thread, &text).await?;
        cursor.delivered.insert(event.id);
        save_cursor(&args.cursor, &cursor)?;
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
        poll_once(args, shell(&args.source), || shell(&args.shellboy)).await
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
                "[ \"$1 $2\" = 'message send' ] || exit 31\ncat >> '{log_shell}'\nprintf '\\n---\\n' >> '{log_shell}'\n"
            ),
        ).unwrap();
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
        let root = tempfile::tempdir().unwrap();
        let command = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let refusal = command(
            r#"cat >/dev/null; printf '%s' '{"ok":false,"error":{"code":"protocol_mismatch","message":"version facts","hint":"matching build"}}'; exit 1"#,
        );
        let error = send(refusal, root.path(), "thread", "text")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "version facts matching build");
        let oversized = CORE_CLI_RECEIPT_BUDGET + 1;
        let output = r#"[{"id":"event","url":"https://example.org/event","title":"Mention","summary":"Please review"}]"#;
        for (exit, delivered) in [(0, true), (1, false)] {
            let case = tempfile::tempdir().unwrap();
            let args = fixture(case.path(), output);
            fs::write(&args.shellboy, format!(
                "cat >/dev/null; head -c {oversized} /dev/zero; head -c {oversized} /dev/zero >&2; exit {exit}"
            )).unwrap();
            assert_eq!(poll_fixture(&args).await.is_ok(), delivered);
            let cursor = load_cursor(&args.cursor).unwrap();
            assert_eq!(cursor.delivered.contains("event"), delivered);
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

        fs::write(&args.shellboy, "cat >/dev/null\n").unwrap();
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
