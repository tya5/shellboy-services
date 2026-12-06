use std::{path::Path, process::Command};

#[test]
fn shipped_binaries_identify_themselves_and_their_docs_without_configuration() {
    let cwd = tempfile::tempdir().unwrap();
    let bins = [
        (env!("CARGO_BIN_EXE_shellboy-acp"), "docs/acp-zed.md"),
        (env!("CARGO_BIN_EXE_shellboy-cgi"), "README.md#cgi-limits"),
        (
            env!("CARGO_BIN_EXE_shellboy-chat"),
            "README.md#slack-mention-bridge",
        ),
        (
            env!("CARGO_BIN_EXE_shellboy-directory"),
            "docs/team-directory.md",
        ),
        (
            env!("CARGO_BIN_EXE_shellboy-editor"),
            "recipes/editor/SKILL.md",
        ),
        (
            env!("CARGO_BIN_EXE_shellboy-login"),
            "README.md#local-oauth-login-helper",
        ),
        (
            env!("CARGO_BIN_EXE_shellboy-mcp"),
            "README.md#mcp-servers-as-cli-tools",
        ),
        (
            env!("CARGO_BIN_EXE_shellboy-team"),
            "docs/team-reporting.md",
        ),
        (
            env!("CARGO_BIN_EXE_shellboy-trigger"),
            "README.md#receiving-triggers",
        ),
    ];
    let repo = "https://github.com/tya5/shellboy-services";
    for (bin, doc) in bins {
        let name = Path::new(bin).file_stem().unwrap().to_str().unwrap();
        let run = |arg| {
            let out = Command::new(bin)
                .arg(arg)
                .current_dir(cwd.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "{name} {arg}: {out:?}");
            assert!(out.stderr.is_empty(), "{name} {arg}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(
            run("--version").trim_end(),
            format!("{name} {}", env!("CARGO_PKG_VERSION"))
        );
        let help = run("--help");
        assert!(
            help.contains(&format!("{repo}/blob/main/{doc}")),
            "{name}: {help}"
        );
        assert!(
            help.lines()
                .any(|line| line.contains(repo) && !line.contains("/blob/")),
            "{name}: {help}"
        );
        let file = doc.split('#').next().unwrap();
        assert!(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(file).is_file(),
            "{doc}"
        );
    }
}
