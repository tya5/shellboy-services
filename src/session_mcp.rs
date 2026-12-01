//! Stdio offers owned by a single ACP session. No global config writes.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
pub struct Offer {
    pub name: String,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Stdio {
    name: String,
    command: String,
    args: Vec<String>,
    env: Vec<Env>,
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
            Some("http" | "sse") => continue,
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
        if name.is_empty()
            || name.chars().any(char::is_control)
            || !names.insert(name.clone())
            || command.is_empty()
            || command.contains('\0')
            || args.iter().any(|arg| arg.contains('\0'))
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
            command: std::iter::once(command).chain(args).collect(),
            env: values,
        });
    }
    Ok(offers)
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
