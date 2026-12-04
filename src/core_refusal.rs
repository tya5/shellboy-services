//! Render the Core CLI's protocol-mismatch refusal without interpreting other errors.
use serde_json::Value;

pub fn protocol_mismatch(receipt: &Value) -> Option<String> {
    let error = &receipt["error"];
    if receipt["ok"] != false || error["code"] != "protocol_mismatch" {
        return None;
    }
    let message = error["message"].as_str().filter(|s| !s.is_empty())?;
    Some(match error["hint"].as_str().filter(|s| !s.is_empty()) {
        Some(hint) => format!("{message} {hint}"),
        None => message.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_only_core_protocol_refusals() {
        let mut receipt = json!({"ok":false,"error":{
            "code":"protocol_mismatch","message":"Client protocol 89 does not match Core protocol 90.",
            "hint":"Update the client to a build for protocol 90."}});
        let shown = protocol_mismatch(&receipt).unwrap();
        assert!(shown.contains("Client protocol 89"));
        assert!(shown.contains("Core protocol 90"));
        assert!(shown.contains("Update the client"));
        receipt["error"]["code"] = json!("invalid_state");
        assert!(protocol_mismatch(&receipt).is_none());
    }
}
