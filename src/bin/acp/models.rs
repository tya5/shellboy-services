//! Core-backed ACP v1 model selection and session-scoped publication.
use super::{Args, ExchangeError, Output, response, rpc_error, send_frame, string};
use serde_json::{Value, json};
use std::sync::Arc;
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

pub struct Publisher(watch::Sender<Arc<()>>);

impl Publisher {
    pub fn new(args: Args, thread: String, out: Output) -> Self {
        let (trigger, mut triggers) = watch::channel(Arc::new(()));
        tokio::spawn(async move {
            if triggers.changed().await.is_err() {
                return;
            }
            loop {
                // Only the watch slot owns the lifetime. Replacement also retires
                // a frame already queued but not yet admitted by the writer.
                let lifetime = Arc::downgrade(&triggers.borrow_and_update());
                let publish = async {
                    let config_options = snapshot(&args, &thread).await;
                    send_frame(&out, json!({"jsonrpc":"2.0","method":"session/update","params":{
                        "sessionId":thread,"update":{"sessionUpdate":"config_option_update","configOptions":config_options}
                    }}), Some(lifetime)).await
                };
                tokio::select! {
                    biased;
                    changed = triggers.changed() => {
                        if changed.is_err() { break; }
                    }
                    result = publish => {
                        if result.is_err() || triggers.changed().await.is_err() { break; }
                    }
                }
            }
        });
        Self(trigger)
    }

    pub fn refresh(&self) {
        self.0.send_replace(Arc::new(()));
    }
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
    let envelope = Args::receipt(child, None)
        .await
        .map_err(|error| Failure::Bridge(error.into()))?;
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
        .map_err(|error| match error {
            ExchangeError::Mismatch(error) => Failure::Bridge(if error.not_applied {
                error.guidance
            } else {
                format!(
                    "{} Shellboy model change outcome is unknown; the write was not retried.",
                    error.guidance
                )
            }),
            ExchangeError::Other(_) => Failure::Unknown,
        })?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write_output;
    use tokio::{io::AsyncReadExt, sync::mpsc};

    #[tokio::test]
    async fn superseded_selector_is_not_written_from_the_queue() {
        let (tx, rx) = mpsc::channel(2);
        let generation = Arc::new(1);
        let output = Output {
            tx,
            generation: Some(Arc::downgrade(&generation)),
        };
        let (trigger, triggers) = watch::channel(Arc::new(()));
        let publisher = Publisher(trigger);
        let old = Arc::downgrade(&triggers.borrow());
        let stale = json!({"method":"session/update","params":{"update":{"sessionUpdate":"config_option_update","configOptions":[]}}});
        send_frame(&output, stale, Some(old)).await.unwrap();

        // Supersede the queued frame while the session is still alive and before
        // the writer admits it, just as under stdout backpressure.
        publisher.refresh();
        let latest = Arc::downgrade(&triggers.borrow());
        let fresh = json!({"method":"session/update","params":{"update":{"sessionUpdate":"config_option_update","configOptions":options(&["new".into()], "new")}}});
        send_frame(&output, fresh.clone(), Some(latest))
            .await
            .unwrap();
        drop(output);
        let (writer, mut reader) = tokio::io::duplex(1024);
        write_output(writer, rx).await.unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), fresh);
    }
}
