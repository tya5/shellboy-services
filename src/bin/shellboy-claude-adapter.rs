//! Claude Code transport for the neutral Agent Thread stdio protocol.
use clap::{Parser, Subcommand};
use std::{io, path::PathBuf, process::Stdio};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const FRAME: usize = 1024 * 1024;

#[derive(Parser)]
struct Options {
    /// Absolute path to the user's installed Claude Code executable.
    #[arg(long)]
    claude: PathBuf,
    #[command(subcommand)]
    operation: Operation,
}

#[derive(Subcommand)]
enum Operation {
    Capabilities,
    Run {
        #[arg(long)]
        version: u32,
        #[arg(long)]
        thread: String,
        #[arg(long)]
        turn: String,
        #[arg(long)]
        model: String,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        session: String,
        #[arg(long)]
        resume: bool,
    },
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid selection or oversized/invalid UTF-8",
    )
}

async fn read_text(source: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take(FRAME as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > FRAME || std::str::from_utf8(&bytes).is_err() {
        return Err(invalid());
    }
    Ok(bytes)
}

fn valid_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        })
}

fn vendor(
    claude: &std::path::Path,
    resume: bool,
    session: &str,
    model: &str,
    effort: Option<&str>,
) -> Command {
    let mut command = Command::new(claude);
    command.args([
        "-p",
        if resume { "--resume" } else { "--session-id" },
        session,
        &format!("--model={model}"),
    ]);
    if let Some(effort) = effort {
        command.arg(format!("--effort={effort}"));
    }
    // Carry only the OS login context and Core's scoped local CLI context, not
    // ambient provider credentials, config overrides or vendor auth variables.
    command.env_clear();
    for key in [
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "SHELL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "LANG",
        "LC_ALL",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "SHELLBOY_DATA_DIR",
        "SHELLBOY_THREAD_ID",
        "SHELLBOY_INSTANCE_ID",
        "SHELLBOY_RUN_ID",
        "SHELLBOY_TURN_ID",
        "SHELLBOY_EXECUTION_ID",
        "SHELLBOY_ORIGIN_TOKEN",
        "SHELLBOY_SOCKET",
        "SHELLBOY_SERVICE_ENDPOINT_FILE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn invoke(
    claude: &std::path::Path,
    resume: bool,
    session: &str,
    model: &str,
    effort: Option<&str>,
    input: &[u8],
) -> io::Result<Vec<u8>> {
    let mut child = vendor(claude, resume, session, model, effort).spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let feed = async move {
        stdin.write_all(input).await?;
        stdin.shutdown().await
    };
    match tokio::try_join!(feed, read_text(stdout)) {
        Ok(((), answer)) if child.wait().await?.success() => Ok(answer),
        Ok(_) => Err(io::Error::other("Claude Code exited unsuccessfully")),
        Err(error) => {
            child.kill().await?;
            Err(error)
        }
    }
}

async fn run(options: Options) -> io::Result<Vec<u8>> {
    if !options.claude.is_absolute() {
        return Err(invalid());
    }
    match options.operation {
        Operation::Capabilities => Ok(b"v=1\nresume\n".to_vec()),
        Operation::Run {
            version,
            thread,
            turn,
            model,
            effort,
            session,
            resume,
        } => {
            let selection =
                |s: &str| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
            if version != 1
                || thread.is_empty()
                || turn.is_empty()
                || !selection(&model)
                || !effort.as_deref().is_none_or(selection)
                || !valid_uuid(&session)
            {
                return Err(invalid());
            }
            let input = read_text(tokio::io::stdin()).await?;
            invoke(
                &options.claude,
                resume,
                &session,
                &model,
                effort.as_deref(),
                &input,
            )
            .await
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    match run(Options::parse()).await {
        Ok(answer) => {
            let mut output = tokio::io::stdout();
            if output.write_all(&answer).await.is_ok() && output.flush().await.is_ok() {
                return ExitCode::SUCCESS;
            }
            eprintln!("Claude adapter: failed to write answer");
        }
        Err(_) => eprintln!("Claude adapter: turn failed"),
    }
    ExitCode::FAILURE
}
