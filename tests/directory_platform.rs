#![cfg(windows)]

#[test]
fn live_directory_commands_refuse_before_opening_inputs() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["publish"][..],
        &["disable", "member"],
        &["enable", "member"],
        &[
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--token-file",
            "unavailable",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_shellboy-directory"))
            .current_dir(temp.path())
            .args(args)
            .args([
                "--actor",
                "fixture",
                "--members",
                "missing",
                "--policy",
                "missing",
                "--state",
                "missing",
                "--output",
                "missing",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).split(':').next(),
            Some("unsupported_platform")
        );
    }
}
