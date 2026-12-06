//! One ACP session per Thread; the relay coordinator will own settlement and routing.

use super::{FinishReply, HandlerClient, Outcome, TurnGrant, refuse_turn, run_prompt};
use crate::acp_client::{Agent, Launch, PermissionPolicy};
use std::{ffi::OsString, io, path::PathBuf};
use tokio::sync::oneshot;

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
    pub async fn shutdown(self) -> io::Result<crate::acp_client::ChildExit> {
        self.agent.shutdown().await
    }
}

/// Takes exclusive ownership of the previous session until this grant settles.
/// An error does not establish containment cleanup or permit an uncertain retry.
pub async fn turn(
    owner: &impl HandlerClient,
    config: &AgentCommand,
    grant: TurnGrant,
    session: Option<ThreadSession>,
    mut cancel: oneshot::Receiver<()>,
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
        refuse_turn(owner, &grant.attempt_id).await?;
        return Ok(session);
    };
    let already_adopted = grant.backend_session.is_some();
    let mut session = match session {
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
            // Thread id is not a CLI origin. Do not forward owner endpoint or token.
            env.push(("SHELLBOY_THREAD_ID".into(), grant.thread_id.clone().into()));
            let agent = Agent::open(
                Launch::new(&config.argv, &env),
                &grant.cwd,
                grant.backend_session.as_deref(),
                PermissionPolicy::Ask,
                async {
                    let _ = (&mut cancel).await;
                },
            )
            .await;
            match agent {
                Ok(agent) => ThreadSession {
                    thread: grant.thread_id,
                    cwd: grant.cwd,
                    agent,
                },
                // Startup failure never certifies descendant cleanup. Retire this
                // handler rather than acknowledging and allowing overlap.
                Err(error) => return Err(error),
            }
        }
    };
    let result = run_prompt(
        owner,
        &mut session.agent,
        &grant.attempt_id,
        prompt,
        async {
            let _ = cancel.await;
        },
    )
    .await;
    match result {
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
            let _ = session.agent.shutdown().await;
            Err(error)
        }
    }
}

fn text_prompt(grant: &TurnGrant, first: bool) -> Option<String> {
    // Do not silently drop unsupported user input or options.
    if !grant.attachments.is_empty()
        || grant.model.as_ref().is_some_and(|model| !model.is_empty())
        || grant.effort.is_some()
        || grant.max_tokens.is_some()
    {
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
            let owner = FakeOwner::default();
            let grant = |id: &str, thread: &str, saved: Option<String>| {
                serde_json::from_value(json!({"attempt_id":id,"thread_id":thread,"run_id":"run","turn_id":"turn","cwd":fixture.cwd,"model":"","backend_session":saved,"input":[{"content":[{"type":"input_text","text":"identity"}]}],"attachments":[]})).unwrap()
            };
            let (_first_sender, first_cancel) = oneshot::channel();
            let first = turn(&owner, &config, grant("first", "A", None), None, first_cancel).await.unwrap().unwrap();
            let session_id = first.agent.session_id.clone();
            let (_next_sender, next_cancel) = oneshot::channel();
            let next = turn(&owner, &config, grant("next", "A", Some(session_id.clone())), Some(first), next_cancel).await.unwrap().unwrap();
            assert_eq!(next.agent.session_id, session_id);
            assert!(next.agent.shutdown().await.unwrap().status.success());
            let (_saved_sender, saved_cancel) = oneshot::channel();
            let loaded = turn(&owner, &config, grant("saved", "B", Some("saved-fixture-session".into())), None, saved_cancel).await.unwrap().unwrap();
            assert_eq!(loaded.agent.session_id, "saved-fixture-session");
            assert!(loaded.agent.shutdown().await.unwrap().status.success());
            let records = audit(&audit_path);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/new").count(), 1);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/load").count(), 1);
            let finishes = owner.finishes.into_inner().unwrap();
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
            let owner = FakeOwner::default();
            let (seen, in_flight) = oneshot::channel();
            let (release, receipt) = oneshot::channel();
            *owner.held_append.lock().unwrap() = Some((seen, receipt));
            let (stop, cancel) = oneshot::channel();
            let (first, ()) = tokio::join!(turn(&owner, &config, grant("first"), None, cancel), async {
                in_flight.await.unwrap();
                stop.send(()).unwrap();
                release.send(Ok(crate::acp_client::handler::AppendReply::Accepted)).unwrap();
            });
            let first = first.unwrap();
            assert!(first.is_none());
            assert!(audit(&path).last().is_some_and(|row| row["eof"] == true));
            let (_stop, cancel) = oneshot::channel();
            let second = turn(&owner, &config, grant("second"), first, cancel).await.unwrap().unwrap();
            assert!(second.shutdown().await.unwrap().status.success());
            let records = audit(&path);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/new").count(), 2);
            assert_eq!(records.iter().filter(|row| row["method"] == "session/load").count(), 0);
            let finishes = owner.finishes.into_inner().unwrap();
            assert_eq!(finishes.iter().map(|(_, outcome, _)| *outcome).collect::<Vec<_>>(), [Outcome::Cancelled, Outcome::Completed]);
        }).await.unwrap();
    }
}
