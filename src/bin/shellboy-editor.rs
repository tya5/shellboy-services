//! Stateless client for an attached Shellboy ACP session.
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use shellboy_cgi::editor_channel;
use std::{
    io::{self, Read},
    process::ExitCode,
};

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Subcommand)]
enum Command {
    Ping,
    /// Publish a complete JSON array of plan entries from stdin.
    Plan,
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let command = Args::parse().command;
    let request = match command {
        Command::Ping => Ok(json!({"method":"ping","params":{}})),
        Command::Plan => plan_request(),
    };
    let reply = match request {
        Ok(request) => editor_channel::request(request).await,
        Err(code) => Err(code),
    }
    .unwrap_or_else(|code| {
        let code = match (command, code) {
            (Command::Plan, "reply_unknown") => "publication_unknown",
            (Command::Ping, "reply_unknown") => "no_editor",
            (_, code) => code,
        };
        json!({"ok":false,"error":{"code":code}})
    });
    println!("{reply}");
    if reply["ok"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
