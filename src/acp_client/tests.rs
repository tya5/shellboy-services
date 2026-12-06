use super::*;
use std::{future::pending, path::PathBuf, time::Duration};

struct Fixture {
    argv: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    cwd: PathBuf,
}

impl Fixture {
    fn new(identity: &str) -> Self {
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp-client");
        let python = std::env::var_os("SHELLBOY_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let mut env: Vec<_> = std::env::vars_os()
            .filter(|(key, _)| {
                ["PATH", "SystemRoot", "WINDIR"]
                    .iter()
                    .any(|name| key.eq_ignore_ascii_case(name))
            })
            .collect();
        env.push(("SHELLBOY_THREAD_ID".into(), identity.into()));
        env.push((
            "SHELLBOY_FAKE_ACP_SCRIPT".into(),
            cwd.join("scenario.json").into(),
        ));
        Self {
            argv: vec![python, cwd.join("fake_agent.py").into()],
            env,
            cwd,
        }
    }

    fn with_script(mut self, path: &Path, script: Value) -> Self {
        std::fs::write(path, serde_json::to_vec(&script).unwrap()).unwrap();
        let (_, value) = self
            .env
            .iter_mut()
            .find(|(name, _)| name == "SHELLBOY_FAKE_ACP_SCRIPT")
            .unwrap();
        *value = path.into();
        self
    }

    fn with_audit(mut self, path: &Path) -> Self {
        self.env
            .push(("SHELLBOY_FAKE_ACP_AUDIT".into(), path.into()));
        self
    }

    fn launch(&self) -> Launch<'_> {
        Launch {
            argv: &self.argv,
            env: &self.env,
        }
    }

    async fn open(&self, saved: Option<&str>, policy: PermissionPolicy) -> Agent {
        Agent::open(self.launch(), &self.cwd, saved, policy, pending())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn ask_then_finish_before_dispatching_held_input() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let fixture = Fixture::new("thread-one");
        let mut agent = fixture.open(None, PermissionPolicy::Ask).await;
        assert_eq!(agent.config_options[0]["category"], "model");
        agent.hold_prompt("scripted".into()).unwrap();
        assert!(agent.start_next().unwrap());
        let mut text = String::new();
        let mut call = None;
        let mut result = None;
        let mut plan = false;
        loop {
            match agent.next_event().await.unwrap() {
                Event::TextDelta(delta) => text.push_str(&delta),
                Event::Plan(_) => plan = true,
                Event::ToolCall(tool) => call = Some(tool.id),
                Event::ToolResult(tool) => result = Some(tool.id),
                Event::Approval {
                    id,
                    tool,
                    choices,
                    automated: None,
                } => {
                    assert_eq!(Some(tool.id), call);
                    agent.hold_prompt("identity".into()).unwrap();
                    assert!(!agent.start_next().unwrap());
                    assert!(agent.answer_permission(id + 1, None).is_err());
                    agent.answer_permission(id, Some(&choices[0].id)).unwrap();
                }
                Event::Finished { reason } => {
                    assert_eq!(reason, "end_turn");
                    break;
                }
                other => panic!("Unexpected event: {other:?}"),
            }
        }
        assert!(plan && call.is_some());
        assert_eq!(call, result);
        assert_eq!(text, "First last");
        assert!(agent.start_next().unwrap());
        assert!(
            matches!(agent.next_event().await.unwrap(), Event::TextDelta(s) if s == "thread-one")
        );
        assert!(matches!(
            agent.next_event().await.unwrap(),
            Event::Finished { .. }
        ));
        agent.shutdown().await.unwrap();
    })
    .await
    .expect("fake agent watchdog");
}

#[tokio::test]
async fn load_cancel_and_allow_on_independent_threads() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let a = Fixture::new("first-thread");
        let b = Fixture::new("second-thread");
        let mut first = a.open(Some("saved-fixture-session"), PermissionPolicy::Allow).await;
        let mut second = b.open(None, PermissionPolicy::Allow).await;
        first.hold_prompt("quiet".into()).unwrap();
        first.start_next().unwrap();
        first.hold_prompt("identity".into()).unwrap();
        assert!(!first.start_next().unwrap());
        second.hold_prompt("identity".into()).unwrap();
        second.start_next().unwrap();
        assert!(matches!(second.next_event().await.unwrap(), Event::TextDelta(s) if s == "second-thread"));
        first.cancel().unwrap();
        assert!(!first.start_next().unwrap());
        assert!(matches!(first.next_event().await.unwrap(), Event::Finished { reason } if reason == "cancelled"));
        first.start_next().unwrap();
        assert!(matches!(first.next_event().await.unwrap(), Event::TextDelta(s) if s == "first-thread"));
        assert!(matches!(first.next_event().await.unwrap(), Event::Finished { .. }));
        assert!(matches!(second.next_event().await.unwrap(), Event::Finished { .. }));
        first.hold_prompt("scripted".into()).unwrap();
        first.start_next().unwrap();
        let mut allowed = false;
        loop {
            match first.next_event().await.unwrap() {
                Event::Approval { automated: Some(Some(_)), .. } => allowed = true,
                Event::Finished { reason } => { assert_eq!(reason, "end_turn"); break; }
                _ => {}
            }
        }
        assert!(allowed);
        first.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    }).await.expect("fake agent watchdog");
}

