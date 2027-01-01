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

/// No held input reaches the prompt: the observer's side of the channel is gone.
pub(super) fn closed_inputs() -> tokio::sync::mpsc::Receiver<InputBatch> {
    tokio::sync::mpsc::channel(1).1
}

type HeldAppend = (
    oneshot::Sender<()>,
    oneshot::Receiver<io::Result<AppendReply>>,
);

#[derive(Default)]
pub(super) struct FakeOwner {
    pub(super) updates: Mutex<Vec<(String, String, Update)>>,
    pub(super) finishes: Mutex<Vec<(String, Outcome)>>,
    pub(super) failure_reasons: Mutex<Vec<Option<FailureReason>>>,
    checks: Mutex<Vec<(String, CheckReport)>>,
    pub(super) origins: Mutex<Vec<(bool, String)>>,
    held_text_append: Mutex<Option<HeldAppend>>,
    pub(super) held_append: Mutex<Option<HeldAppend>>,
    held_tool_append: Mutex<Option<HeldAppend>>,
    fail_retirement: bool,
    wait_for_retirement_on_bind: bool,
    retired: tokio::sync::Notify,
    /// Core's definite refusal of a mid-turn input acknowledgement (#730).
    pub(super) refuse_input: std::sync::atomic::AtomicBool,
    /// `background_pending` of each finish, in order.
    pub(super) pending: Mutex<Vec<bool>>,
    finish_usage: Mutex<Vec<Option<crate::acp_client::AttemptUsage>>>,
    /// Each `agent.background.report` value, in order.
    pub(super) reports: Mutex<Vec<bool>>,
    /// Core's failure to answer an `agent.background.report` with success (#105).
    pub(super) fail_reports: std::sync::atomic::AtomicBool,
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
        _: tokio::sync::mpsc::Sender<InputBatch>,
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
        if self.fail_retirement {
            return Err(io::Error::other(CoreRefusal {
                operation_id: "fixture-retirement".into(),
                launch_id: Some(launch.into()),
                may_have_been_applied: false,
                code: "invalid_state".into(),
                reason: None,
            }));
        }
        self.origins
            .lock()
            .unwrap()
            .push((false, launch.strip_prefix("fixture:").unwrap().into()));
        self.retired.notify_one();
        Ok(())
    }
    async fn turn_start(&self) -> io::Result<TurnStart> {
        Err(io::Error::other("The runtime tests answer cycles directly"))
    }
    async fn background_report(&self, pending: bool) -> io::Result<()> {
        self.reports.lock().unwrap().push(pending);
        if self.fail_reports.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(io::Error::other("Core did not answer the report"));
        }
        Ok(())
    }
    async fn append(
        &self,
        operation: Option<&str>,
        attempt: &str,
        update: Update,
    ) -> io::Result<AppendReply> {
        if self.wait_for_retirement_on_bind && matches!(update, Update::Session { .. }) {
            self.retired.notified().await;
        }
        let text = matches!(update, Update::Text { .. });
        let tool = matches!(&update, Update::ToolCall { call_id, .. } if call_id == "flush");
        let refuse = matches!(update, Update::Input { .. })
            && self.refuse_input.load(std::sync::atomic::Ordering::SeqCst);
        self.updates.lock().unwrap().push((
            operation.unwrap_or_default().into(),
            attempt.into(),
            update,
        ));
        if refuse {
            return Err(io::Error::other(AppendRefused {
                code: "invalid_argument".into(),
                message: None,
            }));
        }
        let held = self.held_append.lock().unwrap().take().or_else(|| {
            if text {
                self.held_text_append.lock().unwrap().take()
            } else if tool {
                self.held_tool_append.lock().unwrap().take()
            } else {
                None
            }
        });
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
        observation: FinishObservation,
    ) -> io::Result<FinishReply> {
        self.pending
            .lock()
            .unwrap()
            .push(observation.background_pending);
        self.finish_usage.lock().unwrap().push(observation.usage);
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

#[test]
fn decodes_published_work_tags() {
    let value = json!({"kind":"turn", "thread_id":"thread", "attempt_id":"attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "session":{"mode":"continue","id":"saved"}, "instructions":"Guide\n\nWorking instructions from \"/fixture/AGENTS.md\" (user-editable):\nLocal\n\nPage History", "input":[], "attachments":[]});
    let Work::Turn(grant) = serde_json::from_value(value).unwrap() else {
        panic!("not a Turn grant")
    };
    assert_eq!(grant.attempt_id, "attempt");
    assert_eq!(grant.session, SessionGrant::Continue { id: "saved".into() });
    // Core renders the text (Core #715); the grant hands it through unchanged.
    assert_eq!(
        grant.instructions.as_deref(),
        Some(
            "Guide\n\nWorking instructions from \"/fixture/AGENTS.md\" (user-editable):\nLocal\n\nPage History"
        )
    );
    for mode in [json!({"mode":"fresh"}), json!({"mode":"handoff"})] {
        let value = json!({"kind":"turn", "thread_id":"thread", "attempt_id":"attempt", "run_id":"run", "turn_id":"turn", "cwd":"/fixture", "session":mode, "instructions":null, "input":[], "attachments":[]});
        let Work::Turn(grant) = serde_json::from_value(value).unwrap() else {
            panic!("not a Turn grant")
        };
        assert!(matches!(
            grant.session,
            SessionGrant::Fresh | SessionGrant::Handoff
        ));
        assert_eq!(grant.instructions, None);
    }
    assert!(
        matches!(serde_json::from_value(json!({"kind":"check","check_id":"check","stage":"handshake"})).unwrap(), Work::Check { check_id, stage: CheckStage::Handshake } if check_id == "check")
    );
    assert!(
        matches!(serde_json::from_value(json!({"kind":"cancelled","attempt_id":"attempt"})).unwrap(), AttemptObservation::Cancelled { attempt_id: id } if id == "attempt")
    );
}

/// Run recorded claude-agent-acp 0.109.1 update sequences and return the
/// ToolCall/ToolResult updates Core would receive, in order.
async fn recorded_tool_updates(updates: Value) -> Vec<Update> {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::new("recorded").with_script(
        &root.path().join("scenario.json"),
        json!({"prompts":{"recorded":updates}}),
    );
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
    run_prompt(
        &owner,
        &mut agent,
        "recorded-attempt",
        "recorded".into(),
        &mut closed_inputs(),
        pending(),
    )
    .await
    .unwrap();
    assert!(agent.shutdown().await.unwrap().status.success());
    owner
        .updates
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(_, _, update)| update)
        .filter(|update| matches!(update, Update::ToolCall { .. } | Update::ToolResult { .. }))
        .collect()
}

fn call(id: &str, name: &str, arguments: Value) -> Update {
    Update::ToolCall {
        call_id: id.into(),
        name: name.into(),
        arguments: arguments.to_string(),
    }
}

fn result(id: &str, output: &str) -> Update {
    Update::ToolResult {
        call_id: id.into(),
        output: output.into(),
    }
}

// Fixtures follow what claude-agent-acp 0.109.1 sends to an AIR client (this client
// always advertises AIR): `tool_call` at content_block_start without `rawInput`
// (dist/tool-calls/renderer.js:134-157, `inputComplete === false`), partial
// refinements without `rawInput` (renderer.js:180-190), then the complete
// refinement with `rawInput` (renderer.js:160-170), then the result with a
// status (renderer.js:359-372). For Edit and Write `rawInput()` removes the file
// text (renderer.js:572-586; reporters/file-edit.js:38 and :96) and the text
// travels only as an ACP `diff` content block (file-edit.js:28-35, :88-95).
fn early(id: &str, name: &str, title: &str, kind: &str) -> Value {
    json!({"update":{"sessionUpdate":"tool_call","toolCallId":id,"title":title,"kind":kind,"status":"pending","content":[],"_meta":{"claudeCode":{"toolName":name}}}})
}

fn partial(id: &str, name: &str, title: &str) -> Value {
    json!({"update":{"sessionUpdate":"tool_call_update","toolCallId":id,"title":title,"_meta":{"claudeCode":{"toolName":name}}}})
}

