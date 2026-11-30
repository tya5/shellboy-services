use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    content: String,
    priority: Priority,
    status: Status,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Priority {
    High,
    Medium,
    Low,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Pending,
    InProgress,
    Completed,
}

pub fn update(identified: bool, entries: Vec<Entry>) -> Value {
    if identified {
        json!({"sessionUpdate":"plan_update", "plan":{
            "type":"items", "planId":"shellboy", "entries":entries
        }})
    } else {
        json!({"sessionUpdate":"plan", "entries":entries})
    }
}
