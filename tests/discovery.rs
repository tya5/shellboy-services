use std::{path::Path, process::Command};

#[test]
fn shipped_binaries_identify_themselves_and_their_docs_without_configuration() {
    let cwd = tempfile::tempdir().unwrap();
    // The release packaging workflow uses the same Cargo target inventory.
    let metadata = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        metadata.status.success(),
        "Cargo bin inventory: {metadata:?}"
    );
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let shipped = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|package| package["targets"].as_array().unwrap())
        .filter(|target| {
            target["kind"]
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind == "bin")
        })
        .map(|target| target["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(!shipped.is_empty(), "Cargo reports no shipped binaries");
    // Cargo builds the integration test in the profile's deps/ and its bin targets beside deps/.
    let test_exe = std::env::current_exe().unwrap();
    let bin_dir = test_exe.parent().unwrap().parent().unwrap();
    let repo = "https://github.com/tya5/shellboy-services";
    let guide_prefix = format!("{repo}/blob/main/");
    for name in shipped {
        let bin = bin_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let run = |arg| {
            let out = Command::new(&bin)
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
            help.lines().any(|line| {
                let mut words = line.split_whitespace();
                words.next() == Some("Usage:")
                    && words.next().is_some_and(|word| {
                        word == name || (cfg!(windows) && word.strip_suffix(".exe") == Some(name))
                    })
            }),
            "{name}: help does not show its command name: {help}"
        );
        let mut guides = help
            .split_whitespace()
            .filter_map(|word| word.strip_prefix(&guide_prefix))
            .peekable();
        assert!(guides.peek().is_some(), "{name}: no guide link in {help}");
        for guide in guides {
            check_guide(guide);
        }
        assert!(
            help.split_whitespace().any(|word| word == repo),
            "{name}: no repository link in {help}"
        );
    }
}

fn check_guide(destination: &str) {
    let file = destination
        .split_once('#')
        .map_or(destination, |(path, _)| path);
    let file = Path::new(file);
    assert!(
        file.components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    );
    assert_eq!(
        file.extension().and_then(|extension| extension.to_str()),
        Some("md")
    );
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
        .unwrap_or_else(|error| panic!("{destination}: {error}"));
}