#[tokio::test]
async fn recorded_bash_is_declared_at_its_complete_input_before_it_ends() {
    // The result is missing: a running command is already in History.
    let sequence = recorded_tool_updates(json!([
        early("toolu_bash", "Bash", "Terminal", "execute"),
        partial("toolu_bash", "Bash", "Terminal"),
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_bash","title":"ls -la","kind":"execute","rawInput":{"command":"ls -la","description":"List files"},"content":[],"_meta":{"claudeCode":{"toolName":"Bash"}}}},
    ])).await;
    assert_eq!(
        sequence,
        [call(
            "toolu_bash",
            "Bash",
            json!({"command":"ls -la","description":"List files"})
        )]
    );
}

#[tokio::test]
async fn recorded_read_is_named_read_not_by_its_spaced_title() {
    let sequence = recorded_tool_updates(json!([
        early("toolu_read", "Read", "Read File", "read"),
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_read","title":"Read src/main.rs","kind":"read","rawInput":{"file_path":"/w/src/main.rs"},"locations":[{"path":"/w/src/main.rs","line":1}],"_meta":{"claudeCode":{"toolName":"Read"}}}},
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_read","status":"completed","_meta":{"claudeCode":{"toolName":"Read"}}}},
    ])).await;
    assert_eq!(
        sequence,
        [
            call("toolu_read", "Read", json!({"file_path":"/w/src/main.rs"})),
            result("toolu_read", "")
        ]
    );
}

#[tokio::test]
async fn recorded_edit_takes_old_and_new_text_from_the_diff_block() {
    let sequence = recorded_tool_updates(json!([
        early("toolu_edit", "Edit", "Edit", "edit"),
        // AIR rawInput carries no old_string/new_string.
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_edit","title":"Edit a.txt","kind":"edit","rawInput":{"file_path":"/w/a.txt"},"content":[{"type":"diff","path":"/w/a.txt","oldText":"a","newText":"b"}],"locations":[{"path":"/w/a.txt"}],"_meta":{"claudeCode":{"toolName":"Edit"}}}},
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_edit","status":"completed","content":"edited"}},
    ])).await;
    assert_eq!(
        sequence,
        [
            call(
                "toolu_edit",
                "Edit",
                json!({"file_path":"/w/a.txt","diff":[{"path":"/w/a.txt","oldText":"a","newText":"b"}]})
            ),
            result("toolu_edit", "edited"),
        ]
    );
}

#[tokio::test]
async fn recorded_write_takes_the_file_text_from_the_diff_block() {
    let sequence = recorded_tool_updates(json!([
        // The early Write names the file with a diff that has no text yet (file-edit.js:31).
        {"update":{"sessionUpdate":"tool_call","toolCallId":"toolu_write","title":"Preparing file…","kind":"edit","status":"pending","content":[],"_meta":{"claudeCode":{"toolName":"Write"}}}},
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_write","title":"Write b.txt","kind":"edit","rawInput":{"file_path":"/w/b.txt"},"content":[{"type":"diff","path":"/w/b.txt","oldText":null,"newText":"hello\n"}],"_meta":{"claudeCode":{"toolName":"Write"}}}},
        {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_write","status":"completed"}},
    ])).await;
    assert_eq!(
        sequence,
        [
            call(
                "toolu_write",
                "Write",
                json!({"file_path":"/w/b.txt","diff":[{"path":"/w/b.txt","oldText":null,"newText":"hello\n"}]})
            ),
            result("toolu_write", ""),
        ]
    );
}

#[tokio::test]
async fn a_call_that_never_gets_input_is_declared_at_turn_end() {
    let sequence =
        recorded_tool_updates(json!([early("toolu_never", "Read", "Read File", "read")])).await;
    assert_eq!(sequence, [call("toolu_never", "Read", Value::Null)]);
}

#[tokio::test]
async fn a_declared_running_call_survives_a_real_v1_cancel() {
    // session/cancel, then the prompt response with stopReason cancelled. ACP v1 has
    // no per-call `cancelled` status, so the call has no result.
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("cancel").with_script(&root.path().join("scenario.json"), json!({
            "observeCancel":true,
            "prompts":{"running":[
                early("toolu_run", "Bash", "Terminal", "execute"),
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"toolu_run","title":"sleep 100","kind":"execute","rawInput":{"command":"sleep 100"},"content":[],"_meta":{"claudeCode":{"toolName":"Bash"}}}},
                {"quiet":true}
            ]}
        }));
        let (reader, writer) = io::pipe().unwrap();
        let launch = Launch { test_stderr: Some(writer.into()), ..fixture.launch() };
        let mut agent = Agent::open(launch, &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
        let (observed, append_in_flight) = oneshot::channel();
        let (release, receipt) = oneshot::channel();
        let (stop, cancel) = oneshot::channel();
        let owner = FakeOwner { held_append: Mutex::new(Some((observed, receipt))), ..FakeOwner::default() };
        let mut idle = closed_inputs();
        let drive = run_prompt(&owner, &mut agent, "running-attempt", "running".into(), &mut idle, async { cancel.await.unwrap(); });
        let witness = async {
            // The declaration is the first append, while the command is still running.
            append_in_flight.await.unwrap();
            stop.send(()).unwrap();
            let line = tokio::task::spawn_blocking(move || {
                use std::io::BufRead;
                let mut line = String::new();
                io::BufReader::new(reader).read_line(&mut line).unwrap();
                line
            }).await.unwrap();
            assert_eq!(line.trim_end(), "prompt cancellation answered");
            release.send(Ok(AppendReply::Accepted)).unwrap();
        };
        let (result, ()) = tokio::join!(drive, witness);
        assert_eq!(result.unwrap(), (FinishReply::Cancelled { attempt_id: "running-attempt".into() }, Outcome::Cancelled));
        assert!(agent.shutdown().await.unwrap().status.success());
        let tools: Vec<_> = owner.updates.into_inner().unwrap().into_iter().map(|(_, _, update)| update)
            .filter(|update| matches!(update, Update::ToolCall { .. } | Update::ToolResult { .. })).collect();
        assert_eq!(tools, [call("toolu_run", "Bash", json!({"command":"sleep 100"}))]);
    }).await.unwrap();
}

