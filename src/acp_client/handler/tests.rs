use super::*;
use crate::acp_client::{
    PermissionPolicy,
    tests::{Fixture, audit},
};
use serde_json::json;
use std::{future::pending, sync::Mutex, time::Duration};
use tokio::sync::oneshot;

type HeldAppend = (
    oneshot::Sender<()>,
    oneshot::Receiver<io::Result<AppendReply>>,
);

#[derive(Default)]
pub(super) struct FakeOwner {
    updates: Mutex<Vec<(String, String, Update)>>,
    pub(super) finishes: Mutex<Vec<(String, Outcome, Option<String>)>>,
    pub(super) failure_reasons: Mutex<Vec<Option<FailureReason>>>,
    checks: Mutex<Vec<(String, CheckReport)>>,
    pub(super) origins: Mutex<Vec<(bool, String)>>,
    pub(super) held_append: Mutex<Option<HeldAppend>>,
}

impl HandlerClient for FakeOwner {
    async fn wait(&self, operation: Option<&str>) -> io::Result<Work> {
        assert_eq!(operation, Some("op-wait"));
        serde_json::from_value(json!({"kind":"turn", "thread_id":"thread", "attempt_id":"exact-attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "input":[], "attachments":[], "backend_session":"saved-fixture-session"})).map_err(io::Error::other)
    }

    async fn observe_attempt(
        &self,
        _: &str,
        stop: oneshot::Receiver<()>,
    ) -> io::Result<Option<AttemptEnd>> {
        let _ = stop.await;
        Ok(None)
    }
    async fn issue_process(&self, grant: &TurnGrant) -> io::Result<(String, ProcessOrigin)> {
        let attempt = grant.attempt_id.as_str();
        self.origins.lock().unwrap().push((true, attempt.into()));
        Ok((
            format!("fixture:{attempt}"),
            ProcessOrigin {
                instance_id: "fixture".into(),
                thread_id: grant.thread_id.clone(),
                run_id: "run".into(),
                turn_id: "turn".into(),
                execution_id: "execution".into(),
                token: "synthetic".into(),
            },
        ))
    }
    async fn retire_process(&self, launch: &str) -> io::Result<()> {
        self.origins
            .lock()
            .unwrap()
            .push((false, launch.strip_prefix("fixture:").unwrap().into()));
        Ok(())
    }
    async fn append(
        &self,
        operation: Option<&str>,
        attempt: &str,
        update: Update,
    ) -> io::Result<AppendReply> {
        self.updates.lock().unwrap().push((
            operation.unwrap_or_default().into(),
            attempt.into(),
            update,
        ));
        let held = self.held_append.lock().unwrap().take();
        if let Some((observed, release)) = held {
            observed.send(()).unwrap();
            return release.await.unwrap();
        }
        Ok(AppendReply::Accepted)
    }

    async fn finish(
        &self,
        _: Option<&str>,
        attempt: &str,
        outcome: Outcome,
        session: Option<String>,
        reason: Option<FailureReason>,
        _observation: FinishObservation,
    ) -> io::Result<FinishReply> {
        if reason.is_some() {
            self.failure_reasons.lock().unwrap().push(reason);
        }
        self.finishes
            .lock()
            .unwrap()
            .push((attempt.into(), outcome, session));
        Ok(if outcome == Outcome::Cancelled {
            FinishReply::Cancelled {
                attempt_id: attempt.into(),
            }
        } else {
            FinishReply::Reported
        })
    }

    async fn finish_check(
        &self,
        _: Option<&str>,
        check_id: &str,
        report: CheckReport,
    ) -> io::Result<CheckReply> {
        self.checks.lock().unwrap().push((check_id.into(), report));
        Ok(CheckReply::Reported)
    }
}

#[test]
fn decodes_published_work_tags() {
    let value = json!({"kind":"turn", "thread_id":"thread", "attempt_id":"attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "input":[], "attachments":[], "backend_session":"saved"});
    let Work::Turn(grant) = serde_json::from_value(value).unwrap() else {
        panic!("not a Turn grant")
    };
    assert_eq!(grant.attempt_id, "attempt");
    assert_eq!(grant.backend_session.as_deref(), Some("saved"));
    assert!(
        matches!(serde_json::from_value(json!({"kind":"check","check_id":"check","stage":"handshake"})).unwrap(), Work::Check { check_id, stage: CheckStage::Handshake } if check_id == "check")
    );
    assert!(
        matches!(serde_json::from_value(json!({"kind":"cancelled","attempt_id":"attempt"})).unwrap(), AttemptObservation::Cancelled { attempt_id: id } if id == "attempt")
    );
}

#[tokio::test]
async fn projects_one_declaration_and_one_terminal_result_per_tool() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("tools").with_script(&root.path().join("scenario.json"), json!({
            "prompts":{"tools":[
                {"update":{"sessionUpdate":"tool_call","toolCallId":"already","title":"Already done","status":"completed","rawOutput":"initial result"}},
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"already","status":"completed","rawOutput":"replacement"}},
                {"update":{"sessionUpdate":"tool_call","toolCallId":"later","title":"Still running","status":"pending"}},
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"later","status":"completed","rawOutput":"later result"}},
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"later","status":"failed","rawOutput":"duplicate"}}
            ]}
        }));
        let owner = FakeOwner::default();
        let mut agent = Agent::open(fixture.launch(), &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
        assert_eq!(run_prompt(&owner, &mut agent, "tool-attempt", "tools".into(), pending()).await.unwrap(), (FinishReply::Reported, Outcome::Completed));
        assert!(agent.shutdown().await.unwrap().status.success());
        let updates = owner.updates.into_inner().unwrap();
        assert!(updates.iter().all(|(_, attempt, _)| attempt == "tool-attempt"));
        for (id, name, output) in [("already", "Already done", "initial result"), ("later", "Still running", "later result")] {
            let relevant = updates.iter().map(|(_, _, update)| update).filter(|update| match update {
                Update::ToolCall { call_id, .. } | Update::ToolResult { call_id, .. } => call_id == id,
                Update::Text { .. } => false,
            }).collect::<Vec<_>>();
            assert_eq!(relevant, [
                &Update::ToolCall { call_id: id.into(), name: name.into(), arguments: "null".into() },
                &Update::ToolResult { call_id: id.into(), output: output.into() },
            ]);
        }
    }).await.unwrap();
}

