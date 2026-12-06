use super::*;
use crate::acp_client::{
    PermissionPolicy,
    tests::{Fixture, audit},
};
use serde_json::json;
use std::{future::pending, sync::Mutex, time::Duration};

#[derive(Default)]
struct FakeOwner {
    updates: Mutex<Vec<(String, String, Update)>>,
    finishes: Mutex<Vec<(String, Outcome, Option<String>)>>,
    checks: Mutex<Vec<(String, CheckReport)>>,
    cancel_on_append: bool,
}

impl HandlerTransport for FakeOwner {
    async fn call(&self, operation: &str, command: Command) -> io::Result<Value> {
        Ok(match command {
            Command::AgentTurnWait(WaitArgs { handler }) => {
                assert_eq!(handler.connection, "fixture");
                assert_eq!(handler.token, "test-only");
                assert_eq!(operation, "op-wait");
                json!({"kind":"turn", "thread_id":"thread", "attempt_id":"exact-attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "input":[], "attachments":[], "backend_session":"saved-fixture-session"})
            }
            Command::AgentTurnAppend(args) => {
                let attempt = args.attempt_id;
                self.updates
                    .lock()
                    .unwrap()
                    .push((operation.into(), attempt.clone(), args.update));
                if self.cancel_on_append {
                    json!({"kind":"cancelled","attempt_id":attempt})
                } else {
                    json!({"kind":"accepted"})
                }
            }
            Command::AgentTurnFinish(args) => {
                let attempt = args.attempt_id;
                self.finishes.lock().unwrap().push((
                    attempt.clone(),
                    args.outcome,
                    args.backend_session,
                ));
                if args.outcome == Outcome::Cancelled {
                    json!({"kind":"cancelled","attempt_id":attempt})
                } else {
                    json!({"kind":"reported"})
                }
            }
            Command::AgentCheckFinish(args) => {
                self.checks
                    .lock()
                    .unwrap()
                    .push((args.check_id, args.report));
                json!({"kind":"reported"})
            }
            _ => panic!("Unexpected command"),
        })
    }
}

fn client(fake: FakeOwner) -> WireClient<FakeOwner> {
    WireClient::new(
        HandlerKey {
            connection: "fixture".into(),
            token: "test-only".into(),
        },
        fake,
    )
}

#[test]
fn decodes_published_work_tags_and_uses_core_command_shape() {
    use shellboy_protocol::{
        Command,
        agent::{HandlerKey, WaitArgs},
    };
    let command = Command::AgentTurnWait(WaitArgs {
        handler: HandlerKey {
            connection: "fixture".into(),
            token: "test-only".into(),
        },
    });
    assert_eq!(
        serde_json::to_value(command).unwrap(),
        json!({"command":"agent.turn.wait","args":{"handler":{"connection":"fixture","token":"test-only"}}})
    );
    let value = json!({"kind":"turn", "thread_id":"thread", "attempt_id":"attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "input":[], "attachments":[], "backend_session":"saved"});
    let Work::Turn(grant) = serde_json::from_value(value).unwrap() else {
        panic!("not a Turn grant")
    };
    assert_eq!(grant.attempt_id, "attempt");
    assert_eq!(grant.backend_session.as_deref(), Some("saved"));
    assert!(
        matches!(serde_json::from_value(json!({"kind":"check","check_id":"check"})).unwrap(), Work::Check { check_id } if check_id == "check")
    );
    assert!(
        matches!(serde_json::from_value(json!({"kind":"cancelled","attempt_id":"attempt"})).unwrap(), Work::Cancelled { attempt_id: Some(id) } if id == "attempt")
    );
}

#[tokio::test]
async fn maps_fake_agent_updates_and_reports_exact_attempt_outcome() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for cancel_on_append in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut script: Value = serde_json::from_str(include_str!("../../../tests/fixtures/acp-client/scenario.json")).unwrap();
            script["prompts"]["scripted"].as_array_mut().unwrap().retain(|entry| entry.get("permission").is_none());
            let fixture = Fixture::new("exact-thread").with_script(&root.path().join("scenario.json"), script);
            let owner = client(FakeOwner { cancel_on_append, ..FakeOwner::default() });
            let Work::Turn(grant) = owner.wait("op-wait").await.unwrap() else { panic!("expected a Turn") };
            let mut agent = Agent::open(fixture.launch(), &fixture.cwd, grant.backend_session.as_deref(), PermissionPolicy::Ask, pending()).await.unwrap();
            let mut serial = 0;
            let receipt = run_prompt(&owner, &mut agent, &grant.attempt_id, "scripted".into(), || {
                serial += 1;
                format!("op-{serial}")
            }, pending()).await.unwrap();
            assert!(agent.shutdown().await.unwrap().status.success());
            let updates = owner.transport.updates.into_inner().unwrap();
            assert!(updates.iter().all(|(_, attempt, _)| attempt == "exact-attempt"));
            assert!(matches!(&updates[0].2, Update::Text { delta } if delta == "First "));
            let outcome = if cancel_on_append {
                assert_eq!(updates.len(), 1);
                assert_eq!(receipt, FinishReply::Cancelled { attempt_id: "exact-attempt".into() });
                Outcome::Cancelled
            } else {
                assert!(updates.iter().any(|(_, _, update)| matches!(update, Update::ToolCall { call_id, arguments, .. } if call_id == "fixture-call" && arguments == "null")));
                assert!(updates.iter().any(|(_, _, update)| matches!(update, Update::ToolResult { call_id, output } if call_id == "fixture-call" && output.contains("Fixture result"))));
                assert!(matches!(&updates.last().unwrap().2, Update::Text { delta } if delta == "last"));
                assert_eq!(receipt, FinishReply::Reported);
                Outcome::Completed
            };
            assert_eq!(owner.transport.finishes.into_inner().unwrap(), vec![("exact-attempt".into(), outcome, Some("saved-fixture-session".into()))]);
        }
    }).await.unwrap();
}

#[tokio::test]
async fn check_reports_handshake_without_session_or_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("audit");
        let fixture = Fixture::new("check-fixture").with_audit(&path);
        let owner = client(FakeOwner::default());
        assert_eq!(
            run_check(
                &owner,
                "op-check",
                "exact-check",
                fixture.launch(),
                pending()
            )
            .await
            .unwrap(),
            CheckReply::Reported
        );
        let [(id, report)] = &owner.transport.checks.into_inner().unwrap()[..] else {
            panic!("expected one check")
        };
        assert_eq!(id, "exact-check");
        assert!(report.launchable && report.protocol_supported && report.capabilities.resume);
        assert!(!report.capabilities.cwd_change);
        assert_eq!(report.auth, AuthState::Unknown);
        let records = audit(&path);
        assert!(records.iter().any(|event| event["method"] == "initialize"));
        assert!(!records.iter().any(|event| {
            event["method"]
                .as_str()
                .is_some_and(|method| method.starts_with("session/"))
        }));
    })
    .await
    .unwrap();
}
