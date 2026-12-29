//! Core-managed handler for an ACP v1 agent command.
#[path = "acp_client/relay.rs"]
mod relay;
#[path = "acp_client/serve.rs"]
mod serve;

use clap::{Parser, builder::TypedValueParser};
use shellboy_cgi::acp_client::handler::runtime::AgentCommand;
use std::{ffi::OsString, io, path::Path, process::Command};

type Environment = Vec<(OsString, OsString)>;

#[derive(Parser)]
#[command(
    name = "shellboy-acp-client",
    version,
    about = "Run a Core-managed ACP agent command",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/docs/acp-client.md\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Args {
    /// Matching Shellboy executable for the owner-launched relay.
    #[arg(long, default_value = "shellboy")]
    shellboy: OsString,
    /// Remove an inherited environment variable from the ACP agent (repeatable).
    #[arg(long, value_name = "NAME", value_parser = clap::builder::OsStringValueParser::new().try_map(|name| env_name(&name)))]
    unset_env: Vec<OsString>,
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

fn env_name(name: &std::ffi::OsStr) -> Result<OsString, &'static str> {
    if name.is_empty()
        || name
            .as_encoded_bytes()
            .iter()
            .any(|b| matches!(b, 0 | b'='))
    {
        return Err("Expected an environment variable name, not a NAME=VALUE assignment");
    }
    Ok(name.into())
}

fn agent_environment(inherited: Environment, unset: &[OsString]) -> Environment {
    // Command applies the platform's environment key semantics, including Windows case folding.
    let mut env = Command::new("");
    env.env_clear()
        .envs(inherited.into_iter().filter(|(key, _)| {
            !key.to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("SHELLBOY_")
                || key.eq_ignore_ascii_case("SHELLBOY_DATA_DIR")
        }));
    for name in unset {
        env.env_remove(name);
    }
    env.get_envs()
        .filter_map(|(name, value)| Some((name.into(), value?.into())))
        .collect()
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
    let env = agent_environment(std::env::vars_os().collect(), &args.unset_env);
    serve::run(
        owner,
        AgentCommand {
            argv: args.agent,
            env,
        },
    )
    .await
}

#[cfg(test)]
mod env_tests {
    use super::*;
    use shellboy_cgi::acp_client::{Launch, check};

    #[tokio::test]
    async fn fake_agent_lacks_only_the_named_environment_variables() {
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("scenario.json");
        let audit = root.path().join("audit.jsonl");
        std::fs::write(&script, r#"{"prompts":{},"environmentWitness":true}"#).unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
        let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let argv = vec![python, fixture.into()];
        let first = if cfg!(windows) {
            "test_remove_first"
        } else {
            "TEST_REMOVE_FIRST"
        };
        let parsed = Args::try_parse_from([
            "handler",
            "--unset-env",
            first,
            "--unset-env",
            "TEST_REMOVE_SECOND",
            "--",
            "agent",
        ])
        .unwrap();
        let mut inherited: Environment = std::env::vars_os()
            .filter(|(key, _)| {
                ["PATH", "SystemRoot", "WINDIR"]
                    .iter()
                    .any(|name| key.eq_ignore_ascii_case(name))
            })
            .collect();
        inherited.extend([
            ("TEST_REMOVE_FIRST".into(), "fixture".into()),
            ("TEST_REMOVE_SECOND".into(), "fixture".into()),
            ("TEST_KEEP".into(), "fixture".into()),
        ]);
        let mut env = agent_environment(inherited, &parsed.unset_env);
        env.extend([
            ("SHELLBOY_FAKE_ACP_SCRIPT".into(), script.into()),
            ("SHELLBOY_FAKE_ACP_AUDIT".into(), audit.clone().into()),
        ]);
        let observed = check(Launch::new(&argv, &env), async {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            shellboy_cgi::acp_client::CheckCutoff::BudgetExpired
        })
        .await;
        assert!(observed.version_ok && observed.cleanup_ok == Some(true));
        let record = std::fs::read_to_string(audit)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|row| row.get("environmentWitness").is_some())
            .unwrap();
        assert_eq!(
            record["environmentWitness"],
            serde_json::json!({"firstPresent": false, "secondPresent": false, "otherIntact": true})
        );
    }
}