#[tokio::test]
async fn image_bytes_become_a_typed_placeholder() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("images").with_script(&root.path().join("scenario.json"), json!({"prompts":{"images":[
            {"update":{"sessionUpdate":"tool_call","toolCallId":"acp","title":"Read","status":"completed","content":[{"type":"content","content":{"type":"image","data":"QUJD","mimeType":"image/png"}}]}},
            {"update":{"sessionUpdate":"tool_call","toolCallId":"raw","title":"Read","status":"completed","rawOutput":[{"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"QUI="}},{"type":"text","text":"kept"}]}},
            {"update":{"sessionUpdate":"tool_call","toolCallId":"padding","title":"Read","status":"completed","rawOutput":[{"type":"image","source":{"type":"base64","media_type":"image/gif","data":"="}}]}}
        ]}}));
        let owner = FakeOwner::default();
        let mut agent = Agent::open(fixture.launch(), &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
        assert_eq!(run_prompt(&owner, &mut agent, "attempt", "images".into(), pending()).await.unwrap(), (FinishReply::Reported, Outcome::Completed));
        assert!(agent.shutdown().await.unwrap().status.success());
        let outputs: Vec<Value> = owner.updates.into_inner().unwrap().iter().filter_map(|(_, _, update)| match update {
            Update::ToolResult { output, .. } => Some(serde_json::from_str(output).unwrap()),
            _ => None,
        }).collect();
        assert_eq!(outputs, [
            json!([{"type":"content","content":{"kind":"image","media_type":"image/png","bytes":3}}]),
            json!([{"kind":"image","media_type":"image/jpeg","bytes":2},{"type":"text","text":"kept"}]),
            json!([{"kind":"image","media_type":"image/gif","bytes":0}]),
        ]);
    }).await.unwrap();
}

#[tokio::test]
async fn denies_the_correlated_permission_without_authority() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("audit");
        let fixture = Fixture::new("permission").with_audit(&path);
        let owner = FakeOwner::default();
        let mut agent = Agent::open(
            fixture.launch(),
            &fixture.cwd,
            None,
            PermissionPolicy::Ask,
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(
            run_prompt(
                &owner,
                &mut agent,
                "permission-attempt",
                "scripted".into(),
                pending()
            )
            .await
            .unwrap(),
            (
                FinishReply::Cancelled {
                    attempt_id: "permission-attempt".into()
                },
                Outcome::Cancelled
            )
        );
        assert!(agent.shutdown().await.unwrap().status.success());
        let records = audit(&path);
        let request = records
            .iter()
            .find_map(|row| row["permission_requested"].as_str())
            .unwrap();
        assert!(
            records
                .iter()
                .any(|row| row["permission_refused"] == request)
        );
        assert!(!records.iter().any(|row| row["method"] == "session/cancel"));
        let updates = owner.updates.into_inner().unwrap();
        assert!(
            updates
                .iter()
                .all(|(_, attempt, update)| attempt == "permission-attempt"
                    && !matches!(update, Update::ToolResult { .. })
                    && !matches!(update, Update::Text { delta } if delta == "last"))
        );
        assert!(
            owner
                .finishes
                .into_inner()
                .unwrap()
                .iter()
                .any(|(attempt, outcome, _)| attempt == "permission-attempt"
                    && *outcome == Outcome::Cancelled)
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancels_the_peer_while_an_append_receipt_is_held() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for receipt_is_lost in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let fixture = Fixture::new("cancel").with_script(&root.path().join("scenario.json"), json!({
                "observeCancel":true,
                "prompts":{"quiet":[{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"before cancellation"}}},{"quiet":true}]}
            }));
            let (reader, writer) = io::pipe().unwrap();
            let launch = Launch { test_stderr: Some(writer.into()), ..fixture.launch() };
            let mut agent = Agent::open(launch, &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
            let (observed, append_in_flight) = oneshot::channel();
            let (release, receipt) = oneshot::channel();
            let (stop, cancel) = oneshot::channel();
            let owner = FakeOwner { held_append: Mutex::new(Some((observed, receipt))), ..FakeOwner::default() };
            let drive = run_prompt(&owner, &mut agent, "quiet-attempt", "quiet".into(), async { cancel.await.unwrap(); });
            let witness = async {
                append_in_flight.await.unwrap();
                stop.send(()).unwrap();
                let line = tokio::task::spawn_blocking(move || {
                    use std::io::BufRead;
                    let mut line = String::new();
                    io::BufReader::new(reader).read_line(&mut line).unwrap();
                    line
                }).await.unwrap();
                assert_eq!(line.trim_end(), "prompt cancellation answered");
                assert!(owner.finishes.lock().unwrap().is_empty());
                release.send(if receipt_is_lost { Err(io::Error::other("append receipt lost")) } else { Ok(AppendReply::Accepted) }).unwrap();
            };
            let (result, ()) = tokio::join!(drive, witness);
            assert!(agent.active.is_none(), "settled the active ACP request");
            assert!(agent.shutdown().await.unwrap().status.success());
            let updates = owner.updates.into_inner().unwrap();
            assert!(updates.iter().any(|(_, attempt, update)| attempt == "quiet-attempt" && matches!(update, Update::Text { delta } if delta == "before cancellation")));
            assert!(!updates.iter().any(|(_, _, update)| matches!(update, Update::Text { delta } if delta == "late after cancel")));
            let finishes = owner.finishes.into_inner().unwrap();
            if receipt_is_lost {
                assert_eq!(result.unwrap_err().to_string(), "append receipt lost");
                assert!(finishes.is_empty());
            } else {
                assert_eq!(result.unwrap(), (FinishReply::Cancelled { attempt_id: "quiet-attempt".into() }, Outcome::Cancelled));
                assert!(finishes.iter().any(|(attempt, outcome, _)| attempt == "quiet-attempt" && *outcome == Outcome::Cancelled));
            }
        }
    }).await.unwrap();
}

