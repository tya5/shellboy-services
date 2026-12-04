use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(binary: &str, args: &[&str]) -> Output {
    Command::new(binary).args(args).output().unwrap()
}

fn result(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn chat_storage_requires_confirmation_and_shared_inactivity_proof() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let config = dir.join("slack.json");
    fs::write(
        &config,
        json!({"core":"unused", "data_dir":"unused", "core_config":"unused", "state_dir":dir,
        "app_token_file":"unused", "bot_token_file":"unused", "team":"T1", "channels":{}})
        .to_string(),
    )
    .unwrap();
    let lock_path = dir.join("chat.lock");
    let checkpoint = dir.join("chat.json");
    let scratch = dir.join("chat.tmp");
    let other = dir.join("unrelated.json");
    let clean = br#"{"retired_through":0,"entries":{}}"#;
    fs::write(&checkpoint, clean).unwrap();
    fs::write(&scratch, clean).unwrap();
    fs::write(&other, b"keep").unwrap();
    let binary = env!("CARGO_BIN_EXE_shellboy-chat");
    let status = ["storage", "status", "--config", path(&config)];
    let remove = [
        "storage",
        "remove",
        "checkpoints",
        "--config",
        path(&config),
        "--confirm",
    ];
    assert_eq!(
        result(run(binary, &status))["checkpoints"]["bytes"],
        clean.len() * 2
    );
    assert!(!lock_path.exists());
    assert!(!run(binary, &remove[..5]).status.success());
    assert!(!run(binary, &remove).status.success());
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .unwrap();
    lock.try_lock().unwrap();
    assert!(!run(binary, &remove).status.success());
    drop(lock);
    fs::write(&checkpoint, br#"{"retired_through":0,"entries":{"e":{"created":1,"thread":"t","operation":"op","channel":"c","parent":"p","phase":{"state":"admitting"}}}}"#).unwrap();
    let refused = run(binary, &remove);
    assert!(!refused.status.success());
    assert!(checkpoint.exists() && scratch.exists());
    fs::write(&checkpoint, clean).unwrap();
    let removed = result(run(binary, &remove));
    let reported = removed["checkpoints"]["removed"].as_array().unwrap();
    assert_eq!(reported.len(), 2);
    assert!(reported.contains(&json!(scratch)));
    assert!(reported.contains(&json!(checkpoint)));
    assert!(removed["checkpoints"]["failure"].is_null());
    let noop = result(run(binary, &remove));
    assert!(
        noop["checkpoints"]["removed"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(noop["checkpoints"]["failure"].is_null());
    assert!(!checkpoint.exists() && !scratch.exists());
    assert!(lock_path.exists() && other.exists());
    assert_eq!(result(run(binary, &status))["checkpoints"]["bytes"], 0);
}

#[test]
fn status_only_binaries_count_only_their_owned_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let cursor = dir.join("cursor.json");
    fs::write(&cursor, b"000").unwrap();
    fs::write(dir.join("cursor.json.next"), b"01").unwrap();
    let trigger = env!("CARGO_BIN_EXE_shellboy-trigger");
    assert_eq!(
        result(run(
            trigger,
            &["storage", "status", "--cursor", path(&cursor)]
        ))["trigger_cursor"]["bytes"],
        5
    );
    fs::create_dir(dir.join("nested")).unwrap();
    let relative_status = |cursor: &str| {
        Command::new(trigger)
            .current_dir(&dir)
            .args(["storage", "status", "--cursor", cursor])
            .output()
            .unwrap()
    };
    for relative in ["cursor.json", "nested/../cursor.json"] {
        assert_eq!(
            result(relative_status(relative))["trigger_cursor"]["bytes"],
            5
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("nested"), dir.join("redirect")).unwrap();
        assert!(!relative_status("redirect/../cursor.json").status.success());
    }
    assert!(
        !run(
            trigger,
            &["storage", "remove", "cursor", "--cursor", path(&cursor)]
        )
        .status
        .success()
    );
    let database = dir.join("directory.db");
    fs::write(&database, b"123456").unwrap();
    fs::write(dir.join("directory.db-journal"), b"123").unwrap();
    fs::write(dir.join("12345678-1234-1234-abcd-123456789abc.op"), b"abc").unwrap();
    fs::write(dir.join("unrelated.op"), b"ignore").unwrap();
    let team = env!("CARGO_BIN_EXE_shellboy-team");
    let totals = result(run(
        team,
        &[
            "storage",
            "status",
            "--state-dir",
            path(&dir),
            "--database",
            path(&database),
        ],
    ));
    assert_eq!(
        totals["team_state"]["bytes_by_group"],
        json!({"directory_database":9,"handoff_records":3})
    );
    assert!(
        !run(team, &["storage", "remove", "team-state"])
            .status
            .success()
    );
    let images = dir.join("shellboy-acp/images");
    fs::create_dir_all(&images).unwrap();
    fs::write(images.join(format!("{}.png", "a".repeat(64))), b"acp").unwrap();
    for ext in ["PNG", "jpeg", "svg+xml"] {
        // Distinct hashes also let this run on case-insensitive filesystems.
        fs::write(images.join(format!("{}.{ext}", "b".repeat(64))), b"ignore").unwrap();
    }
    for ext in ["jpg", "svg"] {
        fs::write(images.join(format!("{}.{ext}", "c".repeat(64))), b"ok").unwrap();
    }
    fs::write(images.join("unowned.png"), b"ignore").unwrap();
    let acp = env!("CARGO_BIN_EXE_shellboy-acp");
    let mut command = Command::new(acp);
    command.args(["storage", "status"]);
    if cfg!(target_os = "macos") {
        let local = dir.join("Library/Application Support");
        fs::create_dir_all(&local).unwrap();
        fs::rename(dir.join("shellboy-acp"), local.join("shellboy-acp")).unwrap();
        command.env("HOME", &dir);
    } else if cfg!(windows) {
        command.env("LOCALAPPDATA", &dir);
    } else {
        command.env("XDG_DATA_HOME", &dir);
    }
    assert_eq!(
        result(command.output().unwrap())["saved_images"]["bytes"],
        7
    );
    assert!(
        !run(acp, &["storage", "remove", "saved-images"])
            .status
            .success()
    );
}
