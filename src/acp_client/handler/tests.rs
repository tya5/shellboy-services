use super::*;
use crate::acp_client::{
    self, Event, PermissionPolicy,
    tests::{Fixture, audit},
};
use serde_json::json;
use std::{
    collections::VecDeque, convert::Infallible, future::pending, sync::Mutex, time::Duration,
};

#[derive(Default)]
struct FakeOwner {
    work: Mutex<VecDeque<WaitReply>>,
    appends: Mutex<Vec<Append>>,
    finishes: Mutex<Vec<Finish>>,
    checks: Mutex<Vec<CheckReport>>,
    declarations: Mutex<Vec<Capabilities>>,
}

impl HandlerClient for FakeOwner {
    type Error = Infallible;

    async fn wait(&self, _: WaitRequest) -> Result<WaitReply, Self::Error> {
        Ok(self
            .work
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(WaitReply::TimedOut))
    }

    async fn append(&self, request: Append) -> Result<AppendReply, Self::Error> {
        self.appends.lock().unwrap().push(request);
        Ok(AppendReply::Accepted)
    }

    async fn finish(&self, request: Finish) -> Result<Receipt, Self::Error> {
        self.finishes.lock().unwrap().push(request);
        Ok(Receipt::Accepted)
    }

    async fn report_check(&self, report: CheckReport) -> Result<CheckReceipt, Self::Error> {
        self.checks.lock().unwrap().push(report);
        Ok(CheckReceipt::Accepted)
    }

    async fn declare_capabilities(
        &self,
        declaration: Capabilities,
    ) -> Result<Receipt, Self::Error> {
        self.declarations.lock().unwrap().push(declaration);
        Ok(Receipt::Accepted)
    }
}