#[tokio::test]
async fn check_reports_only_a_unique_active_auth_label() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let root = tempfile::tempdir().unwrap();
        for (case, status, auth, label) in [
            ("active", json!({"state":"authenticated","accounts":[
                {"active":true,"label":"Fixture Route","email":"omitted@example.test","description":"omit this"},
                {"active":false,"label":"Other Route"}
            ]}), "signed_in", Some("Fixture Route")),
            ("ambiguous", json!({"state":"authenticated","accounts":[
                {"active":true,"label":"First"}, {"active":true,"label":"Second"}
            ]}), "signed_in", None),
            ("signed-out", json!({"state":"unauthenticated"}), "not_signed_in", None),
            ("unknown", json!({"state":"unknown"}), "unknown", None),
        ] {
            let audit_path = root.path().join(format!("{case}.audit"));
            let fixture = Fixture::new("check").with_audit(&audit_path).with_script(
                &root.path().join(format!("{case}.json")), json!({"prompts":{}, "authStatus":status}),
            );
            let owner = FakeOwner::default();
            let receipt = run_check(&owner, None, case, fixture.launch(), pending()).await.unwrap();
            assert_eq!(receipt, HandshakeOutcome::Reported(CheckReply::Reported));
            let checks = owner.checks.into_inner().unwrap();
            let report = serde_json::to_value(&checks[0].1).unwrap();
            assert_eq!(report["auth"], auth);
            assert_eq!(report.get("auth_label").and_then(serde_json::Value::as_str), label);
            assert!(!report.to_string().contains("omitted@example.test"));
            assert!(!report.to_string().contains("omit this"));
            let records = audit(&audit_path);
            assert_eq!(records.iter().filter(|row| row["method"] == "auth/status").count(), 1);
            assert!(!records.iter().any(|row| row["method"] == "session/prompt"));
        }
    }).await.unwrap();
}

