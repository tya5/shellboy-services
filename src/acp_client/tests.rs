use super::*;
use std::{future::pending, path::PathBuf, time::Duration};

pub(super) struct Fixture {
    argv: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    pub(super) cwd: PathBuf,
}

impl Fixture {
    pub(super) fn new(identity: &str) -> Self {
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

    pub(super) fn with_script(mut self, path: &Path, script: Value) -> Self {
        std::fs::write(path, serde_json::to_vec(&script).unwrap()).unwrap();
        let (_, value) = self
            .env
            .iter_mut()
            .find(|(name, _)| name == "SHELLBOY_FAKE_ACP_SCRIPT")
            .unwrap();
        *value = path.into();
        self
    }

    pub(super) fn with_audit(mut self, path: &Path) -> Self {
        self.env
            .push(("SHELLBOY_FAKE_ACP_AUDIT".into(), path.into()));
        self
    }

    pub(super) fn launch(&self) -> Launch<'_> {
        Launch {
            argv: &self.argv,
            env: &self.env,
            test_stderr: None,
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
                    assert!(agent.answer_permission(id + 1, None).is_err());
                    agent.answer_permission(id, Some(&choices[0].id)).unwrap();
                }
                Event::Finished { reason, .. } => {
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
        first.cancel().unwrap();
        assert!(!first.start_next().await.unwrap());
        assert!(matches!(first.next_event().await.unwrap(), Event::Finished { reason, .. } if reason == "cancelled"));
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
                Event::Finished { reason, .. } => { assert_eq!(reason, "end_turn"); break; }
                _ => {}
            }
        }
        assert!(allowed);
        first.shutdown().await.unwrap();
        second.shutdown().await.unwrap();
    }).await.expect("fake agent watchdog");
}

pub(super) fn audit(path: &Path) -> Vec<Value> {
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
        assert!(agent.start_next().await.unwrap());
        // The peer cannot read the prompt (and emit the marker) until its pre-prompt burst drains.
        assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(text) if text == "active-marker"));
        agent.hold_prompt("follow-up".into()).unwrap();
        agent.cancel().unwrap();
        assert!(!agent.start_next().await.unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason, .. } if reason == "cancelled"));
        assert!(agent.start_next().await.unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(s) if s == "active-marker"));
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason, .. } if reason == "end_turn"));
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
async fn auth_cutoff_withdraws_unsent_request_but_flushes_cleanup() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit");
        let fixture = Fixture::new("auth-cutoff").with_audit(&path).with_script(
            &dir.path().join("scenario.json"),
            json!({"prompts":{}, "authStatus":{}}),
        );
        let mut wire = Wire::spawn(fixture.launch(), None).unwrap();
        let handshake = initialize(&mut wire).await.unwrap();
        let (session, _) = probe_models(&mut wire, dir.path()).await.unwrap();
        assert!(queue_probe_cleanup(
            &mut wire,
            &handshake.capabilities,
            session
        ));
        // A ready cutoff wins before any write of the newly enqueued auth frame.
        assert_eq!(
            optional_auth(&mut wire, std::future::ready(CheckCutoff::BudgetExpired)).await,
            Err(CheckCutoff::BudgetExpired)
        );
        assert!(
            !wire
                .shutdown_with_cleanup()
                .await
                .unwrap()
                .termination_requested
        );
        let records = audit(&path);
        assert!(records.iter().any(|row| row["method"] == "session/delete"));
        assert!(!records.iter().any(|row| row["method"] == "auth/status"));
        assert_eq!(records.last(), Some(&json!({"eof":true})));
    })
    .await
    .expect("unsent auth cutoff watchdog");
}

#[tokio::test]
async fn check_keeps_acquired_catalog_when_cleanup_write_cannot_finish() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let fixture = Fixture::new("diagnostic").with_audit(&path).with_script(
            &dir.path().join("blocked.json"),
            json!({"prompts":{}, "blockCleanupWrite":true}),
        );
        // Nothing cancels the diagnostic; only the supervisor can release it.
        let result = check(fixture.launch(), pending()).await;
        assert!(result.launchable && result.version_ok && !result.cancelled);
        assert_eq!(result.models, ["fake-small", "fake-large"]);
        assert_eq!(result.cleanup_ok, Some(true));
        assert!(result.exit.unwrap().termination_requested);
        assert_eq!(
            audit(&path).last(),
            Some(&json!({"catalog_sent_and_stdin_not_read":true}))
        );
    })
    .await
    .expect("diagnostic shutdown watchdog");
}

