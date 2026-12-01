//! MCP offers owned by a single ACP session. No global config writes.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
pub struct Offer {
    pub name: String,
    #[serde(flatten)]
    pub transport: Transport,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Transport {
    Stdio {
        command: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        #[serde(flatten)]
        endpoint: crate::mcp_endpoint::Endpoint,
    },
}

#[derive(Deserialize)]
struct Stdio {
    name: String,
    command: String,
    args: Vec<String>,
    env: Vec<Env>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct Http {
    name: String,
    url: url::Url,
    headers: Vec<Header>,
}

#[derive(Deserialize)]
struct Env {
    name: String,
    value: String,
}

fn offers(value: Option<&Value>) -> Result<Vec<Offer>, &'static str> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let servers = value.as_array().ok_or("Invalid ACP MCP server list")?;
    let mut offers = Vec::new();
    let mut names = BTreeSet::new();
    for server in servers {
        match server.get("type").and_then(Value::as_str) {
            Some("sse") => continue,
            Some("http") => {
                let Http { name, url, headers } = serde_json::from_value(server.clone())
                    .map_err(|_| "Invalid ACP HTTP MCP server")?;
                let endpoint = crate::mcp_endpoint::Endpoint::new(
                    url,
                    headers.into_iter().map(|h| (h.name, h.value)).collect(),
                )?;
                check_name(&mut names, &name)?;
                offers.push(Offer {
                    name,
                    transport: Transport::Http { endpoint },
                });
                continue;
            }
            Some("stdio") | None
                if server.is_object()
                    && (server.get("type").is_none() || server["type"] == "stdio") => {}
            _ => return Err("Invalid ACP MCP transport"),
        }
        let Stdio {
            name,
            command,
            args,
            env,
        } = serde_json::from_value(server.clone()).map_err(|_| "Invalid ACP stdio MCP server")?;
        check_name(&mut names, &name)?;
        if command.is_empty() || command.contains('\0') || args.iter().any(|arg| arg.contains('\0'))
        {
            return Err("Invalid ACP stdio MCP server");
        }
        let mut values = BTreeMap::new();
        for Env { name, value } in env {
            if name.is_empty()
                || name.contains(['=', '\0'])
                || value.contains('\0')
                || values.insert(name, value).is_some()
            {
                return Err("Invalid ACP stdio MCP environment");
            }
        }
        offers.push(Offer {
            name,
            transport: Transport::Stdio {
                command: std::iter::once(command).chain(args).collect(),
                env: values,
            },
        });
    }
    Ok(offers)
}

fn check_name(names: &mut BTreeSet<String>, name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.chars().any(char::is_control) || !names.insert(name.into()) {
        return Err("Invalid or duplicate ACP MCP server name");
    }
    Ok(())
}

pub const OFFERS_TOO_LARGE: &str = "mcp_offers_too_large";

pub fn empty_reply() -> Value {
    success(&[])
}

fn success(offers: &[Offer]) -> Value {
    json!({"ok": true, "servers": offers})
}

/// Keep a bounded MCP refusal in the session rather than refusing session/new.
pub fn reply(value: Option<&Value>) -> Result<Value, &'static str> {
    Ok(crate::editor_channel::bounded_control_reply(
        success(&offers(value)?),
        OFFERS_TOO_LARGE,
    ))
}