fn audit(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn prompt_and_cancel_progress_while_peer_fills_stdout() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        // Escaping the control text makes the encoded request larger than the pipe.
        let text = "\u{1}".repeat(MAX_PROMPT_BYTES);
        let fixture = Fixture::new("active-marker").with_script(&dir.path().join("script.json"), json!({
            "burstAfterNew": true,
            "prompts": {
                (text.clone()): [ {"thread_identity": true}, {"burst": 128}, {"quiet": true} ],
                "follow-up": [ {"thread_identity": true} ]
            }
        }));
        let mut agent = fixture.open(None, PermissionPolicy::Ask).await;
        agent.hold_prompt(text).unwrap();
        assert!(agent.start_next().unwrap());
        // The peer cannot read the prompt (and emit the marker) until its pre-prompt burst drains.
        assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(text) if text == "active-marker"));
        agent.hold_prompt("follow-up".into()).unwrap();
        agent.cancel().unwrap();
        assert!(!agent.start_next().unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason } if reason == "cancelled"));
        assert!(agent.start_next().unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(s) if s == "active-marker"));
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason } if reason == "end_turn"));
        agent.shutdown().await.unwrap();
    }).await.expect("duplex pipe watchdog");
}

#[tokio::test]
async fn startup_refusal_waits_for_peer_exit() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let fixture = Fixture::new("refusal").with_audit(&path);
        let result = Agent::open(
            fixture.launch(),
            &fixture.cwd,
            Some("not-saved"),
            PermissionPolicy::Ask,
            pending(),
        )
        .await;
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidData);
        let observed = audit(&path);
        assert!(observed.contains(&json!({"method":"session/load"})));
        assert_eq!(observed.last(), Some(&json!({"eof":true})));
    })
    .await
    .expect("startup cleanup watchdog");
}

#[tokio::test]
async fn check_reports_handshake_after_peer_exit_without_session_or_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let fixture = Fixture::new("diagnostic").with_audit(&path);
        let result = check(fixture.launch(), pending()).await;
        assert!(result.launchable && result.version_ok);
        assert_eq!(result.capabilities.unwrap()["loadSession"], true);
        assert_eq!(result.auth, Auth::Unknown);
        assert_eq!(result.cleanup_ok, Some(true));
        // The peer records every inbound frame, and marks EOF only after consuming them all.
        let observed = audit(&path);
        assert!(observed.contains(&json!({"method":"initialize"})));
        assert_eq!(observed.last(), Some(&json!({"eof":true})));
        assert!(
            !observed
                .iter()
                .filter_map(|entry| entry["method"].as_str())
                .any(|method| method.starts_with("session/"))
        );

        let fixture = Fixture::new("bad-exit").with_script(
            &dir.path().join("exit.json"),
            json!({"prompts":{}, "exitCode":1}),
        );
        let result = check(fixture.launch(), pending()).await;
        assert!(result.launchable && result.version_ok);
        assert_eq!(result.cleanup_ok, Some(false));

        let result = check(
            Launch {
                argv: &[],
                env: &[],
            },
            pending(),
        )
        .await;
        assert!(!result.launchable && !result.version_ok);
        assert_eq!(result.cleanup_ok, None);
    })
    .await
    .expect("diagnostic cleanup watchdog");
}

#[tokio::test]
async fn cancel_before_send_retires_prompt_without_wire_work() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let fixture = Fixture::new("follow-up").with_audit(&path);
        let mut agent = fixture.open(None, PermissionPolicy::Ask).await;
        agent.hold_prompt("scripted".into()).unwrap();
        assert!(agent.start_next().unwrap());
        agent.hold_prompt("identity".into()).unwrap();
        agent.cancel().unwrap();
        assert!(!agent.start_next().unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason } if reason == "cancelled"));
        assert!(agent.start_next().unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(text) if text == "follow-up"));
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason } if reason == "end_turn"));
        agent.shutdown().await.unwrap();
        let observed = audit(&path);
        assert_eq!(observed.last(), Some(&json!({"eof":true})));
        assert_eq!(observed.iter().filter(|entry| entry["method"] == "session/prompt").count(), 1);
        assert!(!observed.contains(&json!({"method":"session/cancel"})));
    }).await.expect("unsent cancellation watchdog");
}

async fn observed_initialize(path: &Path) {
    // Only the fixture audit is observed here; elapsed time is not an assertion.
    while !std::fs::read_to_string(path).is_ok_and(|text| {
        text.lines().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|entry| entry["method"] == "initialize")
        })
    }) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn cancelling_quiet_initialization_waits_for_child_disposition() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("check-audit.jsonl");
        let fixture = Fixture::new("quiet-check").with_audit(&path).with_script(
            &dir.path().join("quiet.json"),
            json!({"quietInitialize":true, "prompts":{}}),
        );
        let result = check(fixture.launch(), observed_initialize(&path)).await;
        assert!(result.cancelled);
        assert!(!result.version_ok);
        assert_eq!(result.cleanup_ok, Some(true));
        assert_eq!(audit(&path).last(), Some(&json!({"eof":true})));

        let path = dir.path().join("open-audit.jsonl");
        let fixture = Fixture::new("quiet-open").with_audit(&path).with_script(
            &dir.path().join("quiet-open.json"),
            json!({"quietInitialize":true, "prompts":{}}),
        );
        let result = Agent::open(
            fixture.launch(),
            &fixture.cwd,
            None,
            PermissionPolicy::Ask,
            observed_initialize(&path),
        )
        .await;
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert_eq!(audit(&path).last(), Some(&json!({"eof":true})));
    })
    .await
    .expect("quiet initialization cancellation watchdog");
}
