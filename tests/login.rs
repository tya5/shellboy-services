use serde_json::json;
use std::{fs, process::Command};

fn base() -> (tempfile::TempDir, Command) {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("tokens.json");
    fs::write(
        &store,
        serde_json::to_vec(&json!({"issuers": {"https://issuer.example": {
            "access_token":"test-secret-value", "refresh_token":"test-refresh-value",
            "expires_at": 4_102_444_800u64, "scope":"read"}
        }}))
        .unwrap(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&store, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_shellboy-login"));
    command
        .arg("--issuer")
        .arg("https://issuer.example")
        .arg("--client-id")
        .arg("test-client")
        .arg("--authorize-url")
        .arg("https://issuer.example/authorize")
        .arg("--token-url")
        .arg("https://issuer.example/token")
        .arg("--store")
        .arg(store);
    (root, command)
}

#[test]
fn status_shows_only_validity_and_handoff_scopes_token_to_named_child_env() {
    let (_root, mut status_command) = base();
    let status = status_command.arg("status").output().unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let output = String::from_utf8_lossy(&status.stdout);
    assert!(output.contains("https://issuer.example\tvalid"));
    assert!(!output.contains("test-secret-value"));
    assert!(!output.contains("test-refresh-value"));

    #[cfg(unix)]
    {
        let (_root, mut caller_command) = base();
        let caller = caller_command
            .arg("with-token")
            .arg("--env")
            .arg("PROVIDER_TOKEN")
            .arg("--")
            .arg("/bin/sh")
            .arg("-c")
            .arg("test \"$PROVIDER_TOKEN\" = test-secret-value")
            .output()
            .unwrap();
        assert!(
            caller.status.success(),
            "{}",
            String::from_utf8_lossy(&caller.stderr)
        );
        assert!(
            caller.stdout.is_empty(),
            "the helper does not print the secret"
        );
    }
}

#[test]
fn token_store_inside_repository_is_rejected_before_read_or_write() {
    let repository = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_shellboy-login"))
        .arg("--issuer")
        .arg("https://issuer.example")
        .arg("--client-id")
        .arg("test-client")
        .arg("--authorize-url")
        .arg("https://issuer.example/authorize")
        .arg("--token-url")
        .arg("https://issuer.example/token")
        .arg("--store")
        .arg(repository.join(".git/forbidden-token-store.json"))
        .arg("status")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside any working tree"));
}