#[tokio::test]
async fn auth_cutoff_reports_catalogue_only_on_budget_expiry() {
    use crate::acp_client::CheckCutoff;
    tokio::time::timeout(Duration::from_secs(10), async {
        for reason in [CheckCutoff::BudgetExpired, CheckCutoff::OwnerStopping] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("audit");
            let fixture = Fixture::new("check-cutoff").with_audit(&path).with_script(
                &root.path().join("scenario.json"),
                json!({"prompts":{}, "authStatus":{}, "quietAuthStatus":true}),
            );
            let (reader, writer) = io::pipe().unwrap();
            let launch = Launch {
                test_stderr: Some(writer.into()),
                ..fixture.launch()
            };
            let cutoff = async move {
                let marker = tokio::task::spawn_blocking(move || {
                    use std::io::BufRead;
                    let mut line = String::new();
                    io::BufReader::new(reader).read_line(&mut line).unwrap();
                    line
                })
                .await
                .unwrap();
                assert_eq!(marker.trim_end(), "auth/status received");
                reason
            };
            let owner = FakeOwner::default();
            let outcome = run_check(&owner, None, "exact-check", launch, cutoff)
                .await
                .unwrap();
            let reports = owner.checks.into_inner().unwrap();
            if reason == CheckCutoff::BudgetExpired {
                assert_eq!(outcome, HandshakeOutcome::Reported(CheckReply::Reported));
                let [
                    (
                        _,
                        CheckReport::Handshake {
                            capabilities,
                            auth,
                            auth_label,
                            ..
                        },
                    ),
                ] = reports.as_slice()
                else {
                    panic!("expected one handshake report");
                };
                assert_eq!(capabilities.models, ["fake-small", "fake-large"]);
                assert_eq!(*auth, AuthState::Unknown);
                assert!(auth_label.is_none());
            } else {
                assert_eq!(outcome, HandshakeOutcome::Cancelled);
                assert!(reports.is_empty());
            }
            let records = audit(&path);
            assert_eq!(
                records
                    .iter()
                    .filter(|row| row["method"] == "auth/status")
                    .count(),
                1
            );
            assert!(records.iter().any(|row| row["method"] == "session/delete"));
            assert_eq!(records.last(), Some(&json!({"eof":true})));
        }
    })
    .await
    .expect("auth cutoff watchdog");
}

