use super::{
    Args, Output, Result, notice_update, read_saved_answer, saved_answer_update, send, string,
};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

const REPLAY_BEFORE: &str = "63";

fn cwd(value: &Value) -> Result<&str> {
    let path = string(value, "cwd")?;
    if !Path::new(path).is_absolute() {
        return Err("Session cwd must be absolute".into());
    }
    Ok(path)
}

fn lexical(path: &str) -> PathBuf {
    let mut result = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other),
        }
    }
    result
}

pub async fn list(args: &Args, p: &Value) -> Result<Value> {
    let default_cwd;
    let dir = if p["cwd"].is_null() {
        default_cwd = std::env::current_dir().map_err(|_| "Cannot read ACP launch cwd")?;
        default_cwd.to_str().ok_or("ACP launch cwd is not UTF-8")?
    } else {
        cwd(p)?
    };
    let mut query = vec!["thread", "list", "--cwd", dir, "--limit", "32"];
    if !p["cursor"].is_null() {
        query.extend(["--cursor", string(p, "cursor")?]);
    }
    let page = args.cli(&query, None).await?;
    let rows = page["items"].as_array().ok_or("Missing Thread list")?;
    let sessions = rows
        .iter()
        .map(|row| {
            let mut session = json!({"sessionId":string(row, "thread_id")?, "cwd":cwd(row)?});
            if let Some(title) = row["title"].as_str() {
                session["title"] = json!(title);
            }
            if let Some(time) = row["updated_at"].as_str() {
                session["updatedAt"] = json!(time);
            }
            Ok(session)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut response = json!({"sessions":sessions});
    if let Some(cursor) = page["next_cursor"].as_str() {
        response["nextCursor"] = json!(cursor);
    }
    Ok(response)
}

pub async fn existing(args: &Args, p: &Value, thread: &str) -> Result<PathBuf> {
    let dir = cwd(p)?;
    let saved = args
        .cli(&["thread", "get", "--thread", thread], None)
        .await?;
    if saved["thread_id"] != thread
        || !saved["archived_at"].is_null()
        || lexical(cwd(&saved)?) != lexical(dir)
    {
        return Err("Thread is not available in this project".into());
    }
    Ok(PathBuf::from(cwd(&saved)?))
}

async fn update(out: &Output, thread: &str, update: Value) -> Result<()> {
    send(out, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":thread,"update":update}})).await
}

pub async fn replay(args: &Args, out: &Output, thread: &str, notices: bool) -> Result<()> {
    let cut = args
        .cli(
            &[
                "history",
                "window",
                "--thread",
                thread,
                "--before",
                REPLAY_BEFORE,
                "--after",
                "0",
                "--excerpt-chars",
                "2048",
            ],
            None,
        )
        .await?;
    if cut["thread_id"] != thread {
        return Err("History belongs to another Thread".into());
    }
    let rows = cut["items"].as_array().ok_or("Missing History rows")?;
    let earlier = rows
        .first()
        .and_then(|row| row["selection"]["ordinal"].as_u64())
        .is_some_and(|n| n != 0);
    let mut shortened = false;
    for row in rows {
        let kind = row["kind"].as_str();
        if !matches!(kind, Some("user" | "assistant_response")) {
            continue;
        }
        if row["excerpt_omitted"] == true {
            shortened = true;
            continue;
        }
        let id = string(row, "node_id")?;
        if kind == Some("assistant_response") {
            // Generic History excerpts may render tool arguments for tool-only nodes.
            let body = read_saved_answer(args, id, "8192").await?;
            let text = body["text"].as_str().ok_or("Missing saved answer text")?;
            let end = text.char_indices().nth(2048).map_or(text.len(), |(i, _)| i);
            shortened |= end < text.len() || !body["next_cursor"].is_null();
            if !text.is_empty() {
                update(out, thread, saved_answer_update(id, &text[..end])).await?;
            }
        } else {
            shortened |= row["excerpt_truncated"] == true;
            if let Some(text) = row["excerpt"].as_str().filter(|s| !s.is_empty()) {
                update(out, thread, json!({"sessionUpdate":"user_message_chunk","messageId":id,"content":{"type":"text","text":text}})).await?;
            }
        }
    }

    if earlier || shortened {
        update(
            out,
            thread,
            notice_update(
                notices,
                "info",
                "Earlier history and full messages are in Shellboy",
            ),
        )
        .await?;
    }
    Ok(())
}
