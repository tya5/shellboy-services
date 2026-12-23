//! Services #101: held input joins the running prompt through `_session/steering`
//! only when the agent advertises it, and Core hears the join only after `injected`.
use super::tests::FakeOwner;
use super::*;
use crate::acp_client::{
    PermissionPolicy,
    tests::{Fixture, audit},
};
use serde_json::json;
use std::{future::pending, time::Duration};
use tokio::sync::{mpsc, oneshot};

fn held(id: &str, text: &str) -> HeldInput {
    HeldInput {
        message_id: id.into(),
        input: vec![json!({"role":"user","content":[{"type":"input_text","text":text}]})],
    }
}

fn steering_fixture(root: &std::path::Path, outcomes: &[&str], finish_after: usize) -> Fixture {
    Fixture::new("steer")
        .with_audit(&root.join("audit.jsonl"))
        .with_script(
            &root.join("scenario.json"),
            json!({
                "steering": {"outcomes": outcomes, "finishAfter": finish_after},
                "prompts": {"work": [{"quiet": true}]}
            }),
        )
}

/// Runs the "work" prompt while `batches` are offered one at a time, as the observer does,
/// and returns whether each joined.
async fn run_with(
    owner: &FakeOwner,
    agent: &mut Agent,
    batches: Vec<Vec<HeldInput>>,
) -> (Outcome, Vec<bool>) {
    let (offer, mut inputs) = mpsc::channel(1);
    let offering = async move {
        let mut joined = Vec::new();
        for messages in batches {
            let (settled, answer) = oneshot::channel();
            // As in the observer, a batch the prompt cannot receive (it already ended) did not join.
            let sent = offer.send(InputBatch { messages, settled }).await.is_ok();
            joined.push(sent && answer.await.unwrap_or(false));
        }
        joined
    };
    // The receiver ends with the prompt, so a batch offered after it is answered as not joined.
    let prompt = async move {
        run_prompt(
            owner,
            agent,
            "steer-attempt",
            "work".into(),
            &mut inputs,
            pending(),
        )
        .await
    };
    let (result, joined) = tokio::join!(prompt, offering);
    (result.unwrap().1, joined)
}

fn inputs(owner: FakeOwner) -> Vec<Update> {
    owner
        .updates
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|(_, _, update)| update)
        .filter(|update| matches!(update, Update::Input { .. } | Update::Text { .. }))
        .collect()
}

#[tokio::test]
async fn declares_mid_turn_input_only_when_the_agent_advertises_steering() {
    tokio::time::timeout(Duration::from_secs(10), async {
        for (steering, declared) in [(true, true), (false, false)] {
            let root = tempfile::tempdir().unwrap();
            let mut script = json!({"prompts": {}});
            if steering {
                script["steering"] = json!({"outcomes": []});
            }
            let fixture =
                Fixture::new("steer-caps").with_script(&root.path().join("scenario.json"), script);
            let agent = Agent::open(
                fixture.launch(),
                &fixture.cwd,
                None,
                PermissionPolicy::Ask,
                pending(),
            )
            .await
            .unwrap();
            assert_eq!(
                session_capabilities(&agent.handshake),
                SessionCapabilities {
                    load_session: true,
                    mid_turn_input: declared
                }
            );
            assert!(agent.shutdown().await.unwrap().status.success());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn acknowledges_a_steered_batch_only_after_injected_and_in_send_order() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let fixture = steering_fixture(root.path(), &["injected", "injected"], 2);
        let owner = FakeOwner::default();
        let mut agent = Agent::open(fixture.launch(), &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
        let (outcome, joined) = run_with(&owner, &mut agent, vec![
            vec![held("m1", "first"), held("m2", "second")],
            vec![held("m3", "third")],
        ]).await;
        assert!(agent.shutdown().await.unwrap().status.success());
        assert_eq!((outcome, joined), (Outcome::Completed, vec![true, true]));
        // Each ack follows its steer's `injected` and precedes what the agent wrote after taking it.
        assert_eq!(inputs(owner), [
            Update::Input { message_ids: vec!["m1".into(), "m2".into()] },
            Update::Text { delta: "took first\n\nsecond".into() },
            Update::Input { message_ids: vec!["m3".into()] },
            Update::Text { delta: "took third".into() },
        ]);
        let steers: Vec<_> = audit(&root.path().join("audit.jsonl")).into_iter().filter(|row| row.get("steer").is_some()).collect();
        assert_eq!(steers, [
            json!({"steer": "first\n\nsecond", "meta": {"steering": {"idleBehavior": "promptRequired"}}}),
            json!({"steer": "third", "meta": {"steering": {"idleBehavior": "promptRequired"}}}),
        ]);
    }).await.unwrap();
}

#[tokio::test]
async fn a_batch_that_does_not_join_is_never_acknowledged() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let image = || HeldInput { message_id: "m1".into(), input: vec![json!({"role":"user","content":[{"type":"input_image","image_url":"data:"}]})] };
        // A steer error, `promptRequired`, and input that is not text (never steered).
        for (outcomes, batch, steered) in [
            (["error"], vec![held("m1", "first")], true),
            (["promptRequired"], vec![held("m1", "first")], true),
            (["injected"], vec![image()], false),
        ] {
            let root = tempfile::tempdir().unwrap();
            // A prompt that is never steered ends on its own, after the declined batch.
            let fixture = Fixture::new("steer").with_audit(&root.path().join("audit.jsonl")).with_script(&root.path().join("scenario.json"), json!({
                "steering": {"outcomes": outcomes, "finishAfter": 1},
                "prompts": {"work": if steered { json!([{"quiet": true}]) } else { json!([]) }}
            }));
            let owner = FakeOwner::default();
            let mut agent = Agent::open(fixture.launch(), &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
            let (outcome, joined) = run_with(&owner, &mut agent, vec![batch]).await;
            assert!(agent.shutdown().await.unwrap().status.success());
            assert_eq!((outcome, joined), (Outcome::Completed, vec![false]), "{outcomes:?}");
            assert_eq!(inputs(owner), [], "{outcomes:?}");
            let steers = audit(&root.path().join("audit.jsonl")).into_iter().filter(|row| row.get("steer").is_some()).count();
            assert_eq!(steers, usize::from(steered), "{outcomes:?}");
        }
    }).await.unwrap();
}