#[tokio::test]
async fn check_reports_handshake_and_models_without_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("audit");
        let fixture = Fixture::new("check-fixture").with_audit(&path);
        let owner = FakeOwner::default();
        assert_eq!(
            run_check(&owner, None, "exact-check", fixture.launch(), pending())
                .await
                .unwrap(),
            HandshakeOutcome::Reported(CheckReply::Reported)
        );
        let [(id, report)] = &owner.checks.into_inner().unwrap()[..] else {
            panic!("expected one check")
        };
        assert_eq!(id, "exact-check");
        let CheckReport::Handshake {
            launchable,
            protocol_supported,
            auth,
            auth_label: None,
            capabilities,
            launch_failure: None,
        } = report
        else {
            panic!("expected handshake")
        };
        assert!(*launchable && *protocol_supported && capabilities.resume);
        assert!(!capabilities.cwd_change);
        assert_eq!(*auth, AuthState::Unknown);
        let records = audit(&path);
        assert!(records.iter().any(|event| event["method"] == "initialize"));
        assert!(!records.iter().any(|event| event["method"] == "auth/status"));
        assert!(capabilities.model_options);
        assert_eq!(capabilities.models, ["fake-small", "fake-large"]);
        let sessions: Vec<_> = records
            .iter()
            .filter_map(|event| event["method"].as_str())
            .filter(|method| method.starts_with("session/"))
            .collect();
        assert_eq!(sessions, ["session/new", "session/delete"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reply_check_deadline_distinguishes_unsent_and_started_prompt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        for started in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("audit");
            let fixture = Fixture::new("reply-deadline").with_audit(&path).with_script(
                &root.path().join("scenario.json"),
                json!({"prompts":{"deadline":[reply_text("received"),{"quiet":true}]}}),
            );
            let mut agent = Agent::open(fixture.launch(), root.path(), None, PermissionPolicy::Ask, pending()).await.unwrap();
            agent.hold_prompt("deadline".into()).unwrap();
            assert!(agent.start_next().await.unwrap());
            if started {
                assert!(matches!(agent.next_event().await.unwrap(), Event::TextDelta(text) if text == "received"));
            }
            // Before next_event the request is only reserved. A peer delta
            // proves the other case has passed its first write.
            let result = drive_reply_check(&mut agent, std::future::ready(())).await;
            agent.shutdown().await.unwrap();
            if started {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            } else {
                assert!(!result.unwrap());
            }
            assert_eq!(audit(&path).iter().filter(|row| row["method"] == "session/prompt").count(), usize::from(started));
        }
    }).await.unwrap();
}

#[tokio::test]
async fn explicit_reply_check_uses_fresh_session_without_turn_updates() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("reply-audit");
        let prompt = "Reply with OK.".repeat(30);
        let fixture = Fixture::new("reply-fixture")
            .with_script(
                &root.path().join("script.json"),
                json!({"prompts":{(&prompt):[reply_text("OK")]}}),
            )
            .with_audit(&path);
        let owner = FakeOwner::default();
        for id in ["first", "second"] {
            assert_eq!(
                run_reply_check(
                    &owner,
                    id,
                    fixture.launch(),
                    Ok(root.path()),
                    prompt.clone(),
                    pending()
                )
                .await
                .unwrap(),
                ReplyCheckOutcome::Reported(CheckReply::Reported)
            );
        }
        let rows = audit(&path);
        assert_eq!(
            rows.iter()
                .filter(|row| row["method"] == "session/new")
                .count(),
            2
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row["method"] == "session/prompt")
                .count(),
            2
        );
        assert!(!rows.iter().any(|row| row["method"] == "session/load"));
        assert!(owner.updates.into_inner().unwrap().is_empty());
        assert!(owner.finishes.into_inner().unwrap().is_empty());
        assert_eq!(
            owner.checks.into_inner().unwrap(),
            vec![
                (
                    "first".into(),
                    CheckReport::Reply {
                        received_reply: true
                    }
                ),
                (
                    "second".into(),
                    CheckReport::Reply {
                        received_reply: true
                    }
                )
            ]
        );
    })
    .await
    .unwrap();
}

