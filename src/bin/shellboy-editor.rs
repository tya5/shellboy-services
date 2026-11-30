//! Stateless client for an attached Shellboy ACP session.
use clap::{Parser, Subcommand};
use serde_json::json;
use shellboy_cgi::editor_channel;
use std::process::ExitCode;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Subcommand)]
enum Command {
    Ping,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let request = match Args::parse().command {
        Command::Ping => json!({"method":"ping","params":{}}),
    };
    let reply = editor_channel::request(request)
        .await
        .unwrap_or_else(|code| {
            let code = if code == "reply_unknown" {
                "no_editor"
            } else {
                code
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
