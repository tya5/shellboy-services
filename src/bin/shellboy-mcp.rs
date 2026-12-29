#[path = "mcp/http.rs"]
mod http;

use clap::{Parser, Subcommand};
use serde::Deserialize;
use serde_json::{Value, json};
use shellboy_cgi::mcp_endpoint::Endpoint;
use std::{
    fs,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

#[derive(Parser)]
#[command(
    name = "shellboy-mcp",
    version,
    about = "Use configured MCP servers as one-shot CLI commands",
    after_help = "Docs: https://github.com/tya5/shellboy-services/blob/main/README.md#mcp-servers-as-cli-tools\nRepository: https://github.com/tya5/shellboy-services"
)]
struct Cli {
    #[arg(long)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    #[command(visible_alias = "list")]
    ListServers,
    #[command(visible_alias = "tools")]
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

struct Config {
    servers: Vec<ServerConfig>,
}

#[derive(Deserialize)]
struct UserConfig {
    servers: Vec<UserServer>,
}

#[derive(Deserialize)]
struct UserServer {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default, rename = "type")]
    transport: UserTransport,
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    env_allow: Vec<String>,
    url: Option<url::Url>,
    headers: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum UserTransport {
    #[default]
    Stdio,
    Http,
}

struct ServerConfig {
    name: String,
    version: String,
    transport: Transport,
}

enum Transport {
    Stdio {
        command: Vec<String>,
        source: Source,
    },
    Http(Endpoint),
}

enum Source {
    User(Vec<String>),
    #[cfg(unix)]
    Editor(std::collections::BTreeMap<String, String>),
}

#[derive(Clone, Copy)]
enum Diagnostics {
    Detailed,
    #[cfg(unix)]
    Quiet,
}

impl Diagnostics {
    fn detailed(self) -> bool {
        matches!(self, Self::Detailed)
    }

    fn report<T>(self, result: io::Result<T>) -> io::Result<T> {
        if self.detailed() {
            result
        } else {
            result.map_err(|error| {
                if error
                    .get_ref()
                    .is_some_and(|cause| cause.is::<NegotiationError>())
                {
                    error
                } else {
                    io::Error::other("ACP MCP request failed")
                }
            })
        }
    }
}

impl Source {
    fn allow_list(&self) -> &[String] {
        match self {
            Self::User(keys) => keys,
            #[cfg(unix)]
            Self::Editor(_) => &[],
        }
    }

    fn configure(&self, child: &mut Command, argv: &[String]) -> io::Result<Diagnostics> {
        match self {
            Self::User(keys) => {
                for key in keys {
                    let value = std::env::var_os(key).ok_or_else(|| {
                        io::Error::other(format!(
                            "required allow-listed environment variable is unset: {key}"
                        ))
                    })?;
                    child.env(key, value);
                }
                let text = serde_json::to_string(argv).expect("string array serializes");
                eprintln!("Command: {text}");
                child.stderr(Stdio::inherit());
                Ok(Diagnostics::Detailed)
            }
            #[cfg(unix)]
            Self::Editor(env) => {
                child.envs(env).stderr(Stdio::null());
                Ok(Diagnostics::Quiet)
            }
        }
    }
}

impl Config {
    fn load(path: &PathBuf) -> io::Result<Self> {
        let bytes = fs::read(path)?;
        let config: UserConfig = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let mut names = std::collections::BTreeSet::new();
        let mut servers = Vec::new();
        for server in config.servers {
            if server.name.is_empty() || !names.insert(server.name.clone()) {
                return Err(io::Error::other("server names must be nonempty and unique"));
            }
            if matches!(server.transport, UserTransport::Http) {
                if !server.command.is_empty() || !server.env_allow.is_empty() {
                    return Err(io::Error::other(
                        "MCP HTTP config does not accept stdio fields",
                    ));
                }
                let endpoint = Endpoint::new(
                    server
                        .url
                        .ok_or_else(|| io::Error::other("MCP HTTP config requires a URL"))?,
                    server.headers.unwrap_or_default().into_iter().collect(),
                )
                .map_err(io::Error::other)?;
                servers.push(ServerConfig {
                    name: server.name,
                    version: if server.version.is_empty() {
                        "http".into()
                    } else {
                        server.version
                    },
                    transport: Transport::Http(endpoint),
                });
                continue;
            }
            if server.url.is_some() || server.headers.is_some() {
                return Err(io::Error::other(
                    "MCP stdio config does not accept HTTP fields",
                ));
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
            servers.push(ServerConfig {
                name: server.name,
                version: server.version,
                transport: Transport::Stdio {
                    command: server.command,
                    source: Source::User(server.env_allow),
                },
            });
        }
        Ok(Self { servers })
    }

    #[cfg(unix)]
    async fn add_session(&mut self) -> io::Result<()> {
        use shellboy_cgi::{editor_channel, session_mcp};
        let mut reply =
            match editor_channel::request(json!({"method": "mcp_servers", "params": {}})).await {
                Err("no_editor") => return Ok(()),
                Ok(reply) if reply["ok"] == true => reply,
                Ok(reply) if reply["error"]["code"] == session_mcp::OFFERS_TOO_LARGE => {
                    return Err(io::Error::other(
                        "ACP MCP offers exceed the editor channel control frame limit",
                    ));
                }
                _ => return Err(io::Error::other("Cannot read ACP MCP offers")),
            };
        let offers: Vec<session_mcp::Offer> = serde_json::from_value(reply["servers"].take())
            .map_err(|_| io::Error::other("Invalid ACP MCP offers"))?;
        for offer in offers {
            if self.servers.iter().any(|server| server.name == offer.name) {
                return Err(io::Error::other(
                    "MCP server name is present in both user and ACP session config",
                ));
            }
            self.servers.push(ServerConfig {
                name: offer.name,
                version: "editor-session".into(),
                transport: match offer.transport {
                    session_mcp::Transport::Stdio { command, env } => Transport::Stdio {
                        command,
                        source: Source::Editor(env),
                    },
                    session_mcp::Transport::Http { endpoint } => Transport::Http(endpoint),
                },
            });
        }
        Ok(())
    }

    fn server(&self, name: &str) -> io::Result<&ServerConfig> {
        self.servers
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| io::Error::other(format!("unknown MCP server: {name}")))
    }
}

