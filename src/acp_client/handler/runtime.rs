//! One ACP session per Thread; the relay coordinator will own settlement and routing.

use super::{
    CoreRefusal, FailureReason, FinishReply, HandlerClient, Outcome, TurnGrant, drive_prompt,
    refuse_turn, refuse_turn_with_reason,
};
use crate::acp_client::{Agent, Launch, PermissionPolicy, SelectionRefused};
use std::{ffi::OsString, io, path::PathBuf, sync::Arc};
use tokio::sync::{Notify, oneshot};

pub struct AgentCommand {
    pub argv: Vec<OsString>,
    /// The caller supplies a deliberately selected environment, never credentials.
    pub env: Vec<(OsString, OsString)>,
}

pub struct ThreadSession {
    thread: String,
    cwd: PathBuf,
    agent: Agent,
}

impl ThreadSession {
    pub fn exited(&self) -> bool {
        self.agent.wire.exited()
    }
    pub async fn shutdown(self) -> io::Result<crate::acp_client::ChildExit> {
        self.agent.shutdown().await
    }
}

/// Takes exclusive ownership of the previous session until this grant settles.
/// An error does not establish containment cleanup or permit an uncertain retry.
pub async fn turn(
    owner: Arc<impl HandlerClient + Send + Sync + 'static>,
    config: &AgentCommand,
    grant: TurnGrant,
    session: Option<ThreadSession>,
    mut cancel: oneshot::Receiver<()>,
    exit_notice: Arc<Notify>,
) -> io::Result<Option<ThreadSession>> {
    let session = match session {
        Some(session)
            if session.thread == grant.thread_id
                && session.cwd == grant.cwd
                && grant.backend_session.as_deref() == Some(session.agent.session_id.as_str()) =>
        {
            Some(session)
        }
        Some(session) => {
            session.shutdown().await?;
            None
        }
        None => None,
    };
    let Some(prompt) = text_prompt(&grant, session.is_none() && grant.backend_session.is_none())
    else {
        refuse_turn(&*owner, &grant.attempt_id).await?;
        return Ok(session);
    };
    let already_adopted = grant.backend_session.is_some();
    let mut prior = session;
    loop {
        let reusing = prior.is_some();
        let mut session = match prior.take() {
            Some(session) => session,
            None => {
                let reserved = [
                    "SHELLBOY_AGENT_HANDLER_TOKEN",
                    "SHELLBOY_AGENT_CONNECTION",
                    "SHELLBOY_ORIGIN_TOKEN",
                    "SHELLBOY_EXECUTION_ID",
                    "SHELLBOY_THREAD_ID",
                    "SHELLBOY_RUN_ID",
                    "SHELLBOY_TURN_ID",
                    "SHELLBOY_DATA_DIR",
                    "SHELLBOY_SOCKET",
                    "SHELLBOY_INSTANCE_ID",
                ];
                let mut env: Vec<_> = config
                    .env
                    .iter()
                    .filter(|(key, _)| !reserved.iter().any(|name| key.eq_ignore_ascii_case(name)))
                    .cloned()
                    .collect();
                let (launch_id, origin) = match owner.issue_process(&grant).await {
                    Err(error)
                        if error
                            .get_ref()
                            .and_then(|error| error.downcast_ref::<CoreRefusal>())
                            .is_some_and(|refusal| !refusal.may_have_been_applied) =>
                    {
                        refuse_turn(&*owner, &grant.attempt_id).await?;
                        return Ok(None);
                    }
                    result => result?,
                };
                if origin.thread_id != grant.thread_id
                    || origin.run_id != grant.run_id
                    || origin.turn_id != grant.turn_id
                    || [&origin.instance_id, &origin.execution_id, &origin.token]
                        .iter()
                        .any(|value| value.is_empty())
                {
                    owner.retire_process(&launch_id).await?;
                    return Err(io::Error::other("Invalid ACP process origin scope"));
                }
                env.extend([
                    ("SHELLBOY_INSTANCE_ID".into(), origin.instance_id.into()),
                    ("SHELLBOY_THREAD_ID".into(), origin.thread_id.into()),
                    ("SHELLBOY_RUN_ID".into(), origin.run_id.into()),
                    ("SHELLBOY_TURN_ID".into(), origin.turn_id.into()),
                    ("SHELLBOY_EXECUTION_ID".into(), origin.execution_id.into()),
                    ("SHELLBOY_ORIGIN_TOKEN".into(), origin.token.into()),
                ]);
                env.extend(
                    config
                        .env
                        .iter()
                        .filter(|(key, _)| key.eq_ignore_ascii_case("SHELLBOY_DATA_DIR"))
                        .cloned(),
                );
                let exit_owner = Arc::clone(&owner);
                let exit_launch = launch_id.clone();
                let exit_notice = exit_notice.clone();
                let agent = Agent::open_with_exit(
                    Launch::new(&config.argv, &env),
                    &grant.cwd,
                    grant.backend_session.as_deref(),
                    PermissionPolicy::Ask,
                    async {
                        let _ = (&mut cancel).await;
                    },
                    async move {
                        let result = exit_owner.retire_process(&exit_launch).await;
                        exit_notice.notify_one();
                        result
                    },
                )
                .await;
                match agent {
                    Ok(agent) => ThreadSession {
                        thread: grant.thread_id.clone(),
                        cwd: grant.cwd.clone(),
                        agent,
                    },
                    Err(error) => {
                        match error
                            .get_ref()
                            .and_then(|cause| cause.downcast_ref::<super::super::StartupFailure>())
                        {
                            Some(failure) if failure.disposition.is_err() => return Err(error),
                            Some(_) => {}
                            None => owner.retire_process(&launch_id).await?,
                        }
                        refuse_turn(&*owner, &grant.attempt_id).await?;
                        return Ok(None);
                    }
                }
            }
        };
        let start = tokio::select! {
            biased;
            _ = &mut cancel => None,
            result = async {
                session.agent.hold_selected_prompt(prompt.clone(), grant.model.clone(), grant.effort.clone())?;
                session.agent.start_next().await
            } => Some(result),
        };
        match start {
            Some(Ok(true)) => {}
            // Only a transport closure can justify replacing an unprompted session.
            Some(Err(error))
                if reusing
                    && matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::WriteZero
                    ) =>
            {
                session.shutdown().await?;
                continue;
            }
            Some(Err(error))
                if error
                    .get_ref()
                    .is_some_and(|cause| cause.is::<SelectionRefused>()) =>
            {
                session.shutdown().await?;
                refuse_turn_with_reason(
                    &*owner,
                    &grant.attempt_id,
                    Some(FailureReason::SelectionRefused),
                )
                .await?;
                return Ok(None);
            }
            Some(Ok(false) | Err(_)) | None => {
                session.shutdown().await?;
                refuse_turn(&*owner, &grant.attempt_id).await?;
                return Ok(None);
            }
        }
        let result = drive_prompt(&*owner, &mut session.agent, &grant.attempt_id, async {
            let _ = (&mut cancel).await;
        })
        .await;
        if reusing
            && result
                .as_ref()
                .err()
                .and_then(io::Error::get_ref)
                .is_some_and(|error| error.is::<crate::acp_client::wire::UnsentPrompt>())
        {
            session.shutdown().await?;
            continue;
        }
        return match result {
            Ok((receipt, outcome))
                if already_adopted
                    || (receipt == FinishReply::Reported && outcome == Outcome::Completed) =>
            {
                Ok(Some(session))
            }
            Ok(_) => {
                session.shutdown().await?;
                Ok(None)
            }
            Err(error) => {
                session.shutdown().await?;
                if error.get_ref().is_some_and(|cause| {
                    cause.is::<super::MissingPromptTerminal>()
                        || cause.is::<crate::acp_client::wire::UnsentPrompt>()
                }) {
                    // No terminal result can adopt this session. Report once after retiring it.
                    refuse_turn(&*owner, &grant.attempt_id).await?;
                    Ok(None)
                } else {
                    Err(error)
                }
            }
        };
    }
}