#[tokio::test]
async fn projects_one_declaration_and_one_terminal_result_per_tool() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let fixture = Fixture::new("tools").with_script(&root.path().join("scenario.json"), json!({
            "prompts":{"tools":[
                {"update":{"sessionUpdate":"tool_call","toolCallId":"already","title":"Already done","kind":"other","status":"completed","rawOutput":"initial result"}},
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"already","status":"completed","rawOutput":"replacement"}},
                {"update":{"sessionUpdate":"tool_call","toolCallId":"later","title":"Still running","status":"pending"}},
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"later","status":"completed","rawOutput":"later result"}},
                {"update":{"sessionUpdate":"tool_call_update","toolCallId":"later","status":"failed","rawOutput":"duplicate"}}
            ]}
        }));
        let owner = FakeOwner::default();
        let mut agent = Agent::open(fixture.launch(), &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
        assert_eq!(run_prompt(&owner, &mut agent, "tool-attempt", "tools".into(), &mut closed_inputs(), pending()).await.unwrap(), (FinishReply::Reported, Outcome::Completed));
        assert!(agent.shutdown().await.unwrap().status.success());
        let updates = owner.updates.into_inner().unwrap();
        assert!(updates.iter().all(|(_, attempt, _)| attempt == "tool-attempt"));
        for (id, name, output) in [("already", "other", "initial result"), ("later", "other", "later result")] {
            let relevant = updates.iter().map(|(_, _, update)| update).filter(|update| match update {
                Update::ToolCall { call_id, .. } | Update::ToolResult { call_id, .. } => call_id == id,
                Update::Text { .. } | Update::Session { .. } | Update::Input { .. } => false,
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
        assert_eq!(run_prompt(&owner, &mut agent, "attempt", "images".into(), &mut closed_inputs(), pending()).await.unwrap(), (FinishReply::Reported, Outcome::Completed));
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
                &mut closed_inputs(),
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
            let mut idle = closed_inputs();
            let drive = run_prompt(&owner, &mut agent, "quiet-attempt", "quiet".into(), &mut idle, async { cancel.await.unwrap(); });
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
                assert_eq!(
            serde_json::to_value(&capabilities.models).unwrap(),
            json!([{"value":"fake-small","name":"Fake Small"},{"value":"fake-large","name":"Fake Large"}])
        );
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
        // Core refuses a check report with a field it does not know; mid-turn input is
        // declared by the session report alone (Core #730).
        assert!(
            serde_json::to_value(capabilities)
                .unwrap()
                .get("mid_turn_input")
                .is_none()
        );
        assert_eq!(*auth, AuthState::Unknown);
        let records = audit(&path);
        assert!(records.iter().any(|event| event["method"] == "initialize"));
        assert!(!records.iter().any(|event| event["method"] == "auth/status"));
        assert!(capabilities.model_options);
        assert_eq!(
            serde_json::to_value(&capabilities.models).unwrap(),
            json!([{"value":"fake-small","name":"Fake Small"},{"value":"fake-large","name":"Fake Large"}])
        );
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
        let mut idle = closed_inputs();
        let ordinary = run_prompt(
            &owner,
            &mut agent,
            "live",
            "identity".into(),
            &mut idle,
            pending(),
        );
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
    session_turn_with(script, session, json!([])).await
}

async fn session_turn_with(
    script: Value,
    session: Value,
    attachments: Value,
) -> (Arc<FakeOwner>, Vec<Value>) {
    let owner = Arc::new(FakeOwner::default());
    let (result, rows) = attempt_session_turn(&owner, script, session, attachments).await;
    result.unwrap();
    (owner, rows)
}

async fn attempt_session_turn(
    owner: &Arc<FakeOwner>,
    script: Value,
    session: Value,
    attachments: Value,
) -> (io::Result<()>, Vec<Value>) {
    attempt_session_turn_with(owner, script, session, attachments, "hello", |_, _| {}).await
}

async fn attempt_session_turn_with(
    owner: &Arc<FakeOwner>,
    script: Value,
    session: Value,
    attachments: Value,
    text: &str,
    configure: impl FnOnce(&mut runtime::AgentCommand, &mut TurnGrant),
) -> (io::Result<()>, Vec<Value>) {
    let root = tempfile::tempdir().unwrap();
    let audit_path = root.path().join("audit.jsonl");
    let fixture = Fixture::new("session-thread")
        .with_script(&root.path().join("scenario.json"), script)
        .with_audit(&audit_path);
    let mut grant: TurnGrant = serde_json::from_value(json!({
        "attempt_id":"session-attempt", "thread_id":"session-thread", "run_id":"run", "turn_id":"turn",
        "cwd":fixture.cwd, "session":session,
        "instructions":"GUIDE-HEAD\n\nLAYER-BODY\n\nHANDOFF-LINE",
        "input":[{"role":"user","content":[{"type":"input_text","text":text}]}], "attachments":attachments,
    }))
    .unwrap();
    let mut command = fixture.command();
    configure(&mut command, &mut grant);
    let (_keep, cancel) = oneshot::channel();
    let result = match runtime::turn(
        Arc::clone(owner),
        &command,
        grant,
        None,
        cancel,
        closed_inputs(),
    )
    .await
    {
        Ok(Some(session)) => session.shutdown().await.map(|_| ()),
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    // An agent that was never spawned audited nothing.
    let rows = if audit_path.exists() {
        audit(&audit_path)
    } else {
        Vec::new()
    };
    (result, rows)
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
            Update::Session { session, .. } => Some(session.clone()),
            _ => None,
        })
        .collect()
}

fn session_capabilities(owner: &FakeOwner) -> Vec<Value> {
    owner
        .updates
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, _, update)| match update {
            Update::Session { capabilities, .. } => {
                Some(serde_json::to_value(capabilities).unwrap())
            }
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
async fn session_report_carries_the_capabilities_its_initialize_advertised() {
    tokio::time::timeout(Duration::from_secs(20), async {
        for load in [true, false] {
            let (owner, _) = session_turn(
                session_script(json!({"loadSession":load})),
                json!({"mode":"fresh"}),
            )
            .await;
            assert_eq!(
                session_capabilities(&owner),
                [json!({"load_session": load})]
            );
        }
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
async fn startup_reports_the_step_before_any_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing-fixture-program");
        let os_code = std::fs::metadata(&missing)
            .unwrap_err()
            .raw_os_error()
            .unwrap();
        for (argv, extra, session, step, cause) in [
            (
                Some(vec![]),
                json!({}),
                json!({"mode":"fresh"}),
                AgentStartStep::Program,
                AgentStartCause::InvalidSetup,
            ),
            (
                Some(vec![missing.into_os_string()]),
                json!({}),
                json!({"mode":"fresh"}),
                AgentStartStep::Program,
                AgentStartCause::OsError {
                    code: Some(os_code),
                },
            ),
            (
                None,
                json!({"protocolVersion":2}),
                json!({"mode":"fresh"}),
                AgentStartStep::Handshake,
                AgentStartCause::UnsupportedVersion,
            ),
            (
                None,
                json!({"exitDuringInitialize":37}),
                json!({"mode":"fresh"}),
                AgentStartStep::Handshake,
                AgentStartCause::Exited(AgentStartExit::Code { code: 37 }),
            ),
            (
                None,
                json!({"emptyNewSession":true}),
                json!({"mode":"continue","id":"gone"}),
                AgentStartStep::NewSession,
                AgentStartCause::InvalidReply,
            ),
            (
                None,
                json!({"refuseInitialize":true}),
                json!({"mode":"fresh"}),
                AgentStartStep::Handshake,
                AgentStartCause::AgentError { code: -32603 },
            ),
        ] {
            let owner = Arc::new(FakeOwner::default());
            let (result, rows) = attempt_session_turn_with(
                &owner,
                session_script(extra),
                session,
                json!([]),
                "hello",
                |command, _| {
                    if let Some(argv) = argv {
                        command.argv = argv;
                    }
                },
            )
            .await;
            result.unwrap();
            assert!(audited(&rows, "prompt_text").is_empty());
            assert_eq!(
                *owner.failure_reasons.lock().unwrap(),
                [Some(FailureReason::StartFailed { step, cause })]
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn staged_prompt_is_reported_as_unsent_after_the_agent_exits() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let owner = Arc::new(FakeOwner {
            wait_for_retirement_on_bind: true,
            ..FakeOwner::default()
        });
        let (result, rows) = attempt_session_turn(
            &owner,
            session_script(json!({"exitAfterNew":37})),
            json!({"mode":"fresh"}),
            json!([]),
        )
        .await;
        result.unwrap();
        assert!(audited(&rows, "prompt_text").is_empty());
        assert_eq!(
            *owner.failure_reasons.lock().unwrap(),
            [Some(FailureReason::StartFailed {
                step: AgentStartStep::Prompt,
                cause: AgentStartCause::Exited(AgentStartExit::Code { code: 37 }),
            })]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn oversized_grant_settles_as_a_wholly_unsent_prompt() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let owner = Arc::new(FakeOwner::default());
        let text = "x".repeat(super::super::MAX_PROMPT_BYTES + 1);
        let (result, rows) = attempt_session_turn_with(
            &owner,
            session_script(json!({})),
            json!({"mode":"fresh"}),
            json!([]),
            &text,
            |_, _| {},
        )
        .await;
        result.unwrap();
        assert!(audited(&rows, "prompt_text").is_empty());
        assert_eq!(
            *owner.failure_reasons.lock().unwrap(),
            [Some(FailureReason::StartFailed {
                step: AgentStartStep::Prompt,
                cause: AgentStartCause::InvalidSetup,
            })],
        );
    })
    .await
    .unwrap();
}

fn assert_fixture_retirement_error(worker_error: &io::Error) {
    let root: &(dyn std::error::Error + 'static) = worker_error.get_ref().unwrap_or(worker_error);
    assert!(
        std::iter::successors(Some(root), |cause| cause.source()).any(|cause| {
            cause.downcast_ref::<CoreRefusal>().is_some_and(|refusal| {
                refusal.operation_id == "fixture-retirement"
                    && refusal.launch_id.as_deref() == Some("fixture:session-attempt")
            })
        })
    );
}

#[tokio::test]
async fn startup_failure_is_kept_when_process_retirement_fails() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let owner = Arc::new(FakeOwner {
            fail_retirement: true,
            ..FakeOwner::default()
        });
        let (result, rows) = attempt_session_turn(
            &owner,
            session_script(json!({"exitDuringInitialize":37})),
            json!({"mode":"fresh"}),
            json!([]),
        )
        .await;
        assert_fixture_retirement_error(&result.unwrap_err());
        assert_eq!(
            *owner.failure_reasons.lock().unwrap(),
            [Some(FailureReason::StartFailed {
                step: AgentStartStep::Handshake,
                cause: AgentStartCause::Exited(AgentStartExit::Code { code: 37 })
            })]
        );
        assert!(audited(&rows, "prompt_text").is_empty());
        assert_eq!(
            *owner.origins.lock().unwrap(),
            [(true, "session-attempt".into())]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn refused_fresh_selection_is_reported_when_retirement_fails() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let owner = Arc::new(FakeOwner {
            fail_retirement: true,
            ..FakeOwner::default()
        });
        let (result, rows) = attempt_session_turn_with(
            &owner,
            session_script(json!({"selectionWitness":true})),
            json!({"mode":"fresh"}),
            json!([]),
            "hello",
            |_, grant| grant.effort = Some("not-offered".into()),
        )
        .await;
        assert_fixture_retirement_error(&result.unwrap_err());
        assert_eq!(
            *owner.failure_reasons.lock().unwrap(),
            [Some(FailureReason::SelectionRefused {
                field: SelectionField::Effort,
                accepted: ["low", "high"]
                    .map(|value| AgentOption {
                        value: value.into(),
                        name: Some(value.into()),
                    })
                    .to_vec(),
            })],
        );
        assert!(audited(&rows, "prompt_text").is_empty());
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
            [Some(FailureReason::StartFailed {
                step: AgentStartStep::LoadSession,
                cause: AgentStartCause::AgentError { code: -32603 }
            })]
        );
        assert_eq!(
            *owner.finishes.lock().unwrap(),
            [("session-attempt".to_string(), Outcome::Failed)]
        );
    })
    .await
    .unwrap();
}

/// The `failure_reason` of each failed Finish, as the relay puts it on the wire (Core #726).
fn failure_wire(owner: &FakeOwner) -> Vec<Value> {
    owner
        .failure_reasons
        .lock()
        .unwrap()
        .iter()
        .map(|reason| serde_json::to_value(reason).unwrap())
        .collect()
}

#[tokio::test]
async fn unsupported_grant_input_finishes_failed_as_input_unsupported() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (owner, rows) = session_turn_with(
            session_script(json!({})),
            json!({"mode":"fresh"}),
            json!([{"kind":"image"}]),
        )
        .await;
        assert!(!rows.iter().any(|row| row["method"] == "session/prompt"));
        assert_eq!(failure_wire(&owner), [json!("input_unsupported")]);
        assert_eq!(
            *owner.finishes.lock().unwrap(),
            [("session-attempt".to_string(), Outcome::Failed)]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unfinished_stop_reason_finishes_failed_as_agent_stopped() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for stop_reason in ["max_tokens", "max_turn_requests", "refusal"] {
            let script = session_script(json!({"prompts":{"hello":[{"stop_reason":stop_reason}]}}));
            let (owner, _) = session_turn(script, json!({"mode":"fresh"})).await;
            assert_eq!(
                failure_wire(&owner),
                [json!({"agent_stopped":{"stop_reason":stop_reason}})]
            );
            assert_eq!(
                *owner.finishes.lock().unwrap(),
                [("session-attempt".to_string(), Outcome::Failed)]
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_agent_error_reply_finishes_failed_as_agent_error_with_its_code() {
    tokio::time::timeout(Duration::from_secs(10), async {
        // The fixture answers a prompt it has no script for with JSON-RPC -32602.
        let script = session_script(json!({"prompts":{"another":[]}}));
        let (owner, _) = session_turn(script, json!({"mode":"fresh"})).await;
        assert_eq!(
            failure_wire(&owner),
            [json!({"agent_error":{"code":-32602}})]
        );
        assert_eq!(
            *owner.finishes.lock().unwrap(),
            [("session-attempt".to_string(), Outcome::Failed)]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_rejected_usage_limit_finishes_failed_as_usage_limit_with_its_reset() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for (error, expected) in [
            (
                json!({"code":-32003,"data":{"resetsAt":"2030-01-01T00:00:00Z"}}),
                json!({"usage_limit":{"resets_at":1893456000}}),
            ),
            (
                json!({"code":-32603,"data":{"errorKind":"rate_limit","rateLimit":{"status":"rejected","resetsAt":1893456000}}}),
                json!({"usage_limit":{"resets_at":1893456000}}),
            ),
            (
                json!({"code":-32603,"data":{"errorKind":"rate_limit","rateLimit":{"status":"allowed_warning","resetsAt":1893456000}}}),
                json!({"agent_error":{"code":-32603}}),
            ),
        ] {
            let script = session_script(json!({"prompts":{"hello":[{"prompt_error":error}]}}));
            let (owner, _) = session_turn(script, json!({"mode":"fresh"})).await;
            assert_eq!(failure_wire(&owner), [expected]);
            assert_eq!(
                *owner.finishes.lock().unwrap(),
                [("session-attempt".to_string(), Outcome::Failed)]
            );
        }
    })
    .await
    .unwrap();
}

#[test]
fn only_the_agent_error_data_decides_a_usage_limit() {
    let reason = |error: serde_json::Value| FailureReason::from_agent_error(&error);
    let limit = |resets_at| Some(FailureReason::UsageLimit { resets_at });
    // The message text is never read.
    assert_eq!(
        reason(json!({"code":-32603,"message":"usage limit reached"})),
        Some(FailureReason::AgentError { code: -32603 })
    );
    // A bare -32003 claims nothing; the agent's own rate-limit data does, with no reset known.
    for bare in [json!({"code":-32003}), json!({"code":-32003,"data":{}})] {
        assert_eq!(
            reason(bare),
            Some(FailureReason::AgentError { code: -32003 })
        );
    }
    assert_eq!(
        reason(json!({"code":-32003,"data":{"rateLimit":{"status":"rejected"}}})),
        limit(None)
    );
    assert_eq!(
        reason(json!({"code":-32003,"data":{"resetsAt":"not a time"}})),
        limit(None)
    );
    // `data.resetsAt` wins over `data.rateLimit.resetsAt`.
    assert_eq!(
        reason(
            json!({"code":-32003,"data":{"resetsAt":"2030-01-01T00:00:00Z","rateLimit":{"resetsAt":5}}})
        ),
        limit(Some(1_893_456_000))
    );
    assert_eq!(
        reason(json!({"code":-32003,"data":{"rateLimit":{"resetsAt":5}}})),
        limit(Some(5))
    );
    // -32603 is a limit only for a rejected rate limit.
    let rate = |status: &str| json!({"code":-32603,"data":{"errorKind":"rate_limit","rateLimit":{"status":status}}});
    assert_eq!(reason(rate("rejected")), limit(None));
    assert_eq!(
        reason(rate("allowed_warning")),
        Some(FailureReason::AgentError { code: -32603 })
    );
    assert_eq!(
        reason(
            json!({"code":-32603,"data":{"errorKind":"other","rateLimit":{"status":"rejected"}}})
        ),
        Some(FailureReason::AgentError { code: -32603 })
    );
    assert_eq!(reason(json!({"message":"no code"})), None);
}

#[tokio::test]
async fn a_completed_prompt_sends_no_failure_reason() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (owner, _) = session_turn(session_script(json!({})), json!({"mode":"fresh"})).await;
        assert!(failure_wire(&owner).is_empty());
        assert_eq!(
            *owner.finishes.lock().unwrap(),
            [("session-attempt".to_string(), Outcome::Completed)]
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
        capabilities: SessionCapabilities {
            load_session: true,
            mid_turn_input: false,
        },
    };
    assert_eq!(
        serde_json::to_value(&update).unwrap(),
        json!({"kind":"session","session":{"start":"handoff","id":"new","cause":"not_found"},
            "capabilities":{"load_session":true}})
    );
    let update = Update::Session {
        session: SessionStart::Handoff {
            id: "new".into(),
            cause: None,
        },
        capabilities: SessionCapabilities {
            load_session: false,
            mid_turn_input: false,
        },
    };
    assert_eq!(
        serde_json::to_value(&update).unwrap(),
        json!({"kind":"session","session":{"start":"handoff","id":"new"},
            "capabilities":{"load_session":false}})
    );
    assert_eq!(
        serde_json::to_value(FailureReason::StartFailed {
            step: AgentStartStep::Handshake,
            cause: AgentStartCause::Exited(AgentStartExit::Signal { signal: 9 })
        })
        .unwrap(),
        json!({"start_failed":{"step":"handshake","cause":{"exited":{"signal":9}}}})
    );
}

// Core #713: agent-started Turns. Each test names the Services contract rule it covers.

fn chunk(text: &str) -> Value {
    json!({"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}})
}

fn task(id: &str, kind: &str) -> Value {
    json!({"update":{"sessionUpdate":"async_task_spawned","asyncTaskId":id,"taskType":kind}})
}

fn task_state(id: &str, state: &str) -> Value {
    json!({"update":{"sessionUpdate":"async_task_state_update","asyncTaskId":id,"state":state}})
}

/// The agent's own session state, as claude-agent-acp forwards it.
fn state(state: &str) -> Value {
    json!({"sdk_message":{"message":{"type":"system","subtype":"session_state_changed","state":state}}})
}

struct Wake {
    _root: tempfile::TempDir,
    audit: std::path::PathBuf,
    fixture: Fixture,
    owner: Arc<FakeOwner>,
}

impl Wake {
    fn new(script: Value) -> Self {
        let root = tempfile::tempdir().unwrap();
        let audit = root.path().join("audit.jsonl");
        let fixture = Fixture::new("wake-thread")
            .with_script(&root.path().join("scenario.json"), script)
            .with_audit(&audit);
        Self {
            _root: root,
            audit,
            fixture,
            owner: Arc::new(FakeOwner::default()),
        }
    }

    fn grant(&self, attempt: &str, prompt: Option<&str>) -> TurnGrant {
        let session = match self.session_id() {
            Some(id) => json!({"mode":"continue","id":id}),
            None => json!({"mode":"fresh"}),
        };
        let (input, trigger) = match prompt {
            Some(text) => (
                json!([{"content":[{"type":"input_text","text":text}]}]),
                "input",
            ),
            None => (json!([]), "agent"),
        };
        serde_json::from_value(json!({
            "attempt_id":attempt, "thread_id":"wake-thread", "run_id":"run", "turn_id":"turn",
            "cwd":self.fixture.cwd, "session":session, "instructions":null,
            "input":input, "attachments":[], "trigger":trigger,
        }))
        .unwrap()
    }

    fn session_id(&self) -> Option<String> {
        session_updates(&self.owner)
            .first()
            .map(|start| match start {
                SessionStart::Loaded { id }
                | SessionStart::Fresh { id }
                | SessionStart::Handoff { id, .. } => id.clone(),
            })
    }

    async fn turn(
        &self,
        grant: TurnGrant,
        session: Option<runtime::ThreadSession>,
        cancel: oneshot::Receiver<()>,
    ) -> Option<runtime::ThreadSession> {
        runtime::turn(
            Arc::clone(&self.owner),
            &self.fixture.command(),
            grant,
            session,
            cancel,
            closed_inputs(),
        )
        .await
        .unwrap()
    }

    async fn prompt(
        &self,
        attempt: &str,
        text: &str,
        session: Option<runtime::ThreadSession>,
    ) -> runtime::ThreadSession {
        let (_keep, cancel) = oneshot::channel();
        self.turn(self.grant(attempt, Some(text)), session, cancel)
            .await
            .expect("session kept")
    }

    /// Carries the cycle Core accepted as a Turn of its own.
    async fn woken(&self, mut session: runtime::ThreadSession) -> runtime::ThreadSession {
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::CycleStarted
        );
        let start = TurnStart::Started {
            run_id: "run".into(),
            turn_id: "wake".into(),
        };
        session.answer_cycle(&*self.owner, Ok(start)).await.unwrap();
        let (_keep, cancel) = oneshot::channel();
        self.turn(self.grant("wake", None), Some(session), cancel)
            .await
            .expect("session kept")
    }

    /// The next signal is the clear; Core is told and the session ends.
    async fn cleared(&self, mut session: runtime::ThreadSession) {
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::Background(false)
        );
        session.report_background(&*self.owner, false).await;
        assert_eq!(*self.owner.reports.lock().unwrap(), [false]);
        session.shutdown().await.unwrap();
    }

    fn texts(&self, attempt: &str) -> Vec<String> {
        self.owner
            .updates
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, id, _)| id == attempt)
            .filter_map(|(_, _, update)| match update {
                Update::Text { delta } => Some(delta.clone()),
                Update::Session { .. } => None,
                other => panic!("unexpected update {other:?}"),
            })
            .collect()
    }

    fn dispatched(&self, text: &str) -> bool {
        audit(&self.audit)
            .iter()
            .any(|row| row["prompt_text"] == text)
    }

    fn methods(&self, method: &str) -> usize {
        audit(&self.audit)
            .iter()
            .filter(|row| row["method"] == method)
            .count()
    }
}

/// Rules 1-5 (`started`) and 9: a task that ends in the final answer stays pending through
/// the agent's own cycle, which runs as a wake Turn without a prompt, until the idle after it.
#[tokio::test]
async fn wake_turn_maps_the_agent_cycle_without_a_prompt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(json!({
            "prompts":{"start":[task("bg-1", "shell"), task_state("bg-1", "completed"), chunk("started")]},
            "afterPrompt":{"start":[
                task("cycle-1", "turn"),
                {"permission":{"toolCall":{"toolCallId":"wake-tool","title":"Fixture"},
                    "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]}},
                chunk("woken"), task_state("cycle-1", "completed"), state("idle"),
            ]},
        }));
        let mut session = wake.prompt("prompted", "start", None).await;
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true]);
        assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::CycleStarted);
        let start = TurnStart::Started { run_id: "run".into(), turn_id: "wake".into() };
        assert_eq!(session.answer_cycle(&*wake.owner, Ok(start)).await.unwrap(), runtime::CycleOwner::Grant);
        let (_keep, cancel) = oneshot::channel();
        let kept = wake.turn(wake.grant("wake", None), Some(session), cancel).await;
        assert!(wake.owner.reports.lock().unwrap().is_empty());
        wake.cleared(kept.expect("completed wake keeps the session")).await;

        assert_eq!(*wake.owner.finishes.lock().unwrap(), [("prompted".into(), Outcome::Completed), ("wake".into(), Outcome::Completed)]);
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true]);
        // No session update, prompt or instructions for the wake Turn.
        assert_eq!(wake.texts("wake"), ["woken"]);
        assert_eq!(wake.methods("session/prompt"), 1);
        // The permission went to the Turn's owner path (denied without authority).
        assert_eq!(audited(&audit(&wake.audit), "after_permission"), [&json!("cancelled")]);
        // The launch origin is reused; no new origin for the wake Turn.
        assert_eq!(wake.owner.origins.lock().unwrap().iter().filter(|(issued, _)| *issued).count(), 1);
    })
    .await
    .unwrap();
}

