//! Compile local directory policy into staged views and restricted-SSH route configs.

#[path = "team/render.rs"]
mod render;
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
}

fn main() {
    let Action::Render {
        members,
        policy,
        output,
    } = Args::parse().command;
    match render::render(&members, &policy, &output) {
        Ok(()) => {
            println!("Directory staging rendered; install through your existing admin process.")
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
