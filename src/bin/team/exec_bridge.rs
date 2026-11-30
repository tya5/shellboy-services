use super::exec_route::ExecRoute;
use super::{Config, FRAME, Result, body, cli, decode, directory_wire, encode, exact, exchange};
use directory_wire::{ExecEndpoint, Request};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use tokio::process::Command;

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Sender<'a> {
    List { cursor: Option<&'a str> },
    Read { ask: &'a str },
    Reply { ask: &'a str, text: &'a str },
}

async fn call(runtime: &Path, endpoint: &ExecEndpoint, mode: &str, input: Value) -> Result<Value> {
    let mut cmd = Command::new(runtime);
    cmd.args(["exec", "-i", "--", &endpoint.container])
        .arg(&endpoint.binary)
        .arg(mode)
        .arg(&endpoint.config);
    let result = decode(&exchange(cmd, &encode(&input)?, FRAME).await?)?;
    if result.get("blocked").is_some() {
        return Err("container helper refused the exchange");
    }
    Ok(result)
}

impl ExecRoute {
    async fn sender(&self, request: Sender<'_>) -> Result<Value> {
        call(
            &self.runtime,
            &self.sender,
            "exec-sender",
            serde_json::to_value(request).map_err(|_| "invalid sender request")?,
        )
        .await
    }

    async fn receiver(&self, request: Value) -> Result<Value> {
        call(&self.runtime, &self.receiver, "receive-exec-ask", request).await
    }

    async fn relay(&self, id: &str) -> Result<()> {
        // Check that discovery's candidate is still pending for this exact sender route
        // before disclosing the body or giving the receiver work.
        let read = self.sender(Sender::Read { ask: id }).await?;
        let text = read["text"].as_str().ok_or("invalid sender body")?;
        let mut result = self.receiver(json!({"kind":"observe","ask":id})).await?;
        if result == json!({"state":"absent"}) {
            result = self
                .receiver(json!({"kind":"ask","ask":id,"text":text}))
                .await?;
        }
        match result["state"].as_str() {
            Some("pending") => Ok(()),
            Some("replied") => {
                let text = result["text"].as_str().ok_or("invalid receiver reply")?;
                if self.sender(Sender::Reply { ask: id, text }).await? == json!({"accepted":true}) {
                    Ok(())
                } else {
                    Err("sender reply was not confirmed")
                }
            }
            _ => Err("unexpected receiver response"),
        }
    }
}

pub(super) async fn run(socket: &Path) -> Result<()> {
    let route: ExecRoute = directory_wire::call(socket, Request::ExecBinding).await?;
    let mut cursor = None::<String>;
    let mut blocked = false;
    loop {
        // The sender helper's fixed recipient must match the committed binding.
        let page = route
            .sender(Sender::List {
                cursor: cursor.as_deref(),
            })
            .await?;
        if page["recipient"] != route.recipient {
            return Err("sender recipient does not match binding");
        }
        for item in page["items"].as_array().ok_or("invalid pending list")? {
            let id = exact(item["message_id"].as_str()).ok_or("invalid local ask ID")?;
            if let Err(e) = route.relay(id).await {
                eprintln!("{id}: {e}");
                blocked = true;
            }
        }
        match &page["next_cursor"] {
            Value::String(next) if !next.is_empty() && Some(next) != cursor.as_ref() => {
                cursor = Some(next.clone())
            }
            Value::Null => break,
            _ => return Err("invalid pending cursor"),
        }
    }
    if blocked {
        Err("one or more exec exchanges need attention")
    } else {
        Ok(())
    }
}

async fn pending(c: &Config, recipient: &str, id: &str) -> Result<()> {
    let receipt = cli(c, &["message", "get", "--message", id], "", None).await?;
    let receipt = &receipt["result"];
    if receipt["message_id"] != id
        || receipt["named_recipient"] != recipient
        || receipt["reply"]["state"] != "pending"
    {
        return Err("ask is not pending for this recipient");
    }
    Ok(())
}

pub(super) async fn sender(c: &Config, input: Value) -> Result<Value> {
    let recipient = c.bridge_recipient()?;
    let request: Sender<'_> = Sender::deserialize(&input).map_err(|_| "invalid sender frame")?;
    match request {
        Sender::List { cursor } => {
            let mut args = vec!["message", "list", "--awaiting", "--to", recipient];
            if let Some(cursor) = cursor {
                args.extend(["--cursor", cursor]);
            }
            let page = cli(c, &args, "", None).await?;
            let page = &page["result"];
            let items = page["items"]
                .as_array()
                .ok_or("invalid pending list")?
                .iter()
                .map(|x| {
                    exact(x["message_id"].as_str())
                        .map(|id| json!({"message_id":id}))
                        .ok_or("invalid local ask ID")
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"items":items,"next_cursor":page["next_cursor"],"recipient":recipient}))
        }
        Sender::Read { ask } => {
            let id = exact(Some(ask)).ok_or("invalid local ask ID")?;
            pending(c, recipient, id).await?;
            Ok(json!({"text":body(c, id, Config::bound(c.request_bytes)?).await?}))
        }
        Sender::Reply { ask, text } => {
            let id = exact(Some(ask)).ok_or("invalid local ask ID")?;
            if text.len() > Config::bound(c.answer_bytes)? {
                return Err("saved answer exceeds the route byte bound");
            }
            pending(c, recipient, id).await?;
            cli(
                c,
                &["message", "reply", "--message", id, "--text-stdin"],
                text,
                None,
            )
            .await?;
            Ok(json!({"accepted":true}))
        }
    }
}