/// Services #124: a task that ends inside the prompted Turn is told there, so no cycle
/// follows; the agent's idle after the reply clears it and the Run can complete.
#[tokio::test]
async fn a_task_told_inside_the_prompt_is_cleared_by_the_idle_after_it() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(json!({
            "prompts":{"start":[state("running"), task("bg-1", "shell"), task_state("bg-1", "completed"), chunk("handled")]},
            "afterPrompt":{"start":[state("idle")]},
        }));
        let session = wake.prompt("prompted", "start", None).await;
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true]);
        wake.cleared(session).await;
    })
    .await
    .unwrap();
}

/// A task that ends between Turns, after an idle, gets its cycle before the next idle. The
/// first idle drops only the finished task: the one still running keeps the Run live.
#[tokio::test]
async fn a_task_that_ends_after_an_idle_stays_until_its_cycle_is_over() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(json!({
            "prompts":{"start":[
                task("bg-1", "shell"), task("bg-2", "shell"), task_state("bg-1", "completed"), chunk("started"),
            ]},
            "afterPrompt":{"start":[
                state("idle"), task_state("bg-2", "completed"), state("running"), task("cycle-1", "turn"),
                chunk("woken"), task_state("cycle-1", "completed"), state("idle"),
            ]},
        }));
        let session = wake.prompt("prompted", "start", None).await;
        // No clear comes before the cycle.
        let session = wake.woken(session).await;
        assert_eq!(wake.texts("wake"), ["woken"]);
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true]);
        wake.cleared(session).await;
    })
    .await
    .unwrap();
}

