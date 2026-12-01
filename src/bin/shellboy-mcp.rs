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
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    #[command(visible_alias = "list")]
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
    version: String,
    command: Vec<String>,
    #[serde(default)]
    env_allow: Vec<String>,
}

struct ServerConfig {
    name: String,
    version: String,
    command: Vec<String>,
    source: Source,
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
            result.map_err(|_| io::Error::other("ACP MCP request failed"))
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
        Ok(Self {
            servers: config
                .servers
                .into_iter()
                .map(|server| ServerConfig {
                    name: server.name,
                    version: server.version,
                    command: server.command,
                    source: Source::User(server.env_allow),
                })
                .collect(),
        })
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
                command: offer.command,
                source: Source::Editor(offer.env),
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

struct Session {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Session {
    fn start(server: &ServerConfig) -> io::Result<(Self, Diagnostics)> {
        let (program, args) = server
            .command
            .split_first()
            .ok_or_else(|| io::Error::other("Missing MCP executable"))?;
        let mut child_command = Command::new(program);
        child_command
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let diagnostics = server
            .source
            .configure(&mut child_command, &server.command)?;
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
            if message.get("id").and_then(Value::as_u64) == Some(expected) {
                if let Some(error) = message.get("error") {
                    return Err(io::Error::other(format!("MCP error: {error}")));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    fn initialize(&mut self, report_version: bool) -> io::Result<()> {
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
                let missing: Vec<_> = server
                    .source
                    .allow_list()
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
    let (mut session, diagnostics) = Session::start(server)?;
    let result = session
        .initialize(diagnostics.detailed())
        .and_then(|()| action(&mut session));
    let finish = session.finish();
    diagnostics.report(result.and_then(|value| finish.map(|()| value)))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