#[tokio::test]
async fn a_refused_input_ack_leaves_the_messages_held_and_the_turn_going() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let fixture = steering_fixture(root.path(), &["injected"], 1);
        let owner = FakeOwner::default();
        owner
            .refuse_input
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut agent = Agent::open(
            fixture.launch(),
            &fixture.cwd,
            None,
            PermissionPolicy::Ask,
            pending(),
        )
        .await
        .unwrap();
        let (outcome, joined) = run_with(&owner, &mut agent, vec![vec![held("m1", "first")]]).await;
        assert!(agent.shutdown().await.unwrap().status.success());
        // Core's refusal is decision (b)'s failed steer: not joined, no failure, the agent keeps working.
        assert_eq!((outcome, joined), (Outcome::Completed, vec![false]));
        assert!(owner.failure_reasons.lock().unwrap().is_empty());
        assert_eq!(
            owner
                .finishes
                .lock()
                .unwrap()
                .iter()
                .map(|(_, outcome)| *outcome)
                .collect::<Vec<_>>(),
            [Outcome::Completed]
        );
        assert_eq!(
            inputs(owner),
            [
                Update::Input {
                    message_ids: vec!["m1".into()]
                },
                Update::Text {
                    delta: "took first".into()
                },
            ]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn stop_with_a_steer_outstanding_ends_as_a_clean_cancel() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        // The agent answers the steer only after the cancel, so the steer reply is the first
        // frame cancellation reads, ahead of the prompt's own `cancelled` reply.
        let fixture = Fixture::new("steer-stop")
            .with_audit(&root.path().join("audit.jsonl"))
            .with_script(
                &root.path().join("scenario.json"),
                json!({"steering": {"outcomes": ["injected"], "replyAfterCancel": true}, "prompts": {"work": [{"quiet": true}]}}),
            );
        let owner = FakeOwner::default();
        let mut agent = Agent::open(fixture.launch(), &fixture.cwd, None, PermissionPolicy::Ask, pending()).await.unwrap();
        let (offer, mut batches) = mpsc::channel(1);
        let (settled, answer) = oneshot::channel();
        let steered = root.path().join("audit.jsonl");
        // Stop arrives once the agent has taken the steer, which it has not answered.
        let stop = async {
            while !audit(&steered).iter().any(|row| row.get("steer").is_some()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        offer.send(InputBatch { messages: vec![held("m1", "first")], settled }).await.unwrap();
        let (_, outcome) = run_prompt(&owner, &mut agent, "steer-attempt", "work".into(), &mut batches, stop)
            .await
            .unwrap();
        assert!(agent.shutdown().await.unwrap().status.success());
        assert_eq!(outcome, Outcome::Cancelled);
        // The batch was never acknowledged: it stays held and the observer is told so.
        assert!(!answer.await.unwrap_or(false));
        assert!(owner.failure_reasons.lock().unwrap().is_empty());
        assert_eq!(inputs(owner), []);
    }).await.unwrap();
}