/// An idle can lag past the start of the next prompt or cycle. It drops nothing there.
#[tokio::test]
async fn an_idle_during_an_open_prompt_or_cycle_drops_nothing() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(json!({
            "prompts":{"start":[
                task("bg-1", "shell"), task_state("bg-1", "completed"), state("idle"), chunk("started"),
            ]},
            "afterPrompt":{"start":[
                task("cycle-1", "turn"), state("idle"), task_state("cycle-1", "completed"), state("idle"),
            ]},
        }));
        let session = wake.prompt("prompted", "start", None).await;
        let session = wake.woken(session).await;
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true]);
        wake.cleared(session).await;
    })
    .await
    .unwrap();
}

/// Only this session's own idle counts.
#[tokio::test]
async fn another_forwarded_message_drops_nothing() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut other_session = state("idle");
        other_session["sdk_message"]["sessionId"] = json!("another-session");
        let mut other_kind = state("idle");
        other_kind["sdk_message"]["message"]["subtype"] = json!("status");
        let wake = Wake::new(json!({
            "prompts":{"start":[task("bg-1", "shell"), task_state("bg-1", "completed"), chunk("started")]},
            "afterPrompt":{"start":[
                other_session, other_kind, state("running"), state("requires_action"),
                task("cycle-1", "turn"), task_state("cycle-1", "completed"), state("idle"),
            ]},
        }));
        let session = wake.prompt("prompted", "start", None).await;
        // A drop would be reported before the cycle.
        let session = wake.woken(session).await;
        wake.cleared(session).await;
    })
    .await
    .unwrap();
}

