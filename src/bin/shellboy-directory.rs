//! Local transactional directory authority and administrator commands.
#[path = "team/directory_policy.rs"]
mod directory_policy;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "team/directory_store.rs"]
mod directory_store;
#[path = "team/directory_wire.rs"]
mod directory_wire;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "team/exec_route.rs"]
mod exec_route;

use clap::{Parser, Subcommand};
use directory_wire::{Request, Result, call, live_platform};
use serde::Deserialize;
use std::{
    fs,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const INPUT_LIMIT: usize = 1024 * 1024;

fn read(path: &Path) -> Result<String> {
    let mut input = String::new();
    File::open(path)
        .and_then(|file| file.take(INPUT_LIMIT as u64 + 1).read_to_string(&mut input))
        .map_err(|_| "invalid_directory_input")?;
    if input.len() > INPUT_LIMIT {
        return Err("invalid_directory_input");
    }
    Ok(input)
}

#[derive(Parser)]
#[command(
    name = "shellboy-directory",
    version,
    about = "Manage the local Shellboy team directory",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/docs/team-directory.md\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    Serve {
        #[arg(long)]
        config: PathBuf,
    },
    Disable {
        member: String,
        #[arg(long)]
        socket: PathBuf,
    },
    Enable {
        member: String,
        #[arg(long)]
        socket: PathBuf,
    },
    EntitlementExport {
        #[arg(long)]
        socket: PathBuf,
    },
    Publish {
        #[arg(long)]
        socket: PathBuf,
        #[arg(long)]
        members: Option<PathBuf>,
        #[arg(long)]
        policy: PathBuf,
    },
    ActivityExport {
        #[arg(long)]
        socket: PathBuf,
    },
    Render {
        #[arg(long)]
        members: PathBuf,
        #[arg(long)]
        policy: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
}
#[derive(Deserialize)]
struct Page {
    entries: Vec<serde_json::Value>,
    last: Option<i64>,
}

async fn run(action: Action) -> Result<()> {
    match action {
        Action::Serve { config } => {
            live_platform()?;
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                directory_store::serve(&config).await
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            {
                let _ = config;
                Err("unsupported_platform")
            }
        }
        Action::Publish {
            socket,
            members,
            policy,
        } => {
            live_platform()?;
            let reply: serde_json::Value = call(
                &socket,
                Request::Publish {
                    members: members.as_deref().map(read).transpose()?,
                    policy: read(&policy)?,
                },
            )
            .await?;
            println!("{reply}");
            Ok(())
        }
        Action::Disable {
            ref member,
            ref socket,
        }
        | Action::Enable {
            ref member,
            ref socket,
        } => {
            let reply: serde_json::Value = call(
                socket,
                Request::SetDeny {
                    member: member.clone(),
                    deny: matches!(action, Action::Disable { .. }),
                },
            )
            .await?;
            println!("{reply}");
            Ok(())
        }
        Action::ActivityExport { ref socket } | Action::EntitlementExport { ref socket } => {
            live_platform()?;
            let mut after = 0;
            loop {
                let request = if matches!(action, Action::EntitlementExport { .. }) {
                    Request::Entitlements { after }
                } else {
                    Request::Activity { after }
                };
                let page: Page = call(socket, request).await?;
                for row in page.entries {
                    println!("{row}");
                }
                let Some(last) = page.last else {
                    return Ok(());
                };
                if last <= after {
                    return Err("directory_unavailable");
                }
                after = last;
            }
        }
        Action::Render {
            members,
            policy,
            output,
        } => {
            let snapshot = directory_policy::validate(&read(&members)?, &read(&policy)?)?;
            let data =
                serde_json::to_vec_pretty(&snapshot).map_err(|_| "invalid_directory_input")?;
            fs::create_dir(&output)
                .and_then(|()| fs::write(output.join("directory.json"), data))
                .map_err(|_| "cannot_write_directory_render")
        }
    }
}
#[tokio::main]
async fn main() {
    if let Err(code) = run(Args::parse().action).await {
        eprintln!("{code}");
        std::process::exit(1);
    }
}
