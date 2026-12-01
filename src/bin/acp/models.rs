//! Core-backed ACP v1 model selection and session-scoped publication.
use super::{Args, Output, response, rpc_error, send, string};
use serde_json::{Value, json};
use tokio::{process::Child, sync::watch};

fn options(catalogue: &[String], current: &str) -> Value {
    let options: Vec<_> = catalogue
        .iter()
        .map(|name| json!({"value":name,"name":name}))
        .collect();
    json!([{"id":"model","name":"Model","category":"model","type":"select",
        "currentValue":current,"options":options}])
}

async fn snapshot(args: &Args, thread: &str) -> Value {
    let Ok(catalogue) = catalogue(args, thread).await else {
        return json!([]);
    };
    let Ok(saved) = args.cli(&["thread", "get", "--thread", thread], None).await else {
        return json!([]);
    };
    match string(&saved, "model") {
        Ok(model) => options(&catalogue, model),
        Err(_) => json!([]),
    }
}

pub struct InitialPublication {
    pub id: Value,
    pub new: bool,
    pub notice: Option<Value>,
}

pub fn publisher(
    args: Args,
    thread: String,
    out: Output,
    scoped: Output,
    initial: InitialPublication,
    mut triggers: watch::Receiver<()>,
) {
    tokio::spawn(async move {
        let mut initial = Some(initial);
        loop {
            let publish = async {
                let config_options = snapshot(&args, &thread).await;
                if let Some(first) = &initial {
                    let mut result = json!({"configOptions":config_options});
                    if first.new {
                        result["sessionId"] = json!(thread);
                    }
                    send(&out, response(first.id.clone(), Ok(result))).await
                } else {
                    send(&scoped, json!({"jsonrpc":"2.0","method":"session/update","params":{
                        "sessionId":thread,"update":{"sessionUpdate":"config_option_update","configOptions":config_options}
                    }})).await
                }
            };
            // A newer trigger cancels the read (or pending enqueue), not a Core write.
            tokio::select! {
                biased;
                changed = triggers.changed() => {
                    if changed.is_ok() { continue; }
                    if let Some(first) = initial.take() {
                        let _ = send(&out, response(first.id, Err("ACP session closed".into()))).await;
                    }
                    break;
                }
                result = publish => if result.is_err() { break; },
            }
            if let Some(first) = initial.take()
                && let Some(notice) = first.notice
                && send(&scoped, notice).await.is_err()
            {
                break;
            }
            if triggers.changed().await.is_err() {
                break;
            }
        }
    });
}

pub type ModelResult<T> = std::result::Result<T, Failure>;

pub enum Failure {
    Invalid,
    Core(Value),
    Bridge(String),
    Unknown,
}

impl Failure {
    pub fn reply(self, id: Value) -> Value {
        match self {
            Self::Invalid => rpc_error(id, -32602, "Invalid model selection"),
            Self::Core(error) => json!({"jsonrpc":"2.0","id":id,"error":{
                "code":-32000,"message":error["message"],"data":error
            }}),
            Self::Bridge(error) => response(id, Err(error)),
            Self::Unknown => rpc_error(
                id,
                -32000,
                "Shellboy model change outcome is unknown; the write was not retried",
            ),
        }
    }
}

pub async fn catalogue(args: &Args, thread: &str) -> ModelResult<Vec<String>> {
    let child = args
        .dispatch(&["model", "list", "--thread", thread])
        .map_err(Failure::Bridge)?;
    let result = receipt(child).await?;
    serde_json::from_value(result["models"].clone())
        .map_err(|_| Failure::Bridge("Invalid Shellboy model list".into()))
}

pub async fn validate(args: &Args, thread: &str, target: &str) -> ModelResult<Vec<String>> {
    let options = catalogue(args, thread).await?;
    if !options.iter().any(|value| value == target) {
        return Err(Failure::Invalid);
    }
    Ok(options)
}

async fn receipt(child: Child) -> ModelResult<Value> {
    let envelope = Args::receipt(child, None).await.map_err(Failure::Bridge)?;
    if envelope["ok"] != true {
        return Err(Failure::Core(envelope["error"].clone()));
    }
    Ok(envelope["result"].clone())
}

pub fn dispatch(args: &Args, thread: &str, target: &str) -> ModelResult<Child> {
    let option = format!("--model={target}");
    args.dispatch(&["thread", "set", "--thread", thread, &option])
        .map_err(Failure::Bridge)
}

pub async fn write_reply(child: Child, catalogue: Vec<String>) -> ModelResult<Value> {
    let envelope = Args::receipt(child, None)
        .await
        .map_err(|_| Failure::Unknown)?;
    match envelope["ok"].as_bool() {
        Some(true) => {
            let saved = string(&envelope["result"], "model").map_err(|_| Failure::Unknown)?;
            Ok(json!({"configOptions":options(&catalogue, saved)}))
        }
        Some(false)
            if envelope["error"]["message"].is_string()
                && envelope["error"]["code"].is_string() =>
        {
            Err(Failure::Core(envelope["error"].clone()))
        }
        _ => Err(Failure::Unknown),
    }
}