/// Rule 4 and rule 5's refusals and other errors.
#[tokio::test]
async fn refused_or_failed_start_cancels_the_cycle() {
    tokio::time::timeout(Duration::from_secs(30), async {
        for answer in ["no_live_run", "stopping", "recovery_wait", "error"] {
            let wake = Wake::new(json!({
                "prompts":{"start":[chunk("ok")], "again":[chunk("again")]},
                "afterPrompt":{"start":[
                    task("mon-1", "monitor"), task("sh-2", "shell"), task_state("sh-2", "completed"),
                    task("cycle-1", "turn"), task_state("cycle-1", "completed"),
                ]},
            }));
            let mut session = wake.prompt("prompted", "start", None).await;
            // Between Turns a change is reported once; a task end alone is not a change.
            assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::Background(true));
            session.report_background(&*wake.owner, true).await;
            assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::CycleStarted);
            let start = match answer {
                "error" => Err(io::Error::other("lost start reply")),
                reason => Ok(serde_json::from_value(json!({"kind":"refused","reason":reason})).unwrap()),
            };
            assert_eq!(session.answer_cycle(&*wake.owner, start).await.unwrap(), runtime::CycleOwner::Idle, "{answer}");
            let session = wake.prompt("again", "again", Some(session)).await;
            session.shutdown().await.unwrap();

            assert_eq!(wake.methods("session/cancel"), 1, "{answer}");
            assert_eq!(wake.texts("again"), ["again"], "{answer}");
            if answer == "error" {
                // The set is kept; the next finish carries the unfinished monitor.
                assert_eq!(*wake.owner.reports.lock().unwrap(), [true]);
                assert_eq!(*wake.owner.pending.lock().unwrap(), [false, true]);
            } else {
                assert_eq!(*wake.owner.reports.lock().unwrap(), [true, false], "{answer}");
                assert_eq!(*wake.owner.pending.lock().unwrap(), [false, false], "{answer}");
            }
        }
    })
    .await
    .unwrap();
}

/// A report counts as delivered only after Core answered with success (#105): after a
/// failure the next idle frame offers the same value again.
#[tokio::test]
async fn a_failed_background_report_is_offered_again_by_the_next_idle_frame() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let wake = Wake::new(json!({
            "prompts":{"start":[chunk("ok")]},
            "afterPrompt":{"start":[
                task("mon-1", "monitor"), task("mon-2", "monitor"), task("cycle-1", "turn"),
            ]},
        }));
        let mut session = wake.prompt("prompted", "start", None).await;
        wake.owner
            .fail_reports
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::Background(true)
        );
        session.report_background(&*wake.owner, true).await;
        // Not delivered: the next idle frame offers the same change.
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::Background(true)
        );
        wake.owner
            .fail_reports
            .store(false, std::sync::atomic::Ordering::SeqCst);
        session.report_background(&*wake.owner, true).await;
        // Delivered: the same value is not offered again.
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::CycleStarted
        );
        assert_eq!(*wake.owner.reports.lock().unwrap(), [true, true]);
        session.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

/// The Issue's own path (#105): `true` is acknowledged, Core refuses the cycle's Turn
/// (the handler drops its work), and the clear `false` is not answered. Core still holds
/// `true`, so the next idle frame offers `false` again.
#[tokio::test]
async fn a_failed_clear_after_a_refused_start_is_offered_again() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let wake = Wake::new(json!({
            "prompts":{"start":[chunk("ok")]},
            "afterPrompt":{"start":[
                task("mon-1", "monitor"), task("cycle-1", "turn"), task_state("cycle-1", "completed"),
            ]},
        }));
        let mut session = wake.prompt("prompted", "start", None).await;
        assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::Background(true));
        session.report_background(&*wake.owner, true).await;
        assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::CycleStarted);
        wake.owner.fail_reports.store(true, std::sync::atomic::Ordering::SeqCst);
        let refused = serde_json::from_value(json!({"kind":"refused","reason":"recovery_wait"})).unwrap();
        assert_eq!(
            session.answer_cycle(&*wake.owner, Ok(refused)).await.unwrap(),
            runtime::CycleOwner::Idle
        );
        assert_eq!(*wake.owner.reports.lock().unwrap(), [true, false]);
        // The clear was not acknowledged: the end frame of the cancelled cycle offers it again.
        assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::Background(false));
        wake.owner.fail_reports.store(false, std::sync::atomic::Ordering::SeqCst);
        session.report_background(&*wake.owner, false).await;
        assert_eq!(*wake.owner.reports.lock().unwrap(), [true, false, false]);
        session.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

/// Rule 5 `turn_active`: the cycle's frames belong to the prompted Turn, and the
/// idle after that Turn clears the finished task.
#[tokio::test]
async fn turn_active_cycle_belongs_to_the_prompted_turn() {
    tokio::time::timeout(Duration::from_secs(15), async {
        for stop in [false, true] {
            let next = if stop {
                vec![json!({"finish_usage":{"inputTokens":7,"outputTokens":3,"totalTokens":10}})]
            } else {
                vec![chunk("merged")]
            };
            let mut tail = vec![chunk("cycle tail")];
            if !stop {
                tail.extend([task_state("cycle-1", "completed"), state("idle")]);
            }
            let wake = Wake::new(json!({
                "savedSessionId":"fake-session-1",
                "prompts":{
                    "start":[task("bg-1", "shell"), chunk("started")],
                    "next":next,
                    "again":[chunk("again")],
                },
                "afterPrompt":{
                    "start":[task_state("bg-1", "completed"), task("cycle-1", "turn")],
                    "next":tail,
                },
            }));
            let mut session = wake.prompt("prompted", "start", None).await;
            assert_eq!(
                session.read_idle().await.unwrap(),
                runtime::IdleSignal::CycleStarted
            );
            let start = TurnStart::Refused {
                reason: StartRefusal::TurnActive,
            };
            assert_eq!(
                session.answer_cycle(&*wake.owner, Ok(start)).await.unwrap(),
                runtime::CycleOwner::Grant
            );
            if stop {
                let kept =
                    stop_at_cycle_append(&wake, wake.grant("stopped", Some("next")), session).await;
                assert_eq!(wake.texts("stopped"), ["cycle tail"]);
                let usage = *wake.owner.finish_usage.lock().unwrap().last().unwrap();
                assert_eq!(
                    serde_json::to_value(usage).unwrap(),
                    json!({"input_tokens":7,"output_tokens":3})
                );
                assert_eq!(wake.methods("session/cancel"), 1);
                let saved = wake.session_id().unwrap();
                wake.prompt("successor", "again", kept)
                    .await
                    .shutdown()
                    .await
                    .unwrap();
                assert_eq!(
                    audited(&audit(&wake.audit), "load_session"),
                    [&json!(saved)]
                );
                continue;
            }
            let session = wake.prompt("next", "next", Some(session)).await;
            assert!(wake.owner.reports.lock().unwrap().is_empty());
            wake.cleared(session).await;

            assert_eq!(wake.texts("next"), ["merged", "cycle tail"]);
            assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true]);
            assert_eq!(wake.methods("session/cancel"), 0);
        }
    })
    .await
    .unwrap();
}

