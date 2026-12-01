//! Stdio offers owned by a single ACP session. No global config writes.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
pub struct Offer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<Env>,
}

#[derive(Deserialize, Serialize)]
pub struct Env {
    pub name: String,
    pub value: String,
}

fn offers(value: Option<&serde_json::Value>) -> Result<Vec<Offer>, &'static str> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let servers = value.as_array().ok_or("Invalid ACP MCP server list")?;
    let mut offers = Vec::new();
    let mut names = BTreeSet::new();
    for server in servers {
        match server.get("type").and_then(serde_json::Value::as_str) {
            Some("http" | "sse") => continue,
            Some("stdio") | None
                if server.is_object()
                    && (server.get("type").is_none() || server["type"] == "stdio") => {}
            _ => return Err("Invalid ACP MCP transport"),
        }
        let offer: Offer =
            serde_json::from_value(server.clone()).map_err(|_| "Invalid ACP stdio MCP server")?;
        if offer.name.is_empty()
            || offer.name.chars().any(char::is_control)
            || !names.insert(offer.name.clone())
            || offer.command.is_empty()
            || offer.command.contains('\0')
            || offer.args.iter().any(|arg| arg.contains('\0'))
            || environment(&offer).is_none()
        {
            return Err("Invalid ACP stdio MCP server");
        }
        offers.push(offer);
    }
    Ok(offers)
}

pub fn environment(offer: &Offer) -> Option<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for env in &offer.env {
        if env.name.is_empty()
            || env.name.contains(['=', '\0'])
            || env.value.contains('\0')
            || values.insert(env.name.clone(), env.value.clone()).is_some()
        {
            return None;
        }
    }
    Some(values)
}

pub const OFFERS_TOO_LARGE: &str = "mcp_offers_too_large";

/// Keep a bounded MCP refusal in the session rather than refusing session/new.
pub fn reply(value: Option<&serde_json::Value>) -> Result<serde_json::Value, &'static str> {
    let result = serde_json::json!({"ok": true, "servers": offers(value)?});
    let bytes = serde_json::to_vec(&result).map_err(|_| "Cannot encode ACP MCP offers")?;
    if bytes.len() >= crate::editor_channel::FRAME {
        return Ok(crate::editor_channel::failure(OFFERS_TOO_LARGE));
    }
    Ok(result)
}