#[tokio::test]
async fn check_reports_handshake_and_models_after_peer_exit_without_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        let fixture = Fixture::new("diagnostic").with_audit(&path).with_script(
            &dir.path().join("stall.json"),
            json!({"prompts":{}, "stallCleanup":true}),
        );
        let result = check(fixture.launch(), pending()).await;
        assert!(result.launchable && result.version_ok);
        assert_eq!(result.capabilities.unwrap()["loadSession"], true);
        assert_eq!(result.auth, Auth::Unknown);
        assert_eq!(result.cleanup_ok, Some(true));
        // The peer records every inbound frame, and marks EOF only after consuming them all.
        let observed = audit(&path);
        assert!(observed.contains(&json!({"method":"initialize"})));
        assert!(observed.contains(&json!({"cleanup_reply_withheld":true})));
        assert_eq!(observed.last(), Some(&json!({"eof":true})));
        let methods: Vec<_> = observed
            .iter()
            .filter_map(|entry| entry["method"].as_str())
            .filter(|method| method.starts_with("session/"))
            .collect();
        // One unprompted catalog session, deleted via the advertised capability.
        assert_eq!(methods, ["session/new", "session/delete"]);
        assert_eq!(result.models, ["fake-small", "fake-large"]);

        let fixture = Fixture::new("bad-exit").with_script(
            &dir.path().join("exit.json"),
            json!({"prompts":{}, "exitCode":1}),
        );
        let result = check(fixture.launch(), pending()).await;
        assert!(result.launchable && result.version_ok);
        assert_eq!(result.cleanup_ok, Some(true));

        let result = check(
            Launch {
                argv: &[],
                env: &[],
                test_stderr: None,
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
        assert!(agent.start_next().await.unwrap());
        agent.hold_prompt("identity".into()).unwrap();
        agent.cancel().unwrap();
        assert!(!agent.start_next().await.unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason, observation } if reason == "cancelled" && observation.reported_selection.is_none()));
        assert!(agent.start_next().await.unwrap());
        assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(text) if text == "follow-up"));
        assert!(matches!(agent.next_event().await.unwrap(), Event::Finished { reason, .. } if reason == "end_turn"));
        agent.shutdown().await.unwrap();
        let observed = audit(&path);
        assert_eq!(observed.last(), Some(&json!({"eof":true})));
        assert_eq!(observed.iter().filter(|entry| entry["method"] == "session/prompt").count(), 1);
        assert!(!observed.contains(&json!({"method":"session/cancel"})));
    }).await.expect("unsent cancellation watchdog");
}

fn quiet_readiness(fixture: &Fixture) -> (Launch<'_>, impl Future<Output = ()> + use<>) {
    let (reader, writer) = io::pipe().unwrap();
    let launch = Launch {
        test_stderr: Some(writer.into()),
        ..fixture.launch()
    };
    let ready = async move {
        let line = tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            let mut line = String::new();
            io::BufReader::new(reader).read_line(&mut line).unwrap();
            line
        })
        .await
        .unwrap();
        assert_eq!(line.trim_end(), "initialize received");
    };
    (launch, ready)
}

#[tokio::test]
async fn cancelling_quiet_initialization_waits_for_child_disposition() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("quiet-check").with_script(
            &dir.path().join("quiet.json"),
            json!({"quietInitialize":true, "prompts":{}, "exitCode":23}),
        );
        let (launch, ready) = quiet_readiness(&fixture);
        let result = check(launch, async {
            ready.await;
            CheckCutoff::OwnerStopping
        })
        .await;
        assert!(result.cancelled);
        assert!(!result.version_ok);
        let exit = result.exit.unwrap();
        assert_eq!(exit.status.code(), Some(23));
        assert!(!exit.termination_requested);

        let (launch, ready) = quiet_readiness(&fixture);
        let error = Agent::open(launch, &fixture.cwd, None, PermissionPolicy::Ask, ready)
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        let failure = error
            .get_ref()
            .unwrap()
            .downcast_ref::<StartupFailure>()
            .unwrap();
        let exit = failure.disposition.as_ref().unwrap();
        assert_eq!(exit.status.code(), Some(23));
        assert!(!exit.termination_requested);
    })
    .await
    .expect("quiet initialization cancellation watchdog");
}

#[tokio::test]
async fn supervisor_observes_idle_exit_before_shutdown() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("idle-exit").with_script(
            &dir.path().join("idle.json"),
            json!({"prompts":{}, "exitAfterInitialize":37}),
        );
        let mut wire = Wire::spawn(fixture.launch(), None).unwrap();
        assert_eq!(initialize(&mut wire).await.unwrap().version, 1);
        // Reserve after handoff but do not begin the I/O until the child has exited.
        let prompt = wire.request("session/prompt", json!({})).unwrap();
        let idle_exit = wire.observed_exit.take().unwrap().await.unwrap();
        assert_eq!(idle_exit.status.code(), Some(37));
        assert!(!idle_exit.termination_requested);
        let error = wire.receive_prompt(prompt).await.unwrap_err();
        assert!(error.get_ref().unwrap().is::<wire::UnsentPrompt>());
        assert_eq!(wire.shutdown().await.unwrap(), idle_exit);
    })
    .await
    .expect("idle exit watchdog");
}

#[tokio::test]
async fn idle_autonomous_work_is_drained_without_prompt_authority() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let audit = root.path().join("audit.jsonl");
        let fixture = Fixture::new("thread-idle").with_audit(&audit).with_script(
            &root.path().join("scenario.json"),
            json!({"autonomousAfterPrompt":"first", "prompts":{"first":[]}}),
        );
        let mut agent = fixture.open(None, PermissionPolicy::Allow).await;
        agent.hold_prompt("first".into()).unwrap();
        assert!(agent.start_next().await.unwrap());
        assert!(matches!(
            agent.next_event().await.unwrap(),
            Event::Finished { .. }
        ));
        loop {
            match agent.read_idle_frame().await {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(error) => panic!("idle reader failed: {error}"),
            }
        }
        assert!(agent.shutdown().await.unwrap().status.success());
        let observations = std::fs::read_to_string(audit).unwrap();
        assert!(observations.lines().any(|line| {
            serde_json::from_str::<Value>(line).unwrap()["refused_request"]
                == "autonomous-permission"
        }));
    })
    .await
    .unwrap();
}