/// Rules 6 and 7: an interrupted wake Turn cancels the cycle, finishes
/// cancelled with the work still pending, and keeps the process.
#[tokio::test]
async fn interrupted_wake_turn_keeps_pending_work_and_process() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(json!({
            "cycleEndsOnCancel":"cycle-1",
            "prompts":{"start":[task("bg-1", "shell"), chunk("started")], "again":[chunk("again")]},
            "afterPrompt":{"start":[task("cycle-1", "turn"), chunk("partial")]},
        }));
        let mut session = wake.prompt("prompted", "start", None).await;
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::CycleStarted
        );
        let start = TurnStart::Started {
            run_id: "run".into(),
            turn_id: "wake".into(),
        };
        session.answer_cycle(&*wake.owner, Ok(start)).await.unwrap();
        let (observed, append_in_flight) = oneshot::channel();
        let (release, receipt) = oneshot::channel();
        *wake.owner.held_append.lock().unwrap() = Some((observed, receipt));
        let (stop, cancel) = oneshot::channel();
        let drive = wake.turn(wake.grant("wake", None), Some(session), cancel);
        let interrupt = async {
            append_in_flight.await.unwrap();
            stop.send(()).unwrap();
            release.send(Ok(AppendReply::Accepted)).unwrap();
        };
        let (kept, ()) = tokio::join!(drive, interrupt);
        // The same process takes the next prompt; the queued cancel goes first.
        let session = wake.prompt("again", "again", kept).await;
        session.shutdown().await.unwrap();

        assert_eq!(wake.texts("wake"), ["partial"]);
        assert_eq!(
            *wake.owner.finishes.lock().unwrap(),
            [
                ("prompted".into(), Outcome::Completed),
                ("wake".into(), Outcome::Cancelled),
                ("again".into(), Outcome::Completed)
            ]
        );
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true, true]);
        assert_eq!(wake.methods("initialize"), 1);
        assert_eq!(wake.methods("session/cancel"), 1);
        assert_eq!(wake.methods("session/prompt"), 2);
    })
    .await
    .unwrap();
}

/// The cycle's end state sets the wake Turn's outcome: completed, failed, or
/// cancelled (a Stop or interrupt, never shown as a failure).
#[tokio::test]
async fn wake_turn_outcome_follows_the_cycle_end_state() {
    tokio::time::timeout(Duration::from_secs(30), async {
        for (state, outcome) in [
            ("completed", Outcome::Completed),
            ("failed", Outcome::Failed),
            ("cancelled", Outcome::Cancelled),
        ] {
            let wake = Wake::new(json!({
                "prompts":{"start":[task("bg-1", "shell"), chunk("started")]},
                "afterPrompt":{"start":[task("cycle-1", "turn"), chunk("woken"), task_state("cycle-1", state)]},
            }));
            let mut session = wake.prompt("prompted", "start", None).await;
            assert_eq!(session.read_idle().await.unwrap(), runtime::IdleSignal::CycleStarted);
            let start = TurnStart::Started { run_id: "run".into(), turn_id: "wake".into() };
            session.answer_cycle(&*wake.owner, Ok(start)).await.unwrap();
            let (_keep, cancel) = oneshot::channel();
            let kept = wake.turn(wake.grant("wake", None), Some(session), cancel).await;
            // The unfinished shell keeps the process whatever the outcome.
            kept.expect("pending work keeps the process").shutdown().await.unwrap();
            assert_eq!(wake.owner.finishes.lock().unwrap().last(), Some(&("wake".into(), outcome)), "{state}");
            assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true], "{state}");
            assert_eq!(wake.texts("wake"), ["woken"], "{state}");
            assert_eq!(wake.methods("session/cancel"), 0, "{state}");
        }
    })
    .await
    .unwrap();
}

fn handed_cycle_script() -> Value {
    json!({
        "auditSessions":true,
        "prompts":{"start":[task("bg-1", "shell"), chunk("started")], "again":[chunk("again")]},
        "afterPrompt":{"start":[task_state("bg-1", "completed"), task("cycle-1", "turn"), chunk("woken"), task_state("cycle-1", "completed")]},
    })
}

async fn hand_to_prompted_turn(wake: &Wake) -> runtime::ThreadSession {
    let mut session = wake.prompt("prompted", "start", None).await;
    assert_eq!(
        session.read_idle().await.unwrap(),
        runtime::IdleSignal::CycleStarted
    );
    let start = TurnStart::Refused {
        reason: StartRefusal::TurnActive,
    };
    assert_eq!(
        session.answer_cycle(&*wake.owner, Ok(start)).await.unwrap(),
        runtime::CycleOwner::Grant
    );
    session
}

/// A `turn_active` cycle whose Turn is refused before its prompt is sent runs
/// with no prompt in flight: rule 5 again, so it still appears as a wake Turn.
#[tokio::test]
async fn refused_turn_returns_its_handed_cycle_to_core() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(handed_cycle_script());
        let session = hand_to_prompted_turn(&wake).await;
        let mut refused = wake.grant("attached", Some("again"));
        refused.attachments.push(json!({"kind":"image"}));
        let (_keep, cancel) = oneshot::channel();
        let mut session = wake
            .turn(refused, Some(session), cancel)
            .await
            .expect("refusal keeps the session");
        assert_eq!(
            session.read_idle().await.unwrap(),
            runtime::IdleSignal::CycleStarted
        );
        let start = TurnStart::Started {
            run_id: "run".into(),
            turn_id: "wake".into(),
        };
        assert_eq!(
            session.answer_cycle(&*wake.owner, Ok(start)).await.unwrap(),
            runtime::CycleOwner::Grant
        );
        let (_keep, cancel) = oneshot::channel();
        let kept = wake
            .turn(wake.grant("wake", None), Some(session), cancel)
            .await;
        kept.expect("completed wake keeps the session")
            .shutdown()
            .await
            .unwrap();

        assert_eq!(
            *wake.owner.finishes.lock().unwrap(),
            [
                ("prompted".into(), Outcome::Completed),
                ("attached".into(), Outcome::Failed),
                ("wake".into(), Outcome::Completed),
            ]
        );
        assert_eq!(wake.texts("wake"), ["woken"]);
        assert_eq!(*wake.owner.pending.lock().unwrap(), [true, true, true]);
        assert_eq!(wake.methods("session/cancel"), 0);
        assert_eq!(wake.methods("session/prompt"), 1);
    })
    .await
    .unwrap();
}

