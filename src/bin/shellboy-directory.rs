//! Compile local directory policy into staged views and restricted-SSH route configs.

#[path = "team/live.rs"]
mod live;
#[path = "team/render.rs"]
mod render;
#[path = "team/scim.rs"]
mod scim;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    Render {
        #[arg(long)]
        members: PathBuf,
        #[arg(long)]
        policy: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    Publish {
        #[command(flatten)]
        location: live::Location,
        #[arg(long)]
        actor: String,
    },
    Disable {
        member: String,
        #[command(flatten)]
        location: live::Location,
        #[arg(long)]
        actor: String,
    },
    Enable {
        member: String,
        #[command(flatten)]
        location: live::Location,
        #[arg(long)]
        actor: String,
    },
    Serve {
        #[command(flatten)]
        location: live::Location,
        #[arg(long)]
        listen: std::net::SocketAddr,
        #[arg(long)]
        token_file: Option<PathBuf>,
        #[arg(long)]
        token_env: Option<String>,
        #[arg(long)]
        actor: String,
    },
}

#[derive(Debug)]
struct UnsupportedLivePlatform;

impl std::fmt::Display for UnsupportedLivePlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unsupported_platform: live directory mode requires Linux or macOS")
    }
}

impl std::error::Error for UnsupportedLivePlatform {}

impl Action {
    fn check_platform(&self) -> Result<(), UnsupportedLivePlatform> {
        if cfg!(any(target_os = "linux", target_os = "macos"))
            || matches!(self, Self::Render { .. })
        {
            Ok(())
        } else {
            Err(UnsupportedLivePlatform)
        }
    }
}

#[tokio::main]
async fn main() {
    let action = Args::parse().command;
    if let Err(error) = action.check_platform() {
        eprintln!("{error}");
        std::process::exit(1);
    }
    if let Err(error) = run(action, &live::sync_parent).await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

async fn run(
    action: Action,
    sync: &impl Fn(&std::path::Path) -> shellboy_cgi::team_directory::Result<()>,
) -> live::OpenResult<()> {
    match action {
        Action::Render {
            members,
            policy,
            output,
        } => render::render(&members, &policy, &output).map_err(Into::into),
        Action::Publish { location, actor } => location.lock_with_sync(sync).and_then(|locked| {
            let source = locked.source.clone();
            locked.write(source, &actor, "publish").map_err(Into::into)
        }),
        Action::Disable {
            ref member,
            ref location,
            ref actor,
        }
        | Action::Enable {
            ref member,
            ref location,
            ref actor,
        } => location.lock_with_sync(sync).and_then(|locked| {
            locked
                .admin(member, matches!(action, Action::Enable { .. }), actor)
                .map_err(Into::into)
        }),
        Action::Serve {
            location,
            listen,
            token_file,
            token_env,
            actor,
        } => {
            scim::serve(
                location,
                listen,
                token_file.as_deref(),
                token_env.as_deref(),
                actor,
            )
            .await
        }
    }
}
