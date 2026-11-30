#![cfg(any(target_os = "linux", target_os = "macos"))]

#[test]
fn directory_exec_binding_uses_fixed_runtime_and_exact_pending_receipts() {
    let output = std::process::Command::new("python3")
        .args([
            "-B",
            "tests/team-exec.py",
            env!("CARGO_BIN_EXE_shellboy-team"),
            env!("CARGO_BIN_EXE_shellboy-directory"),
        ])
        .output()
        .expect("run public exec transport fixture");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