fn reply_text(text: &str) -> Value {
    json!({"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}})
}

#[tokio::test]
async fn reply_check_preserves_terminal_reply_after_nonzero_exit() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let audit_path = root.path().join("diagnostic-audit");
        let check = Fixture::new("diagnostic")
            .with_script(
                &root.path().join("diagnostic.json"),
                json!({"exitCode":7,"prompts":{"check":[reply_text("OK")]}}),
            )
            .with_audit(&audit_path);
        let live = Fixture::new("live");
        let mut agent = Agent::open(
            live.launch(),
            &live.cwd,
            None,
            PermissionPolicy::Ask,
            pending(),
        )
        .await
        .unwrap();
        let (observed, append_in_flight) = oneshot::channel();
        let (release, receipt) = oneshot::channel();
        let owner = FakeOwner {
            held_append: Mutex::new(Some((observed, receipt))),
            ..FakeOwner::default()
        };
        let ordinary = run_prompt(&owner, &mut agent, "live", "identity".into(), pending());
        let diagnostic = async {
            append_in_flight.await.unwrap();
            assert_eq!(
                run_reply_check(
                    &owner,
                    "positive",
                    check.launch(),
                    Ok(root.path()),
                    "check".into(),
                    pending()
                )
                .await
                .unwrap(),
                ReplyCheckOutcome::Reported(CheckReply::Reported)
            );
            assert_eq!(
                *owner.checks.lock().unwrap(),
                [(
                    "positive".into(),
                    CheckReport::Reply {
                        received_reply: true
                    }
                )]
            );
            assert!(owner.finishes.lock().unwrap().is_empty());
            release.send(Ok(AppendReply::Accepted)).unwrap();
        };
        let (ordinary, ()) = tokio::join!(ordinary, diagnostic);
        assert_eq!(
            ordinary.unwrap(),
            (FinishReply::Reported, Outcome::Completed)
        );
        assert!(agent.shutdown().await.unwrap().status.success());
        assert_eq!(
            audit(&audit_path)
                .iter()
                .filter(|row| row["method"] == "session/prompt")
                .count(),
            1
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn reply_check_reports_correlated_prompt_refusal_once() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("audit");
        // An unknown prompt is refused with a correlated JSON-RPC error.
        let fixture = Fixture::new("refuses").with_audit(&path);
        let owner = FakeOwner::default();
        let result = run_reply_check(
            &owner,
            "refused",
            fixture.launch(),
            Ok(root.path()),
            "not in the script".into(),
            pending(),
        )
        .await
        .unwrap();
        assert_eq!(result, ReplyCheckOutcome::Reported(CheckReply::Reported));
        assert_eq!(
            *owner.checks.lock().unwrap(),
            [(
                "refused".into(),
                CheckReport::Reply {
                    received_reply: false
                }
            )]
        );
        let rows = audit(&path);
        assert_eq!(
            rows.iter()
                .filter(|row| row["method"] == "session/prompt")
                .count(),
            1
        );
        assert_eq!(rows.last().unwrap()["eof"], true);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn missing_agent_reports_typed_handshake_failure() {
    let root = tempfile::tempdir().unwrap();
    let argv = [root.path().join("absent-agent").into_os_string()];
    let owner = FakeOwner::default();
    let receipt = run_check(&owner, None, "missing", Launch::new(&argv, &[]), pending())
        .await
        .unwrap();
    assert_eq!(receipt, HandshakeOutcome::Reported(CheckReply::Reported));
    let checks = owner.checks.lock().unwrap();
    assert!(matches!(
        &checks[..],
        [(
            _,
            CheckReport::Handshake {
                launchable: false,
                protocol_supported: false,
                launch_failure: Some(LaunchFailure::NotFound),
                ..
            }
        )]
    ));
    let report = serde_json::to_string(&checks[0].1).unwrap();
    assert!(!report.contains("absent-agent"));
}

#[test]
fn bad_executable_format_is_a_typed_launch_failure() {
    #[cfg(unix)]
    let code = libc::ENOEXEC;
    #[cfg(windows)]
    let code = windows_sys::Win32::Foundation::ERROR_BAD_EXE_FORMAT as i32;
    assert_eq!(
        classify_launch_error(&io::Error::from_raw_os_error(code)),
        Some(LaunchFailure::NotExecutable)
    );
}
