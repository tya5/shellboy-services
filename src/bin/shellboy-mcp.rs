use clap::{Parser, Subcommand};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

#[derive(Parser)]
#[command(
    version,
    about = "Use configured stdio MCP servers as one-shot CLI commands"
)]
struct Cli {
    #[arg(long)]
    config: PathBuf,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    ListServers,
    ListTools {
        server: String,
    },
    Schema {
        server: String,
        tool: String,
    },
    Call {
        server: String,
        tool: String,
        args: String,
    },
    Status,
}

#[derive(Debug, Deserialize)]
struct Config {
    servers: Vec<ServerConfig>,
}

#[derive(Clone, Debug, Deserialize)]
struct ServerConfig {
    name: String,
    version: String,
    command: Vec<String>,
    #[serde(default)]
    env_allow: Vec<String>,
}

impl Config {
    fn load(path: &PathBuf) -> io::Result<Self> {
        let bytes = fs::read(path)?;
        let config: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let mut names = std::collections::BTreeSet::new();
        for server in &config.servers {
            if server.name.is_empty() || !names.insert(&server.name) {
                return Err(io::Error::other("server names must be nonempty and unique"));
            }
            if server.version.is_empty() || server.version.to_ascii_lowercase().contains("latest") {
                return Err(io::Error::other(format!(
                    "server {} must use an explicit pinned version",
                    server.name
                )));
            }
            if server.command.is_empty()
                || server.command.iter().any(|part| part.contains("@latest"))
            {
                return Err(io::Error::other(format!(
                    "server {} has an empty or unpinned command",
                    server.name
                )));
            }
            let mut allowed = std::collections::BTreeSet::new();
            if server
                .env_allow
                .iter()
                .any(|key| key.is_empty() || !allowed.insert(key))
            {
                return Err(io::Error::other(format!(
                    "server {} has invalid or duplicate env allow-list entries",
                    server.name
                )));
            }
        }
        Ok(config)
    }

    fn server(&self, name: &str) -> io::Result<&ServerConfig> {
        self.servers
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| io::Error::other(format!("unknown MCP server: {name}")))
    }
}

const MCP_PROTOCOL_VERSIONS: &[&str] = &[
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

struct Session {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Session {
    fn start(server: &ServerConfig) -> io::Result<Self> {
        let env_values: Vec<_> = server
            .env_allow
            .iter()
            .map(|key| {
                std::env::var_os(key)
                    .map(|value| (key, value))
                    .ok_or_else(|| {
                        io::Error::other(format!(
                            "required allow-listed environment variable is unset: {key}"
                        ))
                    })
            })
            .collect::<io::Result<_>>()?;
        let command_text = serde_json::to_string(&server.command).expect("string array serializes");
        eprintln!("Command: {command_text}");
        let mut child_command = Command::new(&server.command[0]);
        child_command
            .args(&server.command[1..])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (key, value) in env_values {
            child_command.env(key, value);
        }
        let mut child = child_command.spawn()?;
        let input = BufWriter::new(child.stdin.take().expect("piped MCP stdin"));
        let output = BufReader::new(child.stdout.take().expect("piped MCP stdout"));
        Ok(Self {
            child,
            input,
            output,
        })
    }

    fn send(&mut self, value: &Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.input, value).map_err(io::Error::other)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }

    fn receive_id(&mut self, expected: u64) -> io::Result<Value> {
        loop {
            let mut line = String::new();
            if self.output.read_line(&mut line)? == 0 {
                return Err(io::Error::other(
                    "MCP server closed stdout before its response",
                ));
            }
            let message: Value = serde_json::from_str(line.trim()).map_err(io::Error::other)?;
            if message.get("id").and_then(Value::as_u64) == Some(expected) {
                if let Some(error) = message.get("error") {
                    return Err(io::Error::other(format!("MCP error: {error}")));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    fn initialize(&mut self) -> io::Result<()> {
        let client_version = MCP_PROTOCOL_VERSIONS[0];
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": client_version,
                "capabilities": {},
                "clientInfo": {
                    "name": "shellboy-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        });
        self.send(&initialize)?;
        let response = self.receive_id(1)?;
        let server_version = response
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| io::Error::other("MCP initialize response omitted protocolVersion"))?;
        if !MCP_PROTOCOL_VERSIONS.contains(&server_version) {
            return Err(io::Error::other(format!(
                "MCP server selected unsupported protocol version: {server_version}"
            )));
        }
        eprintln!("Negotiated MCP protocol: {server_version}");
        self.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> io::Result<Value> {
        self.send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        self.receive_id(id)
    }

    fn finish(mut self) -> io::Result<()> {
        drop(self.input);
        let _ = self.child.kill();
        self.child.wait().map(|_| ())
    }
}

fn main() -> std::process::ExitCode {
    match run(Cli::parse()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shellboy-mcp: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> io::Result<()> {
    let config = Config::load(&cli.config)?;
    match cli.command {
        Action::ListServers => {
            for server in config.servers {
                println!("{}\t{}", server.name, server.version);
            }
        }
        Action::Status => {
            for server in config.servers {
                let missing: Vec<_> = server
                    .env_allow
                    .iter()
                    .filter(|key| std::env::var_os(key).is_none())
                    .collect();
                println!(
                    "{}\tversion={}\t{}",
                    server.name,
                    server.version,
                    if missing.is_empty() {
                        "configured".to_owned()
                    } else {
                        format!(
                            "missing env: {}",
                            missing
                                .iter()
                                .map(|s| s.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        )
                    }
                );
            }
        }
        Action::ListTools { server } => {
            let server = config.server(&server)?;
            let result = invoke(server, |session| {
                session.request(2, "tools/list", json!({}))
            })?;
            for tool in result["tools"].as_array().into_iter().flatten() {
                println!(
                    "{}\t{}",
                    tool["name"].as_str().unwrap_or(""),
                    one_line(tool["description"].as_str().unwrap_or(""))
                );
            }
        }
        Action::Schema { server, tool } => {
            let server = config.server(&server)?;
            let result = invoke(server, |session| {
                session.request(2, "tools/list", json!({}))
            })?;
            let schema = result["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|item| item["name"] == tool)
                .map(|item| item["inputSchema"].clone())
                .ok_or_else(|| io::Error::other(format!("unknown tool: {tool}")))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&schema).map_err(io::Error::other)?
            );
        }
        Action::Call { server, tool, args } => {
            let arguments: Value = serde_json::from_str(&args).map_err(io::Error::other)?;
            let server = config.server(&server)?;
            let result = invoke(server, |session| {
                session.request(3, "tools/call", json!({"name":tool,"arguments":arguments}))
            })?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).map_err(io::Error::other)?
            );
        }
    }
    Ok(())
}

fn invoke<T>(
    server: &ServerConfig,
    action: impl FnOnce(&mut Session) -> io::Result<T>,
) -> io::Result<T> {
    let mut session = Session::start(server)?;
    let result = session.initialize().and_then(|()| action(&mut session));
    let finish = session.finish();
    match (result, finish) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
