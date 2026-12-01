//! Thread model state and the stable ACP v1 selector projected from it.
use super::{Args, response, rpc_error, string};
use serde_json::{Value, json};
use tokio::process::Child;

pub enum ThreadModel {
    Known(String),
    Pending { previous: String, target: String },
}

impl ThreadModel {
    pub fn selector(&self, catalogue: Option<&[String]>) -> Value {
        let current = match self {
            Self::Known(model) => model,
            Self::Pending { target, .. } => target,
        };
        let Some(catalogue) = catalogue else {
            return json!([]);
        };
        let options: Vec<_> = catalogue
            .iter()
            .map(|name| json!({"value":name,"name":name}))
            .collect();
        json!([{"id":"model","name":"Model","category":"model","type":"select",
            "currentValue":current,"options":options}])
    }

    pub fn dispatch(&mut self, args: &Args, thread: &str, target: String) -> ModelResult<Child> {
        let Self::Known(previous) = self else {
            return Err(Failure::Bridge("This Thread is changing its model".into()));
        };
        let option = format!("--model={target}");
        let child = args
            .dispatch(&["thread", "set", "--thread", thread, &option])
            .map_err(Failure::Bridge)?;
        *self = Self::Pending {
            previous: std::mem::take(previous),
            target,
        };
        Ok(child)
    }

    pub fn settle(&mut self, receipt: ModelResult<String>) -> ModelResult<()> {
        let Self::Pending { previous, .. } = self else {
            unreachable!("write without pending state")
        };
        match receipt {
            Ok(saved) => {
                *self = Self::Known(saved);
                Ok(())
            }
            Err(error) => {
                *self = Self::Known(std::mem::take(previous));
                Err(error)
            }
        }
    }
}

pub type ModelResult<T> = std::result::Result<T, Failure>;

pub enum Failure {
    Invalid,
    Core(Value),
    Bridge(String),
}

impl Failure {
    pub fn reply(self, id: Value) -> Value {
        match self {
            Self::Invalid => rpc_error(id, -32602, "Invalid model selection"),
            Self::Core(error) => json!({"jsonrpc":"2.0","id":id,"error":{
                "code":-32000,"message":error["message"],"data":error
            }}),
            Self::Bridge(error) => response(id, Err(error)),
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

pub async fn saved_model(child: Child) -> ModelResult<String> {
    string(&receipt(child).await?, "model")
        .map(str::to_owned)
        .map_err(Failure::Bridge)
}
