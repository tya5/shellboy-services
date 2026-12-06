use super::*;
use crate::acp_client::{
    PermissionPolicy,
    tests::{Fixture, audit},
};
use serde_json::json;
use std::{future::pending, sync::Mutex, time::Duration};

#[derive(Default)]
pub(super) struct FakeOwner {
    updates: Mutex<Vec<(String, String, Update)>>,
    pub(super) finishes: Mutex<Vec<(String, Outcome, Option<String>)>>,
    checks: Mutex<Vec<(String, CheckReport)>>,
    cancel_on_append: bool,
}

impl HandlerClient for FakeOwner {
    async fn wait(&self, operation: Option<&str>) -> io::Result<Work> {
        assert_eq!(operation, Some("op-wait"));
        serde_json::from_value(json!({"kind":"turn", "thread_id":"thread", "attempt_id":"exact-attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "input":[], "attachments":[], "backend_session":"saved-fixture-session"})).map_err(io::Error::other)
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
        Ok(if self.cancel_on_append {
            AppendReply::Cancelled {
                attempt_id: Some(attempt.into()),
            }
        } else {
            AppendReply::Accepted
        })
    }

    async fn finish(
        &self,
        _: Option<&str>,
        attempt: &str,
        outcome: Outcome,
        session: Option<String>,
    ) -> io::Result<FinishReply> {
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
            let owner = FakeOwner { cancel_on_append, ..FakeOwner::default() };
            let Work::Turn(grant) = owner.wait(Some("op-wait")).await.unwrap() else { panic!("expected a Turn") };
            let mut agent = Agent::open(fixture.launch(), &fixture.cwd, grant.backend_session.as_deref(), PermissionPolicy::Ask, pending()).await.unwrap();
            let receipt = run_prompt(&owner, &mut agent, &grant.attempt_id, "scripted".into(), pending()).await.unwrap();
            assert!(agent.shutdown().await.unwrap().status.success());
            let updates = owner.updates.into_inner().unwrap();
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
            assert_eq!(owner.finishes.into_inner().unwrap(), vec![("exact-attempt".into(), outcome, Some("saved-fixture-session".into()))]);
        }
    }).await.unwrap();
}

#[tokio::test]
async fn check_reports_handshake_without_session_or_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("audit");
        let fixture = Fixture::new("check-fixture").with_audit(&path);
        let owner = FakeOwner::default();
        assert_eq!(
            run_check(&owner, None, "exact-check", fixture.launch(), pending())
                .await
                .unwrap(),
            CheckReply::Reported
        );
        let [(id, report)] = &owner.checks.into_inner().unwrap()[..] else {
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
