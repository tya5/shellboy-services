#![cfg(windows)]

#[test]
fn live_directory_commands_refuse_before_opening_inputs() {
    use std::process::Command;
    let directory = env!("CARGO_BIN_EXE_shellboy-directory");
    let team = env!("CARGO_BIN_EXE_shellboy-team");
    for (bin, args) in [
        (directory, &["serve", "--config", "missing"][..]),
        (
            directory,
            &[
                "publish",
                "--socket",
                "missing",
                "--members",
                "missing",
                "--policy",
                "missing",
            ],
        ),
        (directory, &["activity-export", "--socket", "missing"]),
        (team, &["reach", "--socket", "missing"]),
    ] {
        let out = Command::new(bin).args(args).output().unwrap();
        assert!(!out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            "unsupported_platform"
        );
    }
}
