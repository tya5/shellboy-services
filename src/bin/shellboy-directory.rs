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

#[tokio::main]
async fn main() {
    let action = Args::parse().command;
    let result = match action {
        Action::Render {
            members,
            policy,
            output,
        } => render::render(&members, &policy, &output),
        Action::Publish { location, actor } => location.lock().and_then(|locked| {
            let source = locked.source.clone();
            locked.write(source, &actor, "publish")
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
        } => location.lock().and_then(|locked| {
            locked.admin(member, matches!(action, Action::Enable { .. }), actor)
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
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
