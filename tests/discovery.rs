use std::{path::Path, process::Command};

#[test]
fn shipped_binaries_identify_themselves_and_their_docs_without_configuration() {
    let cwd = tempfile::tempdir().unwrap();
    let bins = [
        env!("CARGO_BIN_EXE_shellboy-acp"),
        env!("CARGO_BIN_EXE_shellboy-cgi"),
        env!("CARGO_BIN_EXE_shellboy-chat"),
        env!("CARGO_BIN_EXE_shellboy-directory"),
        env!("CARGO_BIN_EXE_shellboy-editor"),
        env!("CARGO_BIN_EXE_shellboy-login"),
        env!("CARGO_BIN_EXE_shellboy-mcp"),
        env!("CARGO_BIN_EXE_shellboy-team"),
        env!("CARGO_BIN_EXE_shellboy-trigger"),
    ];
    let repo = "https://github.com/tya5/shellboy-services";
    let guide_prefix = format!("{repo}/blob/main/");
    for bin in bins {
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
    let (file, fragment) = destination
        .split_once('#')
        .map_or((destination, None), |(file, fragment)| {
            (file, Some(fragment))
        });
    let file = Path::new(file);
    assert!(
        file.components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    );
    assert_eq!(
        file.extension().and_then(|extension| extension.to_str()),
        Some("md")
    );
    let guide = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
        .unwrap_or_else(|error| panic!("{destination}: {error}"));
    if let Some(fragment) = fragment {
        assert!(
            !fragment.is_empty()
                && guide
                    .lines()
                    .filter_map(heading_anchor)
                    .any(|anchor| anchor == fragment),
            "{destination}: heading not found"
        );
    }
}

// The advertised fragments point to plain ATX headings.
fn heading_anchor(line: &str) -> Option<String> {
    let heading = line
        .strip_prefix('#')?
        .trim_start_matches('#')
        .strip_prefix(' ')?;
    Some(
        heading
            .trim()
            .chars()
            .flat_map(char::to_lowercase)
            .filter_map(|ch| match ch {
                ' ' => Some('-'),
                '-' | '_' => Some(ch),
                ch if ch.is_alphanumeric() => Some(ch),
                _ => None,
            })
            .collect(),
    )
}
