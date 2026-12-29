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

    pub(super) fn command(&self) -> handler::runtime::AgentCommand {
        handler::runtime::AgentCommand {
            argv: self.argv.clone(),
            env: self.env.clone(),
        }
    }

    async fn open(&self, saved: Option<&str>, policy: PermissionPolicy) -> Agent {
        Agent::open(self.launch(), &self.cwd, saved, policy, pending())
            .await
            .unwrap()
    }
}

/// The fixture agent's model options as Core's wire carries them.
fn fake_models() -> Vec<handler::AgentOption> {
    [("fake-small", "Fake Small"), ("fake-large", "Fake Large")]
        .map(|(value, name)| handler::AgentOption {
            value: value.into(),
            name: Some(name.into()),
        })
        .into()
}

#[test]
fn offered_options_keep_what_core_accepts() {
    let long = "x".repeat(257);
    let many: Vec<String> = (0..200).map(|n| format!("model-{n}")).collect();
    let listed = handler::AgentOption::list(
        [
            ("a", Some("A name")),
            ("b", Some("  ")),
            ("c", Some(long.as_str())),
            ("d", Some("two\nlines")),
            ("a", Some("again")),
            ("", Some("empty value")),
            (long.as_str(), None),
            ("bell\u{7}", None),
            ("e", None),
        ]
        .into_iter()
        .chain(many.iter().map(|value| (value.as_str(), None))),
    );
    let head: Vec<_> = listed
        .iter()
        .take(5)
        .map(|option| (option.value.as_str(), option.name.as_deref()))
        .collect();
    // An unfit name leaves the option without a name; an unfit, empty or repeated value is not offered.
    assert_eq!(
        head,
        [
            ("a", Some("A name")),
            ("b", None),
            ("c", None),
            ("d", None),
            ("e", None)
        ]
    );
    assert_eq!(listed.len(), 128);
    assert!(
        listed
            .iter()
            .all(|option| handler::AgentOption::fits(&option.value))
    );
}

fn usage_update(used: u64, size: u64) -> Value {
    json!({"update":{"sessionUpdate":"usage_update","used":used,"size":size}})
}

/// Runs each prompt in order on one session and returns the pair its finish carries.
async fn finish_contexts(
    script: Value,
    prompts: &[&str],
) -> Vec<Option<handler::ContextOccupancy>> {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Fixture::new("context").with_script(&dir.path().join("context.json"), script);
    let mut agent = fixture.open(None, PermissionPolicy::Ask).await;
    let mut seen = Vec::new();
    for prompt in prompts {
        agent.hold_prompt((*prompt).into()).unwrap();
        assert!(agent.start_next().await.unwrap());
        loop {
            match agent.next_event().await.unwrap() {
                Event::TextDelta(_) => {}
                Event::Finished { observation, .. } => {
                    seen.push(observation.context);
                    break;
                }
                other => panic!("Unexpected event: {other:?}"),
            }
        }
    }
    agent.shutdown().await.unwrap();
    seen
}

#[tokio::test]
async fn a_finish_carries_the_last_usage_pair_of_its_prompt_only() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let seen = finish_contexts(
            json!({"prompts":{
                "two": [usage_update(10, 100), usage_update(25, 100)],
                // Not whole numbers within range, or a counter missing: not a pair; the earlier one stays.
                "invalid": [usage_update(40, 100),
                    {"update":{"sessionUpdate":"usage_update","used":-1,"size":100}},
                    {"update":{"sessionUpdate":"usage_update","used":1.5,"size":100}},
                    {"update":{"sessionUpdate":"usage_update","used":u64::MAX,"size":100}},
                    {"update":{"sessionUpdate":"usage_update","used":7}}],
                "none": [],
            }}),
            &["two", "none", "invalid", "none"],
        )
        .await;
        let pair = |used, size| Some(handler::ContextOccupancy { used, size });
        // A prompt that reported none sends none, never the previous prompt's pair.
        assert_eq!(seen, [pair(25, 100), None, pair(40, 100), None]);
    })
    .await
    .expect("context pair watchdog");
}

#[tokio::test]
async fn a_selected_model_is_reported_with_the_agents_name() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut agent = Fixture::new("named")
            .open(None, PermissionPolicy::Ask)
            .await;
        agent
            .hold_selected_prompt("Reply with OK.".into(), Some("fake-large".into()), None)
            .unwrap();
        assert!(agent.start_next().await.unwrap());
        loop {
            match agent.next_event().await.unwrap() {
                Event::TextDelta(_) => {}
                Event::Finished { observation, .. } => {
                    assert_eq!(
                        observation.reported_selection,
                        Some(handler::ReportedSelection {
                            model: Some("fake-large".into()),
                            model_name: Some("Fake Large".into()),
                            effort: None,
                        })
                    );
                    break;
                }
                other => panic!("Unexpected event: {other:?}"),
            }
        }
        agent.shutdown().await.unwrap();
    })
    .await
    .expect("named selection watchdog");
}

