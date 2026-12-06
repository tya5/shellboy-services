//! Stateless client for an attached Shellboy ACP session.
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use shellboy_cgi::editor_channel;
use std::{
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "shellboy-editor",
    version,
    about = "Use the editor attached to a Shellboy Thread",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/recipes/editor/SKILL.md\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Ping,
    /// Run a command in a fresh, watch-only editor terminal.
    Terminal {
        #[arg(long)]
        detach: bool,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Stop a terminal detached in this editor session.
    TerminalStop {
        id: String,
    },
    /// Publish a complete JSON array of plan entries from stdin.
    Plan,
    Read {
        path: PathBuf,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        line: Option<u32>,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        limit: Option<u32>,
    },
    Write {
        path: PathBuf,
    },
}

fn plan_request() -> Result<Value, &'static str> {
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(editor_channel::FRAME as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "invalid_request")?;
    if bytes.len() > editor_channel::FRAME {
        return Err("invalid_request");
    }
    let entries: Vec<Value> = serde_json::from_slice(&bytes).map_err(|_| "invalid_request")?;
    Ok(json!({"method":"plan","params":{"entries":entries}}))
}

fn path_arg(path: PathBuf) -> Result<String, &'static str> {
    let absolute = std::path::absolute(path).map_err(|_| "invalid_request")?;
    absolute
        .into_os_string()
        .into_string()
        .map_err(|_| "invalid_request")
}

fn request(command: Command) -> Result<serde_json::Value, &'static str> {
    Ok(match command {
        Command::Plan => return plan_request(),
        Command::Ping => json!({"method":"ping","params":{}}),
        Command::Terminal { detach, command } => {
            let execution_id =
                std::env::var("SHELLBOY_EXECUTION_ID").map_err(|_| "no_active_prompt")?;
            if execution_id.is_empty() {
                return Err("no_active_prompt");
            }
            json!({"method":"terminal","params":{"command":command[0],"args":command[1..],"execution_id":execution_id,"detach":detach}})
        }
        Command::TerminalStop { id } => json!({"method":"terminal-stop","params":{"id":id}}),
        Command::Read { path, line, limit } => {
            let mut params = json!({"path":path_arg(path)?});
            if let Some(line) = line {
                params["line"] = json!(line);
            }
            if let Some(limit) = limit {
                params["limit"] = json!(limit);
            }
            json!({"method":"read","params":params})
        }
        Command::Write { path } => {
            let path = path_arg(path)?;
            let mut bytes = Vec::new();
            io::stdin()
                .take(editor_channel::TEXT_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "invalid_request")?;
            if bytes.len() > editor_channel::TEXT_LIMIT {
                return Err("buffer_too_large");
            }
            let content = String::from_utf8(bytes).map_err(|_| "invalid_request")?;
            json!({"method":"write","params":{"path":path,"content":content}})
        }
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let command = Args::parse().command;
    let unknown = match command {
        Command::Ping => "no_editor",
        Command::Plan => "publication_unknown",
        _ => "reply_unknown",
    };
    let reply = match request(command) {
        Ok(request) => editor_channel::request(request).await,
        Err(code) => Err(code),
    }
    .unwrap_or_else(|code| {
        editor_channel::failure(if code == "reply_unknown" {
            unknown
        } else {
            code
        })
    });
    println!("{reply}");
    if reply["ok"] == true {
        if let Some(code) = reply["exit_code"].as_u64() {
            return ExitCode::from(u8::try_from(code).unwrap_or(1));
        }
        if reply["signal"].is_string() {
            return ExitCode::FAILURE;
        }
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
