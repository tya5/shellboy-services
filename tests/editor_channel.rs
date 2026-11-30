use serde_json::Value;
use std::process::Command;

#[test]
fn ping_without_an_editor_returns_a_typed_refusal() {
    let result = Command::new(env!("CARGO_BIN_EXE_shellboy-editor"))
        .arg("ping")
        .env_remove("SHELLBOY_THREAD_ID")
        .output()
        .expect("run shellboy-editor");
    assert!(!result.status.success());
    let reply: Value = serde_json::from_slice(&result.stdout).expect("typed CLI reply");
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["error"]["code"], "no_editor");
}
