//! Core-managed handler for an ACP v1 agent command.
#[path = "acp_client/relay.rs"]
mod relay;
#[path = "acp_client/serve.rs"]
mod serve;

use clap::Parser;
use shellboy_cgi::acp_client::handler::runtime::AgentCommand;
use std::{ffi::OsString, io, path::Path};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Matching Shellboy executable for the owner-launched relay.
    #[arg(long, default_value = "shellboy")]
    shellboy: OsString,
    /// Exact ACP program and its arguments, without shell processing.
    #[arg(last = true, required = true, num_args = 1..)]
    agent: Vec<OsString>,
}

fn required(name: &str) -> io::Result<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| io::Error::other(format!("Missing {name}; Core must launch this handler")))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let args = Args::parse();
    if !std::env::var_os("SHELLBOY_DATA_DIR")
        .as_deref()
        .is_some_and(|value| Path::new(value).is_absolute())
    {
        return Err(io::Error::other(
            "Core must supply an absolute SHELLBOY_DATA_DIR",
        ));
    }
    required("SHELLBOY_INSTANCE_ID")?;
    let owner = relay::Client::new(
        &args.shellboy,
        required("SHELLBOY_AGENT_CONNECTION")?,
        required("SHELLBOY_AGENT_HANDLER_TOKEN")?,
    )?;
    // The native agent runs as the person's own CLI, so it needs the person's
    // environment (HOME, USER, locale, proxy, its own login lookup). Shellboy's
    // own variables (handler token, origin) never pass through; the per-Thread
    // process gets its own origin at launch. SHELLBOY_DATA_DIR is kept.
    let env = std::env::vars_os()
        .filter(|(key, _)| {
            let key = key.to_string_lossy();
            !key.to_ascii_uppercase().starts_with("SHELLBOY_")
                || key.eq_ignore_ascii_case("SHELLBOY_DATA_DIR")
        })
        .collect();
    serve::run(
        owner,
        AgentCommand {
            argv: args.agent,
            env,
        },
    )
    .await
}