#[tokio::test]
async fn a_refused_selection_carries_the_live_sessions_options() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("refused")
            .with_script(&dir.path().join("refuse.json"), json!({"prompts":{}}));
        let mut agent = fixture.open(None, PermissionPolicy::Ask).await;
        agent
            .hold_selected_prompt("Reply with OK.".into(), Some("not-offered".into()), None)
            .unwrap();
        let error = agent.start_next().await.unwrap_err();
        let refused = error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<SelectionRefused>())
            .expect("selection refusal");
        assert_eq!(refused.field, handler::SelectionField::Model);
        assert_eq!(refused.accepted, fake_models());
        agent.shutdown().await.unwrap();
    })
    .await
    .expect("refused selection watchdog");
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
async fn encoded_prompt_rejected_by_wire_is_wholly_unsent() {
    let dir = tempfile::tempdir().unwrap();
    let audit_path = dir.path().join("audit.jsonl");
    let fixture = Fixture::new("prompt-limit")
        .with_script(
            &dir.path().join("script.json"),
            json!({"auditSessions": true, "prompts": {"accepted": []}}),
        )
        .with_audit(&audit_path);
    let mut agent = fixture.open(None, PermissionPolicy::Ask).await;
    // The text fits; the session ID makes the encoded request exceed the frame cap.
    let session_id = std::mem::replace(&mut agent.session_id, "x".repeat(wire::MAX_FRAME));
    agent.hold_prompt("rejected".into()).unwrap();
    let error = agent.start_next().await.unwrap_err();
    assert!(matches!(
        start_problem(&error),
        Some(StartProblem {
            step: AgentStartStep::Prompt,
            reason: AgentStartCause::InvalidSetup,
        })
    ));
    agent.session_id = session_id;
    agent.hold_prompt("accepted".into()).unwrap();
    assert!(agent.start_next().await.unwrap());
    while !matches!(agent.next_event().await.unwrap(), Event::Finished { .. }) {}
    agent.shutdown().await.unwrap();
    let rows = audit(&audit_path);
    assert_eq!(
        rows.iter()
            .filter_map(|row| row["prompt_text"].as_str())
            .collect::<Vec<_>>(),
        ["accepted"]
    );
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
async fn startup_rejects_an_empty_command_before_spawning() {
    let root = tempfile::tempdir().unwrap();
    let error = Agent::open(
        Launch::new(&[], &[]),
        root.path(),
        None,
        PermissionPolicy::Ask,
        pending(),
    )
    .await
    .err()
    .expect("empty command must fail");
    assert_eq!(
        start_problem(&error).unwrap().reported(None),
        FailureReason::StartFailed {
            step: AgentStartStep::Program,
            cause: AgentStartCause::InvalidSetup,
        }
    );
}

#[tokio::test]
async fn startup_keeps_the_os_spawn_error_without_the_command() {
    let root = tempfile::tempdir().unwrap();
    let argv = [root.path().join("missing-fixture-program").into_os_string()];
    let error = Agent::open(
        Launch::new(&argv, &[]),
        root.path(),
        None,
        PermissionPolicy::Ask,
        pending(),
    )
    .await
    .err()
    .expect("missing program must fail");
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(matches!(
        start_problem(&error).unwrap().reported(None),
        FailureReason::StartFailed {
            step: AgentStartStep::Program,
            cause: AgentStartCause::OsError { code: Some(_) },
        }
    ));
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
        assert_eq!(result.models, fake_models());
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
        assert_eq!(result.models, fake_models());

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

#[test]
fn input_tokens_follow_the_reply_total() {
    let input = |usage: Value| {
        AttemptUsage::from_prompt_reply(&json!({"stopReason":"end_turn","usage":usage}))
            .and_then(|usage| usage.input_tokens)
    };
    // Uncached-only input: the total counts the cache, so input includes it.
    assert_eq!(
        input(
            json!({"inputTokens":4,"outputTokens":6,"cachedReadTokens":1000,"cachedWriteTokens":30,"totalTokens":1040})
        ),
        Some(1034)
    );
    // Input already includes the cache: the total is input plus output.
    assert_eq!(
        input(
            json!({"inputTokens":1034,"outputTokens":6,"cachedReadTokens":1000,"cachedWriteTokens":30,"totalTokens":1040})
        ),
        Some(1034)
    );
    // No cache counters: both readings agree.
    assert_eq!(
        input(json!({"inputTokens":7,"outputTokens":3,"totalTokens":10})),
        Some(7)
    );
    // Neither reading matches, or no total: input stays unknown, the rest is kept.
    assert_eq!(
        input(json!({"inputTokens":7,"outputTokens":3,"totalTokens":99})),
        None
    );
    assert_eq!(input(json!({"inputTokens":7,"outputTokens":3})), None);
    let kept = AttemptUsage::from_prompt_reply(&json!({"usage":{
        "inputTokens":7,"outputTokens":3,"cachedReadTokens":5,"totalTokens":99}}))
    .unwrap();
    assert_eq!(
        (kept.input_tokens, kept.output_tokens, kept.cached_tokens),
        (None, Some(3), Some(5))
    );
}
