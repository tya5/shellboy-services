//! Core-managed handler for an ACP v1 agent command.
#[path = "acp_client/relay.rs"]
mod relay;
#[path = "acp_client/serve.rs"]
mod serve;

use clap::Parser;
use shellboy_cgi::acp_client::handler::runtime::AgentCommand;
use std::{
    ffi::{OsStr, OsString},
    io,
    path::Path,
};

const AGENT_CREDENTIALS: [&str; 2] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];
type Environment = Vec<(OsString, OsString)>;

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Matching Shellboy executable for the owner-launched relay.
    #[arg(long, default_value = "shellboy")]
    shellboy: OsString,
    /// Explicitly map a connection-specific environment variable to an ACP credential (NAME=SOURCE).
    #[arg(long, value_name = "NAME=SOURCE")]
    credential_env: Vec<String>,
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

// Keep the ordinary CLI environment, but never select a provider credential by inheritance.
fn agent_environment(inherited: Environment, mappings: &[String]) -> io::Result<Environment> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a supported credential NAME and a separate source variable in --credential-env",
        )
    };
    let mut explicit = Vec::new();
    let mut sources = Vec::new();
    for mapping in mappings {
        let (name, source) = mapping.split_once('=').ok_or_else(invalid)?;
        if !AGENT_CREDENTIALS.contains(&name)
            || source.is_empty()
            || !source
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || source.to_ascii_uppercase().starts_with("SHELLBOY_")
            || AGENT_CREDENTIALS
                .iter()
                .any(|name| source.eq_ignore_ascii_case(name))
            || explicit.iter().any(|(key, _)| key == name)
        {
            return Err(invalid());
        }
        let source = OsStr::new(source);
        let value = inherited
            .iter()
            .find(|(key, _)| key == source || (cfg!(windows) && key.eq_ignore_ascii_case(source)))
            .map(|(_, value)| value)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Configured ACP credential source is missing or empty",
                )
            })?;
        explicit.push((OsString::from(name), value.clone()));
        sources.push(source);
    }
    let mut env: Environment = inherited
        .into_iter()
        .filter(|(key, _)| {
            !AGENT_CREDENTIALS
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
                && !sources
                    .iter()
                    .any(|source| key.eq_ignore_ascii_case(source))
                && (!key
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("SHELLBOY_")
                    || key.eq_ignore_ascii_case("SHELLBOY_DATA_DIR"))
        })
        .collect();
    env.extend(explicit);
    Ok(env)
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
    let env = agent_environment(std::env::vars_os().collect(), &args.credential_env)?;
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
mod credential_tests {
    use super::*;
    use shellboy_cgi::acp_client::{Launch, check};

    #[tokio::test]
    async fn fake_agent_gets_only_the_connection_configured_credential() {
        let root = tempfile::tempdir().unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client/fake_agent.py");
        let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let argv = vec![python, fixture.into()];
        let args = |mapping: Option<&str>| {
            let mut args = vec!["handler"];
            if let Some(mapping) = mapping {
                args.extend(["--credential-env", mapping]);
            }
            args.extend(["--", "agent"]);
            Args::try_parse_from(args).unwrap()
        };
        for (label, mapping) in [
            ("default", None),
            ("explicit", Some("ANTHROPIC_API_KEY=TEST_CONNECTION_KEY")),
        ] {
            let script = root.path().join(format!("{label}.json"));
            let audit = root.path().join(format!("{label}.jsonl"));
            std::fs::write(&script, r#"{"prompts":{},"credentialWitness":true}"#).unwrap();
            let mut inherited: Environment = std::env::vars_os()
                .filter(|(key, _)| {
                    ["PATH", "SystemRoot", "WINDIR"]
                        .iter()
                        .any(|name| key.eq_ignore_ascii_case(name))
                })
                .collect();
            inherited.extend([
                ("anthropic_api_key".into(), "fixture-inherited".into()),
                ("ANTHROPIC_AUTH_TOKEN".into(), "fixture-inherited".into()),
                ("TEST_CONNECTION_KEY".into(), "fixture-explicit".into()),
            ]);
            let mut env = agent_environment(inherited, &args(mapping).credential_env).unwrap();
            env.extend([
                ("SHELLBOY_FAKE_ACP_SCRIPT".into(), script.into()),
                ("SHELLBOY_FAKE_ACP_AUDIT".into(), audit.clone().into()),
            ]);
            let observed = check(
                Launch::new(&argv, &env),
                tokio::time::sleep(std::time::Duration::from_secs(10)),
            )
            .await;
            assert!(observed.version_ok && observed.cleanup_ok == Some(true));
            let record = std::fs::read_to_string(audit)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .find(|row| row.get("credentialWitness").is_some())
                .unwrap();
            assert_eq!(
                record["credentialWitness"],
                serde_json::json!({"apiKeyPresent": mapping.is_some(), "explicitValue": mapping.is_some(), "authTokenPresent": false})
            );
        }
    }
}