fn text_prompt(grant: &TurnGrant, first: bool) -> Option<String> {
    // Do not silently drop unsupported user input or options.
    if !grant.attachments.is_empty() || grant.max_tokens.is_some() {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(head) = grant.instructions.as_ref().filter(|_| first) {
        parts.extend(head["preamble"].as_str());
        for key in ["extra", "components"] {
            if let Some(layers) = head[key].as_array() {
                parts.extend(layers.iter().filter_map(|layer| layer["body"].as_str()));
            }
        }
        parts.extend(head["local"].as_str());
    }
    for item in &grant.input {
        for block in item["content"].as_array()? {
            if !matches!(block["type"].as_str(), Some("input_text" | "text")) {
                return None;
            }
            parts.push(block["text"].as_str()?);
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp_client::{
        handler::tests::FakeOwner,
        tests::{Fixture, audit},
    };
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn starts_new_reuses_live_and_loads_only_a_saved_session() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let audit_path = root.path().join("audit");
            let fixture = Fixture::new("unused").with_audit(&audit_path);
            let launch = fixture.launch();
            let config = AgentCommand {
                argv: launch.argv.to_vec(),
                env: launch.env.iter().filter(|(key, _)| key != "SHELLBOY_THREAD_ID").cloned().collect(),
            };
            let owner = Arc::new(FakeOwner::default());
            let grant = |id: &str, thread: &str, saved: Option<String>| {
                serde_json::from_value(json!({"attempt_id":id,"thread_id":thread,"run_id":"run","turn_id":"turn","cwd":fixture.cwd,"model":"","backend_session":saved,"input":[{"content":[{"type":"input_text","text":"identity"}]}],"attachments":[]})).unwrap()
            };
            let (_first_sender, first_cancel) = oneshot::channel();
            let first = turn(owner.clone(), &config, grant("first", "A", None), None, first_cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            let session_id = first.agent.session_id.clone();
            let (_next_sender, next_cancel) = oneshot::channel();
            let next = turn(owner.clone(), &config, grant("next", "A", Some(session_id.clone())), Some(first), next_cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            assert_eq!(next.agent.session_id, session_id);
            assert!(next.shutdown().await.unwrap().status.success());
            let (_saved_sender, saved_cancel) = oneshot::channel();
            let loaded = turn(owner.clone(), &config, grant("saved", "B", Some("saved-fixture-session".into())), None, saved_cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            assert_eq!(loaded.agent.session_id, "saved-fixture-session");
            assert!(loaded.shutdown().await.unwrap().status.success());
            let records = audit(&audit_path);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/new").count(), 1);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/load").count(), 1);
            let finishes = owner.finishes.lock().unwrap();
            assert!(finishes.iter().all(|(_, outcome, _)| *outcome == Outcome::Completed));
        }).await.unwrap();
    }

    #[tokio::test]
    async fn reaps_unadopted_first_session_before_next_grant() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("audit");
            let fixture = Fixture::new("unused").with_audit(&path).with_script(&root.path().join("script.json"), json!({
                "prompts":{"first":[{"thread_identity":true},{"quiet":true}],"second":[{"thread_identity":true}]}
            }));
            let launch = fixture.launch();
            let config = AgentCommand { argv: launch.argv.to_vec(), env: launch.env.to_vec() };
            let grant = |attempt: &str| serde_json::from_value(json!({"attempt_id":attempt,"thread_id":"A","run_id":"run","turn_id":"turn","cwd":fixture.cwd,"input":[{"content":[{"type":"input_text","text":attempt}]}],"attachments":[]})).unwrap();
            let owner = Arc::new(FakeOwner::default());
            let (seen, in_flight) = oneshot::channel();
            let (release, receipt) = oneshot::channel();
            *owner.held_append.lock().unwrap() = Some((seen, receipt));
            let (stop, cancel) = oneshot::channel();
            let (first, ()) = tokio::join!(turn(owner.clone(), &config, grant("first"), None, cancel, Arc::new(Notify::new())), async {
                in_flight.await.unwrap();
                stop.send(()).unwrap();
                release.send(Ok(crate::acp_client::handler::AppendReply::Accepted)).unwrap();
            });
            let first = first.unwrap();
            assert!(first.is_none());
            assert!(audit(&path).last().is_some_and(|row| row["eof"] == true));
            let (_stop, cancel) = oneshot::channel();
            let second = turn(owner.clone(), &config, grant("second"), first, cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            assert!(second.shutdown().await.unwrap().status.success());
            let records = audit(&path);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/new").count(), 2);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/load").count(), 0);
            let finishes = owner.finishes.lock().unwrap();
            assert_eq!(finishes.iter().map(|(_, outcome, _)| *outcome).collect::<Vec<_>>(), [Outcome::Cancelled, Outcome::Completed]);
        }).await.unwrap();
    }
    #[tokio::test]
    async fn missing_terminal_fails_only_that_attempt_without_replay() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let audit_path = root.path().join("audit");
            let fixture = Fixture::new("unused").with_audit(&audit_path).with_script(
                &root.path().join("script.json"), json!({"prompts": {
                    "cut": [{"exit": true}], "live": [{"thread_identity": true}]
                }}));
            let config = AgentCommand { argv: fixture.launch().argv.to_vec(), env: fixture.launch().env.to_vec() };
            let owner = Arc::new(FakeOwner::default());
            let grant = |id: &str, thread: &str, text: &str| serde_json::from_value(json!({
                "attempt_id":id,"thread_id":thread,"run_id":"run","turn_id":"turn","cwd":fixture.cwd,
                "input":[{"content":[{"type":"input_text","text":text}]}],"attachments":[]
            })).unwrap();
            let (seen, active) = oneshot::channel();
            let (release, receipt) = oneshot::channel();
            *owner.held_append.lock().unwrap() = Some((seen, receipt));
            let (_live_stop, live_cancel) = oneshot::channel();
            let (_cut_stop, cut_cancel) = oneshot::channel();
            let (live, ()) = tokio::join!(
                turn(owner.clone(), &config, grant("saved", "B", "live"), None, live_cancel, Arc::new(Notify::new())),
                async {
                    active.await.unwrap();
                    let cut = turn(owner.clone(), &config, grant("cut", "A", "cut"), None, cut_cancel, Arc::new(Notify::new())).await.unwrap();
                    assert!(cut.is_none());
                    assert_eq!(&*owner.finishes.lock().unwrap(), &[("cut".into(), Outcome::Failed, None)]);
                    release.send(Ok(super::super::AppendReply::Accepted)).unwrap();
                }
            );
            live.unwrap().unwrap().shutdown().await.unwrap();
            assert_eq!(owner.finishes.lock().unwrap()[1].1, Outcome::Completed);
            assert_eq!(audit(&audit_path).iter().filter(|row| row["method"] == "session/prompt").count(), 2);
        }).await.unwrap();
    }
    #[tokio::test]
    async fn dead_session_replacement_without_load_refuses_only_its_own_grant() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("audit");
            let fixture = Fixture::new("unused").with_audit(&path).with_script(
                &root.path().join("script.json"), json!({"loadSession":false,"exitAfterPrompt":"prime",
                    "prompts":{"prime":[{"thread_identity":true}],"live":[{"thread_identity":true}]}}));
            let config = AgentCommand { argv: fixture.launch().argv.to_vec(), env: fixture.launch().env.to_vec() };
            let owner = Arc::new(FakeOwner::default());
            let grant = |attempt: &str, thread: &str, session: Option<&str>, text: &str| serde_json::from_value(json!({
                "attempt_id":attempt,"thread_id":thread,"run_id":"run","turn_id":"turn","cwd":fixture.cwd,
                "backend_session":session,"input":[{"content":[{"type":"input_text","text":text}]}],"attachments":[]
            })).unwrap();
            let notice = Arc::new(Notify::new());
            let (_stop, cancel) = oneshot::channel();
            let prior = turn(owner.clone(), &config, grant("prime", "B", None, "prime"), None, cancel, notice.clone()).await.unwrap().unwrap();
            notice.notified().await; // The child join and origin retirement have both run.
            let saved = owner.finishes.lock().unwrap()[0].2.clone().unwrap();
            assert_eq!(&*owner.origins.lock().unwrap(), &[(true, "prime".into()), (false, "prime".into())]);

            let (seen, active) = oneshot::channel();
            let (release, receipt) = oneshot::channel();
            *owner.held_append.lock().unwrap() = Some((seen, receipt));
            let (_live_stop, live_cancel) = oneshot::channel();
            let (_saved_stop, saved_cancel) = oneshot::channel();
            let (live, ()) = tokio::join!(
                turn(owner.clone(), &config, grant("live", "A", None, "live"), None, live_cancel, Arc::new(Notify::new())),
                async {
                    active.await.unwrap();
                    let prefix = audit(&path).len();
                    let refused = turn(owner.clone(), &config, grant("saved", "B", Some(&saved), "live"), Some(prior), saved_cancel, notice).await.unwrap();
                    assert!(refused.is_none());
                    let rows = audit(&path);
                    assert!(rows.iter().any(|row| row["exit_after_prompt"] == "prime"));
                    assert!(rows[prefix..].iter().any(|row| row["method"] == "initialize"));
                    assert!(!rows[prefix..].iter().any(|row| row["method"].as_str().is_some_and(|method| method.starts_with("session/"))));
                    assert_eq!(&*owner.origins.lock().unwrap(), &[(true, "prime".into()), (false, "prime".into()), (true, "live".into()), (true, "saved".into()), (false, "saved".into())]);
                    assert_eq!(owner.finishes.lock().unwrap()[1], ("saved".into(), Outcome::Failed, None));
                    release.send(Ok(super::super::AppendReply::Accepted)).unwrap();
                }
            );
            live.unwrap().unwrap().shutdown().await.unwrap();
            assert_eq!(owner.finishes.lock().unwrap()[2].1, Outcome::Completed);
        }).await.unwrap();
    }

    #[tokio::test]
    async fn applies_declared_model_restores_it_and_refuses_an_undeclared_one() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("audit");
            let fixture = Fixture::new("unused").with_audit(&path).with_script(&root.path().join("config.json"), json!({"prompts":{},"selectionWitness":true}));
            let config = AgentCommand { argv: fixture.launch().argv.to_vec(), env: fixture.launch().env.to_vec() };
            let owner = Arc::new(FakeOwner::default());
            let grant = |attempt: &str, session: Option<&str>, model: &str| serde_json::from_value(json!({
                "attempt_id":attempt,"thread_id":"A","run_id":"run","turn_id":"turn","cwd":fixture.cwd,"model":model,"effort": (model == "fake-large").then_some("high"),
                "backend_session":session,"input":[{"content":[{"type":"input_text","text":attempt}]}],"attachments":[]
            })).unwrap();
            let prompts = |path: &std::path::Path| audit(path).into_iter().filter_map(|row| {
                Some((row["prompt"].as_str()?.to_owned(), row["model"].as_str()?.to_owned(), row["effort"].as_str()?.to_owned()))
            }).collect::<Vec<_>>();
            let expected = |turn: &str, model: &str, effort: &str| (turn.to_owned(), model.to_owned(), effort.to_owned());
            let (_a, cancel) = oneshot::channel();
            let first = turn(owner.clone(), &config, grant("large", None, "fake-large"), None, cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            let session = first.agent.session_id.clone();
            let (_b, cancel) = oneshot::channel();
            let same = turn(owner.clone(), &config, grant("same", Some(&session), "fake-large"), Some(first), cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            let (_c, cancel) = oneshot::channel();
            let restored = turn(owner.clone(), &config, grant("default", Some(&session), ""), Some(same), cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
            let (_d, cancel) = oneshot::channel();
            let refused = turn(owner.clone(), &config, grant("unknown", Some(&session), "not-offered"), Some(restored), cancel, Arc::new(Notify::new())).await.unwrap();
            assert!(refused.is_none());
            let rows = audit(&path);
            assert_eq!(rows.iter().filter(|row| row["method"] == "session/load").count(), 0);
            assert_eq!(prompts(&path), [expected("large", "fake-large", "high"), expected("same", "fake-large", "high"), expected("default", "fake-small", "low")]);
            let outcomes: Vec<_> = owner.finishes.lock().unwrap().iter().map(|(_, outcome, _)| *outcome).collect();
            assert_eq!(outcomes, [Outcome::Completed, Outcome::Completed, Outcome::Completed, Outcome::Failed]);
            for (mode, next_model, succeeds) in [
                ("changeSelection", "fake-large", true),
                ("withdrawDefault", "", false),
            ] {
                let path = root.path().join(format!("{mode}.audit"));
                let fixture = Fixture::new("unused").with_audit(&path).with_script(
                    &root.path().join(format!("{mode}.json")),
                    json!({"prompts":{}, "selectionWitness":true, (mode):true}),
                );
                let config = AgentCommand { argv: fixture.launch().argv.to_vec(), env: fixture.launch().env.to_vec() };
                let owner = Arc::new(FakeOwner::default());
                let (_a, cancel) = oneshot::channel();
                let first = turn(owner.clone(), &config, grant("first", None, "fake-large"), None, cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
                let session = first.agent.session_id.clone();
                let (_b, cancel) = oneshot::channel();
                let result = turn(owner.clone(), &config, grant("next", Some(&session), next_model), Some(first), cancel, Arc::new(Notify::new())).await.unwrap();
                assert_eq!(result.is_some(), succeeds, "{mode}");
                let rows = audit(&path);
                let mut received = vec![expected("first", "fake-large", "high")];
                if succeeds { received.push(expected("next", "fake-large", "high")); }
                assert_eq!(prompts(&path), received, "{mode}");
                assert_eq!(rows.iter().filter(|row| row["method"] == "initialize").count(), 1, "{mode}");
            }
            for mode in ["refuseSelection", "substituteSelection", "invalidateModelOnEffort", "changeSelection"] {
                let path = root.path().join(format!("settlement-{mode}.audit"));
                let fixture = Fixture::new("unused").with_audit(&path).with_script(
                    &root.path().join(format!("settlement-{mode}.json")),
                    json!({"prompts":{}, "selectionWitness":true, (mode):true}),
                );
                let config = AgentCommand { argv: fixture.launch().argv.to_vec(), env: fixture.launch().env.to_vec() };
                let owner = Arc::new(FakeOwner::default());
                let (_a, cancel) = oneshot::channel();
                let first = turn(owner.clone(), &config, grant("first", None, "fake-small"), None, cancel, Arc::new(Notify::new())).await.unwrap().unwrap();
                let session = first.agent.session_id.clone();
                let (_b, cancel) = oneshot::channel();
                let result = turn(owner.clone(), &config, grant("requested", Some(&session), "fake-large"), Some(first), cancel, Arc::new(Notify::new())).await.unwrap();
                let rows = audit(&path);
                assert_eq!(rows.iter().filter(|row| row["method"] == "initialize").count(), 1, "{mode}");
                let mut received = vec![expected("first", "fake-small", "low")];
                let (outcome, reasons) = if mode == "refuseSelection" {
                    assert!(result.is_none());
                    (Outcome::Failed, vec![Some(FailureReason::SelectionRefused)])
                } else {
                    let result = result.unwrap();
                    let model = if mode == "changeSelection" { "fake-large" } else { "fake-small" };
                    received.push(expected("requested", model, "high"));
                    assert_eq!(crate::acp_client::select_option(&result.agent.config_options, "model").unwrap().current, "fake-small");
                    result.shutdown().await.unwrap();
                    (Outcome::Completed, vec![])
                };
                assert_eq!(prompts(&path), received, "{mode}");
                let finishes = owner.finishes.lock().unwrap();
                assert_eq!(finishes.len(), 2, "{mode}");
                assert_eq!((&*finishes[1].0, finishes[1].1), ("requested", outcome));
                assert_eq!(*owner.failure_reasons.lock().unwrap(), reasons);
            }

        }).await.unwrap();
    }
}
