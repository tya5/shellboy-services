use super::*;
use crate::acp_client::{
    PermissionPolicy,
    tests::{Fixture, audit},
};
use serde_json::json;
use std::{
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;

type HeldAppend = (
    oneshot::Sender<()>,
    oneshot::Receiver<io::Result<AppendReply>>,
);

#[derive(Default)]
pub(super) struct FakeOwner {
    updates: Mutex<Vec<(String, String, Update)>>,
    pub(super) finishes: Mutex<Vec<(String, Outcome)>>,
    pub(super) failure_reasons: Mutex<Vec<Option<FailureReason>>>,
    checks: Mutex<Vec<(String, CheckReport)>>,
    pub(super) origins: Mutex<Vec<(bool, String)>>,
    pub(super) held_append: Mutex<Option<HeldAppend>>,
}

impl HandlerClient for FakeOwner {
    async fn wait(&self, operation: Option<&str>) -> io::Result<Work> {
        assert_eq!(operation, Some("op-wait"));
        serde_json::from_value(json!({"kind":"turn", "thread_id":"thread", "attempt_id":"exact-attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "input":[], "attachments":[], "session":{"mode":"continue","id":"saved-fixture-session"}})).map_err(io::Error::other)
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
        reason: Option<FailureReason>,
        _observation: FinishObservation,
    ) -> io::Result<FinishReply> {
        if reason.is_some() {
            self.failure_reasons.lock().unwrap().push(reason);
        }
        self.finishes
            .lock()
            .unwrap()
            .push((attempt.into(), outcome));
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

/// Pins the layer order to Core's `leading_items` (Core
/// src/control/driver/request.rs:242-270): preamble, extra, local, components.
#[test]
fn instruction_layers_follow_core_order() {
    let instructions = Instructions {
        head: Some(
            json!({"preamble":"P","extra":[{"body":"E1"},{"body":"E2"}],"local":"L","components":[{"body":"C1"},{"body":"C2"}]}),
        ),
        handoff_line: Some("H".into()),
    };
    assert_eq!(
        instructions.text().as_deref(),
        Some("P\n\nE1\n\nE2\n\nL\n\nC1\n\nC2\n\nH")
    );
}

#[test]
fn decodes_published_work_tags() {
    let value = json!({"kind":"turn", "thread_id":"thread", "attempt_id":"attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "session":{"mode":"continue","id":"saved"}, "instructions":{"head":{"preamble":"Guide","extra":[{"body":"Layer"}],"local":"Local"},"handoff_line":"Page History"}, "input":[], "attachments":[]});
    let Work::Turn(grant) = serde_json::from_value(value).unwrap() else {
        panic!("not a Turn grant")
    };
    assert_eq!(grant.attempt_id, "attempt");
    assert_eq!(grant.session, SessionGrant::Continue { id: "saved".into() });
    assert_eq!(
        grant.instructions.text().as_deref(),
        Some("Guide\n\nLayer\n\nLocal\n\nPage History")
    );
    for mode in [json!({"mode":"fresh"}), json!({"mode":"handoff"})] {
        let value = json!({"kind":"turn", "thread_id":"thread", "attempt_id":"attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "session":mode, "instructions":{"head":null,"handoff_line":null}, "input":[], "attachments":[]});
        let Work::Turn(grant) = serde_json::from_value(value).unwrap() else {
            panic!("not a Turn grant")
        };
        assert!(matches!(
            grant.session,
            SessionGrant::Fresh | SessionGrant::Handoff
        ));
        assert_eq!(grant.instructions.text(), None);
    }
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
                Update::Text { .. } | Update::Session { .. } => false,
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
                .any(|(attempt, outcome)| attempt == "permission-attempt"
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
                assert!(finishes.iter().any(|(attempt, outcome)| attempt == "quiet-attempt" && *outcome == Outcome::Cancelled));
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

/// One delegated Turn through the runtime against the scripted agent.
async fn session_turn(script: Value, session: Value) -> (Arc<FakeOwner>, Vec<Value>) {
    let root = tempfile::tempdir().unwrap();
    let audit_path = root.path().join("audit.jsonl");
    let fixture = Fixture::new("session-thread")
        .with_script(&root.path().join("scenario.json"), script)
        .with_audit(&audit_path);
    let grant: TurnGrant = serde_json::from_value(json!({
        "attempt_id":"session-attempt", "thread_id":"session-thread", "run_id":"run", "turn_id":"turn",
        "cwd":fixture.cwd, "session":session,
        "instructions":{"head":{"preamble":"GUIDE-HEAD","extra":[{"body":"LAYER-BODY"}]},"handoff_line":"HANDOFF-LINE"},
        "input":[{"role":"user","content":[{"type":"input_text","text":"hello"}]}], "attachments":[],
    }))
    .unwrap();
    let owner = Arc::new(FakeOwner::default());
    let (_keep, cancel) = oneshot::channel();
    let kept = runtime::turn(Arc::clone(&owner), &fixture.command(), grant, None, cancel)
        .await
        .unwrap();
    if let Some(session) = kept {
        session.shutdown().await.unwrap();
    }
    (owner, audit(&audit_path))
}

fn session_script(extra: Value) -> Value {
    let mut script = json!({"auditSessions":true, "matchPromptParagraph":true,
        "prompts":{"hello":[{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}]}});
    script
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    script
}

fn session_updates(owner: &FakeOwner) -> Vec<SessionStart> {
    owner
        .updates
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, _, update)| match update {
            Update::Session { session } => Some(session.clone()),
            _ => None,
        })
        .collect()
}

fn system_prompt(text: &str) -> Value {
    json!({"mode":"append","content":[{"type":"text","text":text}]})
}

fn audited<'a>(rows: &'a [Value], key: &str) -> Vec<&'a Value> {
    rows.iter().filter_map(|row| row.get(key)).collect()
}

/// The instructions never reach History: no reported update carries them.
fn assert_no_instruction_output(owner: &FakeOwner) {
    for (_, _, update) in owner.updates.lock().unwrap().iter() {
        let text = serde_json::to_string(update).unwrap();
        for marker in ["GUIDE-HEAD", "LAYER-BODY", "HANDOFF-LINE"] {
            assert!(!text.contains(marker), "{text}");
        }
    }
}

#[tokio::test]
async fn advertised_system_prompt_carries_instructions_outside_the_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (owner, rows) = session_turn(
            session_script(json!({"systemPrompt":true})),
            json!({"mode":"handoff"}),
        )
        .await;
        assert_eq!(
            audited(&rows, "new_system_prompt"),
            [&system_prompt("GUIDE-HEAD\n\nLAYER-BODY\n\nHANDOFF-LINE")]
        );
        assert_eq!(audited(&rows, "prompt_text"), [&json!("hello")]);
        assert_eq!(
            session_updates(&owner),
            [SessionStart::Handoff {
                id: "fake-session-1".into(),
                cause: None
            }]
        );
        // The session observation precedes every output update.
        assert!(matches!(
            owner.updates.lock().unwrap()[0].2,
            Update::Session { .. }
        ));
        assert_no_instruction_output(&owner);
        assert_eq!(
            *owner.finishes.lock().unwrap(),
            [("session-attempt".to_string(), Outcome::Completed)]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn without_the_capability_a_new_session_prompt_carries_the_instructions() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (owner, rows) = session_turn(session_script(json!({})), json!({"mode":"fresh"})).await;
        assert_eq!(audited(&rows, "new_system_prompt"), [&Value::Null]);
        assert_eq!(
            audited(&rows, "prompt_text"),
            [&json!("GUIDE-HEAD\n\nLAYER-BODY\n\nHANDOFF-LINE\n\nhello")]
        );
        assert_eq!(
            session_updates(&owner),
            [SessionStart::Fresh {
                id: "fake-session-1".into()
            }]
        );
        assert_no_instruction_output(&owner);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn loaded_session_gets_no_instructions_again() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let script = session_script(json!({"systemPrompt":true, "savedSessionId":"saved"}));
        let (owner, rows) = session_turn(script, json!({"mode":"continue","id":"saved"})).await;
        assert_eq!(audited(&rows, "system_prompt"), [&json!(false)]);
        assert!(audited(&rows, "new_system_prompt").is_empty());
        assert_eq!(audited(&rows, "prompt_text"), [&json!("hello")]);
        assert_eq!(
            session_updates(&owner),
            [SessionStart::Loaded { id: "saved".into() }]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn typed_not_found_or_missing_load_hands_off_in_the_same_turn() {
    tokio::time::timeout(Duration::from_secs(20), async {
        for extra in [
            json!({"systemPrompt":true}),
            json!({"systemPrompt":true, "loadSession":false}),
        ] {
            let load = extra["loadSession"] != false;
            let (owner, rows) = session_turn(
                session_script(extra),
                json!({"mode":"continue","id":"gone"}),
            )
            .await;
            assert_eq!(audited(&rows, "load_session").len(), usize::from(load));
            assert_eq!(
                audited(&rows, "new_system_prompt"),
                [&system_prompt("GUIDE-HEAD\n\nLAYER-BODY\n\nHANDOFF-LINE")]
            );
            assert_eq!(audited(&rows, "prompt_text"), [&json!("hello")]);
            assert_eq!(
                session_updates(&owner),
                [SessionStart::Handoff {
                    id: "fake-session-1".into(),
                    cause: Some(ResumeUnavailable::NotFound)
                }]
            );
            assert_eq!(
                *owner.finishes.lock().unwrap(),
                [("session-attempt".to_string(), Outcome::Completed)]
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ambiguous_load_failure_neither_replaces_nor_prompts() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let script = session_script(json!({"systemPrompt":true, "ambiguousLoad":true}));
        let (owner, rows) = session_turn(script, json!({"mode":"continue","id":"saved"})).await;
        assert_eq!(audited(&rows, "load_session").len(), 1);
        assert!(
            !rows
                .iter()
                .any(|row| row["method"] == "session/new" || row["method"] == "session/prompt")
        );
        assert!(session_updates(&owner).is_empty());
        assert_eq!(
            *owner.failure_reasons.lock().unwrap(),
            [Some(FailureReason::SessionResumeFailed)]
        );
        assert_eq!(
            *owner.finishes.lock().unwrap(),
            [("session-attempt".to_string(), Outcome::Failed)]
        );
    })
    .await
    .unwrap();
}

#[test]
fn session_update_matches_the_core_wire() {
    let update = Update::Session {
        session: SessionStart::Handoff {
            id: "new".into(),
            cause: Some(ResumeUnavailable::NotFound),
        },
    };
    assert_eq!(
        serde_json::to_value(&update).unwrap(),
        json!({"kind":"session","session":{"start":"handoff","id":"new","cause":"not_found"}})
    );
    let update = Update::Session {
        session: SessionStart::Handoff {
            id: "new".into(),
            cause: None,
        },
    };
    assert_eq!(
        serde_json::to_value(&update).unwrap(),
        json!({"kind":"session","session":{"start":"handoff","id":"new"}})
    );
    assert_eq!(
        serde_json::to_value(FailureReason::SessionResumeFailed).unwrap(),
        json!("session_resume_failed")
    );
}
