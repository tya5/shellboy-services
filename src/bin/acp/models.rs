//! Stable ACP v1 model select over the Core CLI.
use super::{Args, Result, response, rpc_error, string};
use serde_json::{Value, json};
use tokio::sync::oneshot;

pub enum Selection {
    Changed { saved: Value, options: Value },
    Invalid,
    Core(Value),
    Bridge(String),
}

impl Selection {
    pub fn reply(self, id: Value) -> Value {
        match self {
            Self::Changed { options, .. } => response(id, Ok(json!({"configOptions":options}))),
            Self::Invalid => rpc_error(id, -32602, "Invalid model selection"),
            Self::Core(error) => json!({"jsonrpc":"2.0","id":id,"error":{
                "code":-32000,"message":error["message"],"data":error
            }}),
            Self::Bridge(error) => response(id, Err(error)),
        }
    }
}

fn catalogue(result: Value) -> Result<Vec<String>> {
    serde_json::from_value(result["models"].clone())
        .map_err(|_| "Invalid Shellboy model list".into())
}

fn config_options(models: Vec<String>, saved: &Value) -> Result<Value> {
    let options: Vec<_> = models
        .into_iter()
        .map(|name| json!({"value":name,"name":name}))
        .collect();
    Ok(
        json!([{"id":"model","name":"Model","category":"model","type":"select",
        "currentValue":string(saved, "model")?,"options":options}]),
    )
}

async fn discover(args: &Args, thread: &str, saved: &Value) -> Result<Value> {
    let result = args
        .cli(&["model", "list", "--thread", thread], None)
        .await?;
    config_options(catalogue(result)?, saved)
}

// An unavailable catalogue has no options to advertise. It cannot invalidate
// the saved Thread or a successful mutation receipt.
pub async fn options(args: &Args, thread: &str, saved: &Value) -> Value {
    discover(args, thread, saved)
        .await
        .unwrap_or_else(|_| json!([]))
}

// Project the Thread's pending or newly settled model onto the attach catalogue.
pub fn select_current(options: &mut Value, current: &str) {
    if let Some(model) = options.as_array_mut().and_then(|options| {
        options
            .iter_mut()
            .find(|option| option["category"] == "model")
    }) {
        model["currentValue"] = json!(current);
    }
}

pub async fn settled_options(args: &Args, thread: &str, saved: Option<Value>) -> Value {
    let saved = match saved {
        Some(saved) => saved,
        // A resumed generation may have advertised a target Core refused.
        None => match args.cli(&["thread", "get", "--thread", thread], None).await {
            Ok(saved) => saved,
            Err(_) => return json!([]),
        },
    };
    options(args, thread, &saved).await
}

async fn call(args: &Args, argv: &[&str]) -> std::result::Result<Value, Selection> {
    let child = args.dispatch(argv).map_err(Selection::Bridge)?;
    let envelope = Args::receipt(child, None)
        .await
        .map_err(Selection::Bridge)?;
    if envelope["ok"] != true {
        return Err(Selection::Core(envelope["error"].clone()));
    }
    Ok(envelope["result"].clone())
}

async fn change(
    args: &Args,
    thread: &str,
    model: &str,
    detached: oneshot::Receiver<()>,
) -> std::result::Result<(Value, Value), Selection> {
    let list = ["model", "list", "--thread", thread];
    let catalogue_result = tokio::select! {
        biased;
        _ = detached => return Err(Selection::Bridge("ACP session closed".into())),
        result = call(args, &list) => result?,
    };
    let models = catalogue(catalogue_result).map_err(Selection::Bridge)?;
    if !models.iter().any(|offered| offered == model) {
        return Err(Selection::Invalid);
    }
    let option = format!("--model={model}");
    // Once dispatched, the Core receipt settles this request even after Close.
    let saved = call(args, &["thread", "set", "--thread", thread, &option]).await?;
    let options = config_options(models, &saved).map_err(Selection::Bridge)?;
    Ok((saved, options))
}

pub async fn select(
    args: &Args,
    thread: &str,
    model: &str,
    detached: oneshot::Receiver<()>,
) -> Selection {
    match change(args, thread, model, detached).await {
        Ok((saved, options)) => Selection::Changed { saved, options },
        Err(error) => error,
    }
}
