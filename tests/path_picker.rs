use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn run(request: &[u8], home: Option<&Path>) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shellboy-path-picker"));
    let home_env = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    if let Some(home) = home {
        cmd.env(home_env, home);
    } else {
        cmd.env_remove(home_env);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    assert!(out.stderr.is_empty());
    serde_json::from_slice(&out.stdout).unwrap()
}

fn browse(path: &Path, hidden: bool) -> Value {
    run(
        &serde_json::to_vec(&json!({ "version": 1, "path": path, "hidden": hidden })).unwrap(),
        None,
    )
}

#[test]
fn rejects_invalid_frames_and_the_wrong_version() {
    for (request, code) in [
        (b"{}{}".to_vec(), "invalid_request"),
        (
            br#"{"version":1,"hidden":false,"instance_id":"owner"}"#.to_vec(),
            "invalid_request",
        ),
        (
            br#"{"version":2,"hidden":false}"#.to_vec(),
            "unsupported_version",
        ),
        (vec![b' '; 32 * 1024 + 1], "invalid_request"),
        (
            br#"{"version":1,"path":"relative","hidden":true}"#.to_vec(),
            "path_unavailable",
        ),
    ] {
        let out = run(&request, None);
        assert_eq!(out["version"], 1);
        assert_eq!(out["status"], "error");
        assert_eq!(out["code"], code);
    }
    let dir = tempfile::Builder::new()
        .prefix("picker-")
        .tempdir()
        .unwrap();
    let too_long = dir.path().join("x".repeat(4097));
    let out = browse(&too_long, true);
    assert_eq!(out["code"], "path_unavailable");
    assert_eq!(out["message"], "Enter an absolute path");
}

#[test]
fn resolves_home_and_keeps_hidden_path_opt_in() {
    let dir = tempfile::Builder::new()
        .prefix("picker-")
        .tempdir()
        .unwrap();
    let visible = dir.path().join("public.md");
    let hidden = dir.path().join(".instructions.md");
    fs::write(&visible, "fixture").unwrap();
    fs::write(&hidden, "fixture").unwrap();
    let listing = run(
        br#"{"version":1,"path":null,"hidden":false}"#,
        Some(dir.path()),
    );
    assert_eq!(listing["status"], "ok");
    let result = &listing["result"];
    assert_eq!(
        result["directory"],
        dir.path().canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(result["home"], dir.path().to_str().unwrap());
    assert_eq!(result["listing_status"], "complete");
    assert_eq!(result["entries"].as_array().unwrap().len(), 1);
    assert_eq!(result["entries"][0]["name"], "public.md");
    assert_eq!(browse(&hidden, false)["code"], "path_unavailable");
    let shown = browse(&hidden, true);
    let canonical = hidden.canonicalize().unwrap();
    assert_eq!(shown["result"]["file"]["path"], canonical.to_str().unwrap());
    assert_eq!(shown["result"]["file"]["bytes"], 7);
    assert!(shown["result"]["file"].get("kind").is_none());
    assert!(shown["result"]["file"].get("contents").is_none());
    assert_eq!(
        shown["result"]["ancestors"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["path"],
        canonical
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_str()
            .unwrap()
    );
}

#[test]
fn exact_file_resolution_does_not_depend_on_the_listing_slice() {
    let dir = tempfile::Builder::new()
        .prefix("picker-")
        .tempdir()
        .unwrap();
    let paths: Vec<_> = (0..=200)
        .map(|i| dir.path().join(format!("entry-{i:03}.txt")))
        .collect();
    for path in &paths {
        fs::write(path, "fixture").unwrap();
    }
    let listing = browse(dir.path(), false);
    assert_eq!(listing["result"]["listing_status"], "truncated");
    let rows = listing["result"]["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 200);
    let unlisted = paths
        .iter()
        .find(|path| {
            !rows
                .iter()
                .any(|row| row["name"].as_str() == path.file_name().and_then(|n| n.to_str()))
        })
        .unwrap();
    let exact = browse(unlisted, false);
    assert_eq!(exact["status"], "ok");
    assert_eq!(
        exact["result"]["file"]["path"],
        unlisted.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(exact["result"]["file"]["bytes"], 7);
}

#[test]
fn hidden_entries_consume_the_examination_budget() {
    let dir = tempfile::Builder::new()
        .prefix("picker-")
        .tempdir()
        .unwrap();
    for i in 0..=200 {
        fs::write(dir.path().join(format!(".hidden-{i:03}")), "fixture").unwrap();
    }
    let listing = browse(dir.path(), false);
    assert_eq!(listing["result"]["listing_status"], "truncated");
    assert_eq!(listing["result"]["entries"], json!([]));
}