const MCP_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

fn initialize_request() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSIONS[0],
            "capabilities": {},
            "clientInfo": {
                "name": "shellboy-mcp",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    })
}

#[derive(Debug)]
enum NegotiationError {
    InvalidVersion,
    UnsupportedVersion {
        requested: &'static str,
        selected: String,
    },
}

impl std::fmt::Display for NegotiationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidVersion => write!(
                f,
                "mcp_invalid_protocol_version: expected a date-form protocolVersion (requested {})",
                MCP_PROTOCOL_VERSIONS[0]
            ),
            Self::UnsupportedVersion {
                requested,
                selected,
            } => write!(
                f,
                "mcp_unsupported_protocol_version: requested {requested}, server selected {selected}"
            ),
        }
    }
}

impl std::error::Error for NegotiationError {}

fn negotiated_version(response: &Value) -> io::Result<&'static str> {
    let invalid = |cause| io::Error::new(io::ErrorKind::InvalidData, cause);
    let selected = response
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(NegotiationError::InvalidVersion))?;
    if let Some(version) = MCP_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|version| *version == selected)
    {
        return Ok(version);
    }
    // Diagnostics may expose a version date, not arbitrary server-provided text.
    let bytes = selected.as_bytes();
    if bytes.len() != 10
        || !bytes.iter().enumerate().all(|(i, byte)| {
            if matches!(i, 4 | 7) {
                *byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
    {
        return Err(invalid(NegotiationError::InvalidVersion));
    }
    Err(invalid(NegotiationError::UnsupportedVersion {
        requested: MCP_PROTOCOL_VERSIONS[0],
        selected: selected.into(),
    }))
}

struct Session {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
}

fn is_reply_for(message: &Value, id: u64) -> bool {
    message.get("method").is_none() && message["id"].as_u64() == Some(id)
}

impl Session {
    fn start(command: &[String], source: &Source) -> io::Result<(Self, Diagnostics)> {
        let (program, args) = command
            .split_first()
            .ok_or_else(|| io::Error::other("Missing MCP executable"))?;
        let mut child_command = Command::new(program);
        child_command
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let diagnostics = source.configure(&mut child_command, command)?;
        let mut child = diagnostics.report(child_command.spawn())?;
        let input = BufWriter::new(child.stdin.take().expect("piped MCP stdin"));
        let output = BufReader::new(child.stdout.take().expect("piped MCP stdout"));
        Ok((
            Self {
                child,
                input,
                output,
            },
            diagnostics,
        ))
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
            if let Some(method) = message.get("method") {
                if let Some(id) = message.get("id") {
                    let response = if method == "ping" {
                        json!({"jsonrpc":"2.0","id":id,"result":{}})
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                    };
                    self.send(&response)?;
                }
            } else if is_reply_for(&message, expected) {
                if let Some(error) = message.get("error") {
                    return Err(io::Error::other(format!("MCP error: {error}")));
                }
                return message.get("result").cloned().ok_or_else(|| {
                    io::Error::other("MCP stdio response omitted both result and error")
                });
            }
        }
    }

    fn initialize(&mut self, report_version: bool) -> io::Result<()> {
        self.send(&initialize_request())?;
        let response = self.receive_id(1)?;
        let server_version = negotiated_version(&response)?;
        if report_version {
            eprintln!("Negotiated MCP protocol: {server_version}");
        }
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

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shellboy-mcp: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> io::Result<()> {
    let config = match cli.config {
        Some(path) => Config::load(&path)?,
        None => Config {
            servers: Vec::new(),
        },
    };
    #[cfg(unix)]
    let config = {
        let mut config = config;
        if std::env::var_os("SHELLBOY_THREAD_ID").is_some() {
            config.add_session().await?;
        }
        config
    };
    match cli.command {
        Action::ListServers => {
            for server in config.servers {
                println!("{}\t{}", server.name, server.version);
            }
        }
        Action::Status => {
            for server in config.servers {
                let keys = match &server.transport {
                    Transport::Stdio { source, .. } => source.allow_list(),
                    Transport::Http(_) => &[],
                };
                let missing: Vec<_> = keys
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
            let result = invoke(server, 2, "tools/list", json!({})).await?;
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
            let result = invoke(server, 2, "tools/list", json!({})).await?;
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
            let result = invoke(
                server,
                3,
                "tools/call",
                json!({"name":tool,"arguments":arguments}),
            )
            .await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).map_err(io::Error::other)?
            );
        }
    }
    Ok(())
}

async fn invoke(server: &ServerConfig, id: u64, method: &str, params: Value) -> io::Result<Value> {
    let (command, source) = match &server.transport {
        Transport::Http(endpoint) => {
            return http::invoke(&server.name, endpoint, method, params).await;
        }
        Transport::Stdio { command, source } => (command, source),
    };
    let (mut session, diagnostics) = Session::start(command, source)?;
    let result = session
        .initialize(diagnostics.detailed())
        .and_then(|()| session.request(id, method, params));
    let finish = session.finish();
    diagnostics.report(result.and_then(|value| finish.map(|()| value)))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