/// Rule 6 for a `turn_active` cycle whose Turn is interrupted before its
/// prompt is sent: through Core's cancelled answer, or through the interrupt
/// signal with the Turn refused. The cycle is cancelled; the set is kept.
#[tokio::test]
async fn interrupted_turn_cancels_its_handed_cycle() {
    tokio::time::timeout(Duration::from_secs(30), async {
        for core_answer in [true, false] {
            let wake = Wake::new(handed_cycle_script());
            let session = hand_to_prompted_turn(&wake).await;
            let (stop, cancel) = oneshot::channel();
            let (observed, _seen) = oneshot::channel();
            let grant = if core_answer {
                let (release, receipt) = oneshot::channel();
                release
                    .send(Ok(AppendReply::Cancelled {
                        attempt_id: Some("interrupted".into()),
                    }))
                    .unwrap();
                *wake.owner.held_append.lock().unwrap() = Some((observed, receipt));
                wake.grant("interrupted", Some("again"))
            } else {
                stop.send(()).unwrap();
                let mut refused = wake.grant("interrupted", Some("again"));
                refused.attachments.push(json!({"kind":"image"}));
                refused
            };
            let session = wake
                .turn(grant, Some(session), cancel)
                .await
                .expect("pending work keeps the session");
            // The next grant drains the cancelled cycle before reserving its prompt.
            let session = wake.prompt("again", "again", Some(session)).await;
            session.shutdown().await.unwrap();

            assert_eq!(
                wake.methods("session/cancel"),
                1,
                "core answer {core_answer}"
            );
            assert_eq!(
                wake.owner.pending.lock().unwrap()[..2],
                [true, true],
                "core answer {core_answer}"
            );
            assert!(wake.owner.reports.lock().unwrap().is_empty());
            assert_eq!(wake.texts("again"), ["again"], "core answer {core_answer}");
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn selection_settles_after_the_handed_follow_up() {
    tokio::time::timeout(Duration::from_secs(15), async {
        for refused in [false, true] {
            let mut script = handed_cycle_script();
            script["refuseSelection"] = json!(refused);
            let wake = Wake::new(script);
            let session = hand_to_prompted_turn(&wake).await;
            let mut grant = wake.grant("next", Some("again"));
            grant.model = Some("fake-large".into());
            let (_keep, cancel) = oneshot::channel();
            let kept = wake.turn(grant, Some(session), cancel).await.unwrap();
            kept.shutdown().await.unwrap();
            let outcome = if refused {
                Outcome::Failed
            } else {
                Outcome::Completed
            };
            assert_eq!(
                wake.owner.finishes.lock().unwrap().last(),
                Some(&("next".into(), outcome))
            );
            assert_eq!(wake.methods("session/set_config_option"), 1);
            assert_eq!(wake.dispatched("again"), !refused);
            assert_eq!(
                wake.texts("next"),
                if refused {
                    vec!["woken"]
                } else {
                    vec!["woken", "again"]
                }
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn final_tool_append_arbitrates_core_without_reopening_the_exchange() {
    tokio::time::timeout(Duration::from_secs(15), async {
        for (stop, refused) in [(true, false), (false, true), (true, true)] {
            let wake = Wake::new(json!({
                "auditSessions":true, "refuseSelection":true, "toolBeforeSelectionRefusal":true,
                "prompts":{"start":[chunk("start")], "next":[{"update":{
                    "sessionUpdate":"tool_call", "toolCallId":"flush", "title":"Flush witness", "status":"pending"
                }}], "successor":[chunk("successor")]},
            }));
            let session = wake.prompt("adopt", "start", None).await;
            let mut grant = wake.grant("flush", Some("next"));
            grant.model = (!refused).then(|| "fake-large".into());
            let (observed, appending) = oneshot::channel();
            let (release, receipt) = oneshot::channel();
            *wake.owner.held_tool_append.lock().unwrap() = Some((observed, receipt));
            let (interrupt, cancel) = oneshot::channel();
            let drive = wake.turn(grant, Some(session), cancel);
            let arbitrate = async {
                appending.await.unwrap();
                let interrupt = if stop {
                    interrupt.send(()).unwrap();
                    None
                } else {
                    Some(interrupt)
                };
                let answer = if refused {
                    Err(io::Error::other(AppendRefused { code: "invalid_argument".into(), message: None }))
                } else {
                    Ok(AppendReply::Accepted)
                };
                release.send(answer).unwrap();
                interrupt
            };
            let (session, _interrupt) = tokio::join!(drive, arbitrate);
            let expected = if refused { Outcome::Failed } else { Outcome::Cancelled };
            assert_eq!(wake.owner.finishes.lock().unwrap().last(), Some(&("flush".into(), expected)));
            let successor = wake.prompt("successor", "successor", session).await;
            successor.shutdown().await.unwrap();
            assert_eq!(wake.methods("session/load"), usize::from(refused));
            assert_eq!(wake.dispatched("next"), refused);
        }
    }).await.unwrap();
}

#[tokio::test]
async fn a_cycle_that_starts_during_the_setter_belongs_to_its_turn() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake =
            Wake::new(json!({"cycleDuringSetter":true, "prompts":{"again":[chunk("again")]}}));
        let mut grant = wake.grant("next", Some("again"));
        grant.model = Some("fake-large".into());
        let (_keep, cancel) = oneshot::channel();
        wake.turn(grant, None, cancel)
            .await
            .unwrap()
            .shutdown()
            .await
            .unwrap();
        assert_eq!(wake.texts("next"), ["during setter", "again"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stop_while_reading_the_follow_up_sends_neither_setter_nor_prompt() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let wake = Wake::new(handed_cycle_script());
        let session = hand_to_prompted_turn(&wake).await;
        let mut grant = wake.grant("stopped", Some("must not send"));
        grant.model = Some("fake-large".into());
        let kept = stop_at_cycle_append(&wake, grant, session).await;
        let session = wake.prompt("again", "again", kept).await;
        session.shutdown().await.unwrap();
        assert_eq!(wake.methods("session/set_config_option"), 0);
        assert_eq!(wake.methods("session/cancel"), 1);
        assert!(!wake.dispatched("must not send"));
        assert_eq!(wake.texts("again"), ["again"]);
    })
    .await
    .unwrap();
}

async fn stop_at_cycle_append(
    wake: &Wake,
    grant: TurnGrant,
    session: runtime::ThreadSession,
) -> Option<runtime::ThreadSession> {
    let (observed, append_in_flight) = oneshot::channel();
    let (release, receipt) = oneshot::channel();
    *wake.owner.held_text_append.lock().unwrap() = Some((observed, receipt));
    let (stop, cancel) = oneshot::channel();
    let (kept, ()) = tokio::join!(wake.turn(grant, Some(session), cancel), async {
        append_in_flight.await.unwrap();
        stop.send(()).unwrap();
        release.send(Ok(AppendReply::Accepted)).unwrap();
    });
    assert_eq!(
        wake.owner.finishes.lock().unwrap().last(),
        Some(&("stopped".into(), Outcome::Cancelled))
    );
    kept
}

#[tokio::test]
async fn stop_after_the_setter_waits_for_both_boundaries_in_either_order() {
    tokio::time::timeout(Duration::from_secs(40), async {
        for (order, reused) in [
            (&["cycle", "reply"][..], true),
            (&["reply", "cycle"][..], true),
            (&["cycle"][..], false),
            (&["reply"][..], false),
        ] {
            let wake = Wake::new(json!({
                "auditSessions":true, "acceptFullModel":true, "cycleDuringSetter":true, "setterBoundariesOnCancel":order,
                "savedSessionId":"fake-session-1",
                "prompts":{"start":[chunk("ready")], "again":[chunk("again")]},
            }));
            let session = wake.prompt("first", "start", None).await;
            let mut stopped = wake.grant("stopped", Some("must not send"));
            stopped.model = Some("fake-full".into());
            let kept = stop_at_cycle_append(&wake, stopped, session).await;
            let mut next = wake.grant("next", Some("again"));
            if reused {
                next.model = Some("fake-full".into());
            }
            let (_keep, cancel) = oneshot::channel();
            wake.turn(next, kept, cancel)
                .await
                .unwrap()
                .shutdown()
                .await
                .unwrap();
            assert_eq!(wake.methods("session/load"), if reused { 0 } else { 1 });
            assert_eq!(wake.methods("session/set_config_option"), 1 + usize::from(reused));
            assert!(!wake.dispatched("must not send"));
            assert_eq!(wake.texts("stopped"), ["during setter"]);
            assert_eq!(wake.texts("next"), ["again"]);
        }
    })
    .await
    .unwrap();
}

#[test]
fn decodes_turn_trigger_and_start_answers() {
    let grant = |trigger: Option<&str>| {
        let mut value = json!({"attempt_id":"a", "thread_id":"t", "run_id":"r", "turn_id":"u", "cwd":"/fixture",
            "session":{"mode":"fresh"}, "instructions":null, "input":[], "attachments":[]});
        if let Some(trigger) = trigger {
            value["trigger"] = json!(trigger);
        }
        serde_json::from_value::<TurnGrant>(value).unwrap().trigger
    };
    assert_eq!(grant(Some("input")), Trigger::Input);
    assert_eq!(grant(Some("agent")), Trigger::Agent);
    assert_eq!(grant(None), Trigger::Input);
    assert_eq!(
        serde_json::from_value::<TurnStart>(json!({"kind":"started","run_id":"r","turn_id":"u"}))
            .unwrap(),
        TurnStart::Started {
            run_id: "r".into(),
            turn_id: "u".into()
        }
    );
    for (reason, expected) in [
        ("turn_active", StartRefusal::TurnActive),
        ("no_live_run", StartRefusal::NoLiveRun),
        ("stopping", StartRefusal::Stopping),
        ("recovery_wait", StartRefusal::RecoveryWait),
    ] {
        assert_eq!(
            serde_json::from_value::<TurnStart>(json!({"kind":"refused","reason":reason})).unwrap(),
            TurnStart::Refused { reason: expected }
        );
    }
    // An unknown reason is not guessed; it is the "any other error" path.
    assert!(
        serde_json::from_value::<TurnStart>(json!({"kind":"refused","reason":"later"})).is_err()
    );
}