async fn pull(client: &impl HandlerClient<Error = Infallible>) -> WaitReply {
    client
        .wait(WaitRequest {
            operation: OperationId("pull".into()),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn typed_turn_carries_one_attempt_from_grant_to_appends_and_finish() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let fixture = Fixture::new("typed-thread");
        let owner = FakeOwner::default();
        let attempt = Attempt {
            claim: ClaimId("claim-from-owner".into()),
            thread_id: "typed-thread".into(),
            run_id: "typed-run".into(),
            turn_id: "typed-turn".into(),
            attempt_id: "typed-attempt".into(),
        };
        owner
            .work
            .lock()
            .unwrap()
            .push_back(WaitReply::Work(Work::Turn(Box::new(TurnGrant {
                attempt: attempt.clone(),
                cwd: fixture.cwd.clone(),
                input: "scripted".into(),
                initial_instructions: String::new(),
                backend_session: None,
                options: Vec::new(),
            }))));
        let WaitReply::Work(Work::Turn(grant)) = pull(&owner).await else {
            panic!("expected Turn grant")
        };
        let mut agent = acp_client::Agent::open(
            fixture.launch(),
            &grant.cwd,
            None,
            PermissionPolicy::Ask,
            pending(),
        )
        .await
        .unwrap();
        let declaration = Capabilities::from_acp_v1(&agent.handshake).unwrap();
        assert_eq!(
            owner.declare_capabilities(declaration).await.unwrap(),
            Receipt::Accepted
        );
        agent.hold_prompt(grant.input).unwrap();
        assert!(agent.start_next().unwrap());
        let mut serial = 0;
        loop {
            let mut approval = None;
            let update = match agent.next_event().await.unwrap() {
                Event::TextDelta(text) => Update::TextDelta(text),
                Event::ToolCall(tool) => Update::ToolCall {
                    call_id: tool.id,
                    title: tool.title,
                    input: tool.input,
                },
                Event::ToolResult(tool) => Update::ToolResult {
                    call_id: tool.id,
                    output: tool.output,
                },
                Event::Approval {
                    id,
                    tool,
                    choices,
                    automated: None,
                } => {
                    approval = Some((id, choices[0].id.clone()));
                    Update::ApprovalRequested {
                        call_id: tool.id,
                        approval_id: id,
                        choices: choices
                            .into_iter()
                            .map(|choice| OptionValue {
                                id: choice.id,
                                label: choice.label,
                            })
                            .collect(),
                    }
                }
                Event::Finished { reason } => {
                    assert_eq!(reason, "end_turn");
                    break;
                }
                Event::Plan(_) | Event::ToolProgress(_) => continue,
                other => panic!("unexpected fixture event: {other:?}"),
            };
            serial += 1;
            assert_eq!(
                owner
                    .append(Append {
                        attempt: grant.attempt.clone(),
                        operation: OperationId(format!("append-{serial}")),
                        update
                    })
                    .await
                    .unwrap(),
                AppendReply::Accepted
            );
            if let Some((id, choice)) = approval {
                agent.answer_permission(id, Some(&choice)).unwrap();
            }
        }
        let session = BackendSession(agent.session_id.clone());
        assert_eq!(
            owner
                .finish(Finish {
                    operation: OperationId("finish".into()),
                    attempt: grant.attempt,
                    outcome: TurnOutcome::Completed,
                    backend_session: Some(session.clone()),
                    usage: AttemptUsage::default(),
                })
                .await
                .unwrap(),
            Receipt::Accepted
        );
        assert!(agent.shutdown().await.unwrap().status.success());
        let declarations = owner.declarations.into_inner().unwrap();
        assert_eq!(declarations[0].cwd_change, Some(false));
        assert_eq!(declarations[0].resume, Some(true));
        assert_eq!(declarations[0].usage_fields, None);
        let appends = owner.appends.into_inner().unwrap();
        assert!(appends.iter().all(|append| append.attempt == attempt));
        let mut text = String::new();
        let mut called = None;
        let mut approved = false;
        let mut resulted = false;
        for append in &appends {
            match &append.update {
                Update::TextDelta(delta) => text.push_str(delta),
                Update::ToolCall { call_id, .. } => called = Some(call_id),
                Update::ApprovalRequested { call_id, .. } => {
                    assert_eq!(called, Some(call_id));
                    approved = true;
                }
                Update::ToolResult { call_id, .. } => {
                    assert_eq!(called, Some(call_id));
                    assert!(approved);
                    resulted = true;
                }
            }
        }
        assert!(resulted);
        assert_eq!(text, "First last");
        let finishes = owner.finishes.into_inner().unwrap();
        assert_eq!(finishes[0].attempt, attempt);
        assert_eq!(finishes[0].backend_session, Some(session));
        assert_eq!(finishes[0].usage.input_tokens, None);
        assert!(owner.checks.into_inner().unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn diagnostic_uses_the_same_pull_without_turn_or_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("diagnostic.jsonl");
        let fixture = Fixture::new("diagnostic").with_audit(&path);
        let owner = FakeOwner::default();
        let request = CheckId("check-from-owner".into());
        owner
            .work
            .lock()
            .unwrap()
            .push_back(WaitReply::Work(Work::Check(CheckGrant {
                request: request.clone(),
                stage: CheckStage::LaunchAndHandshake,
            })));
        let WaitReply::Work(Work::Check(check)) = pull(&owner).await else {
            panic!("expected check grant");
        };
        assert_eq!(check.stage, CheckStage::LaunchAndHandshake);
        let result = acp_client::check(fixture.launch(), pending()).await;
        assert_eq!(result.cleanup_ok, Some(true));
        let version_supported = result.capabilities.as_ref().map(|_| result.version_ok);
        let capabilities =
            result
                .capabilities
                .filter(|_| result.version_ok)
                .and_then(|capabilities| {
                    Capabilities::from_acp_v1(&acp_client::Handshake {
                        version: 1,
                        capabilities,
                    })
                });
        let auth = match result.auth {
            acp_client::Auth::Unknown => AuthState::Unknown,
        };
        let report = CheckReport {
            request: check.request,
            result: CheckResult::LaunchAndHandshake(LaunchReport {
                launchable: result.launchable,
                version_supported,
                auth,
                capabilities,
                diagnostic: result.message.into(),
            }),
        };
        assert_eq!(
            owner.report_check(report).await.unwrap(),
            CheckReceipt::Accepted
        );
        let checks = owner.checks.into_inner().unwrap();
        assert_eq!(checks[0].request, request);
        let CheckResult::LaunchAndHandshake(launch) = &checks[0].result else {
            panic!("expected launch report");
        };
        assert!(launch.launchable);
        assert_eq!(launch.version_supported, Some(true));
        assert_eq!(launch.auth, AuthState::Unknown);
        let capabilities = launch.capabilities.as_ref().unwrap();
        assert_eq!(capabilities.cwd_change, Some(false));
        assert_eq!(capabilities.resume, Some(true));
        assert!(owner.appends.into_inner().unwrap().is_empty());
        assert!(owner.finishes.into_inner().unwrap().is_empty());
        let observed = audit(&path);
        assert!(observed.contains(&json!({"method": "initialize"})));
        assert!(observed.iter().all(|frame| !matches!(
            frame["method"].as_str(),
            Some("session/new" | "session/load" | "session/prompt")
        )));
    })
    .await
    .expect("fake agent watchdog");
}
