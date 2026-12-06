use super::*;
use std::{path::PathBuf, time::Duration};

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

    fn launch(&self) -> Launch<'_> {
        Launch {
            argv: &self.argv,
            env: &self.env,
        }
    }

    async fn open(&self, saved: Option<&str>, policy: PermissionPolicy) -> Agent {
        Agent::open(self.launch(), &self.cwd, saved, policy)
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
        assert!(agent.start_next().await.unwrap());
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
                    assert!(!agent.start_next().await.unwrap());
                    assert!(agent.answer_permission(id + 1, None).await.is_err());
                    agent
                        .answer_permission(id, Some(&choices[0].id))
                        .await
                        .unwrap();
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
        assert!(agent.start_next().await.unwrap());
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
        first.start_next().await.unwrap();
        first.hold_prompt("identity".into()).unwrap();
        assert!(!first.start_next().await.unwrap());
        second.hold_prompt("identity".into()).unwrap();
        second.start_next().await.unwrap();
        assert!(matches!(second.next_event().await.unwrap(), Event::TextDelta(s) if s == "second-thread"));
        first.cancel().await.unwrap();
        assert!(!first.start_next().await.unwrap());
        assert!(matches!(first.next_event().await.unwrap(), Event::Finished { reason } if reason == "cancelled"));
        first.start_next().await.unwrap();
        assert!(matches!(first.next_event().await.unwrap(), Event::TextDelta(s) if s == "first-thread"));
        assert!(matches!(first.next_event().await.unwrap(), Event::Finished { .. }));
        assert!(matches!(second.next_event().await.unwrap(), Event::Finished { .. }));
        first.hold_prompt("scripted".into()).unwrap();
        first.start_next().await.unwrap();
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

#[tokio::test]
async fn check_reports_handshake_not_authentication() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let fixture = Fixture::new("diagnostic");
        let result = check(fixture.launch()).await;
        assert!(result.launchable && result.version_ok);
        assert_eq!(result.capabilities.unwrap()["loadSession"], true);
        assert_eq!(result.auth, Auth::Unknown);
        let result = check(Launch {
            argv: &[],
            env: &[],
        })
        .await;
        assert!(!result.launchable && !result.version_ok);
    })
    .await
    .expect("fake agent watchdog");
}
