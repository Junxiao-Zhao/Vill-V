use rusqlite::Transaction;
use serde_json::json;

use crate::{
    db::{get_node, is_ancestor, own_open_asks},
    error::VlvError,
    model::{NodeRecord, NodeStatus, RunRecord},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WriteAction {
    SpawnChild,
    ResumeSelf,
    ReportDoneSelf,
    ReportFailedSelf,
    FailNode,
    RetryNode,
    CancelNode,
    AmendNode,
    AskSelf,
    Answer,
    NoteAdd,
}

impl WriteAction {
    fn command(self) -> &'static str {
        match self {
            Self::SpawnChild => "spawn",
            Self::ResumeSelf => "resume",
            Self::ReportDoneSelf => "report done",
            Self::ReportFailedSelf => "report failed",
            Self::FailNode => "fail",
            Self::RetryNode => "retry",
            Self::CancelNode => "cancel",
            Self::AmendNode => "amend",
            Self::AskSelf => "ask",
            Self::Answer => "answer",
            Self::NoteAdd => "note add",
        }
    }
}

pub fn authorize_write(
    tx: &Transaction<'_>,
    actor_opt: Option<&str>,
    attempt_opt: Option<u64>,
    target_run: &RunRecord,
    target_node: Option<&NodeRecord>,
    action: WriteAction,
) -> Result<NodeRecord, VlvError> {
    use NodeStatus::{Active, Failed, Pending};
    use WriteAction::*;

    let command = action.command();
    let target_id = target_node.map_or(target_run.root_node_id.as_str(), |node| node.id.as_str());
    let actor_id = actor_opt.ok_or_else(|| {
        VlvError::usage(
            format!("{command} requires --as <actor>; supply the acting node ID"),
            json!({"argument": "--as", "target_id": target_id}),
        )
    })?;
    let actor = get_node(tx, actor_id)?;
    if actor.run_id != target_run.id {
        return Err(VlvError::rule_rejected(
            "GUARDRAIL_VIOLATION",
            format!("actor {actor_id} belongs to run {}, target {target_id} belongs to run {}; use an actor from the target run", actor.run_id, target_run.id),
            json!({"actor_id": actor_id, "target_id": target_id, "actor_run_id": actor.run_id, "target_run_id": target_run.id}),
        ));
    }

    let is_root = actor_id == target_run.root_node_id;
    let self_target = actor_id == target_id;
    if action == FailNode && target_id == target_run.root_node_id {
        return Err(VlvError::rule_rejected(
            "GUARDRAIL_VIOLATION",
            format!(
                "cannot fail root {target_id}; root has no strict ancestor — use vlv report {target_id} --status failed --as {target_id} or vlv cancel {target_id} --as {target_id}"
            ),
            json!({"actor_id": actor_id, "target_id": target_id, "root_node_id": target_run.root_node_id, "reason": "root_cannot_be_failed"}),
        ));
    }
    let required_actor = match action {
        SpawnChild | ResumeSelf | ReportDoneSelf | ReportFailedSelf | AskSelf if !self_target => {
            Some("the target node itself")
        }
        RetryNode | CancelNode if target_id == target_run.root_node_id => {
            (!self_target).then_some("the root node itself")
        }
        FailNode | RetryNode | CancelNode if !is_ancestor(tx, actor_id, target_id)? => {
            Some("a strict ancestor of the target node")
        }
        AmendNode
            if !is_root
                && target_node.and_then(|node| node.parent_id.as_deref()) != Some(actor_id) =>
        {
            Some("the direct parent or the root node")
        }
        Answer if !is_root => Some("the root node"),
        NoteAdd if !(self_target || is_root) => Some("the target node itself or the root node"),
        _ => None,
    };
    if let Some(required_actor) = required_actor {
        return Err(VlvError::rule_rejected(
            "GUARDRAIL_VIOLATION",
            format!(
                "actor {actor_id} cannot {command} for {target_id}; invoke it as {required_actor}"
            ),
            json!({"actor_id": actor_id, "target_id": target_id, "root_node_id": target_run.root_node_id}),
        ));
    }

    if action == ResumeSelf && is_root {
        return Err(VlvError::rule_rejected(
            "INVALID_STATUS",
            format!("root {actor_id} cannot be resumed; use vlv show to recover context or vlv retry if it failed"),
            json!({"node_id": actor_id, "current_status": actor.status, "reason": "root_cannot_resume"}),
        ));
    }
    let allowed = match action {
        ResumeSelf => &[Pending, Active][..],
        RetryNode | CancelNode if is_root && self_target => &[Active, Failed],
        _ => &[Active],
    };
    require_status(&actor, command, allowed)?;

    match attempt_opt {
        Some(expected) if expected != actor.attempt => {
            return Err(VlvError::conflict(
                format!("attempt mismatch on {actor_id}: expected {expected}, current is {}; stop this turn because the claim has changed", actor.attempt),
                json!({"node_id": actor_id, "expected_attempt": expected, "current_attempt": actor.attempt}),
            ));
        }
        None if action == ResumeSelf => {
            return Err(VlvError::usage(
                format!("{command} as {actor_id} requires --attempt; use the expected attempt from the dispatch brief or vlv next"),
                json!({"node_id": actor_id, "argument": "--attempt"}),
            ));
        }
        None if !is_root => {
            return Err(VlvError::usage(
                format!("{command} as {actor_id} requires --attempt returned by your own successful vlv resume; do not copy it from vlv show or vlv next"),
                json!({"node_id": actor_id, "argument": "--attempt"}),
            ));
        }
        _ => {}
    }

    let check_asks = action == SpawnChild
        || (!is_root
            && !matches!(
                action,
                ResumeSelf | AskSelf | ReportDoneSelf | ReportFailedSelf | NoteAdd
            ));
    if check_asks {
        let open_ask_ids = own_open_asks(tx, actor_id)?;
        if !open_ask_ids.is_empty() {
            return Err(VlvError::rule_rejected(
                "NOT_READY",
                format!("cannot {command} while node {actor_id} has {} open ask(s) ({}); wait for the root node to answer or end this turn", open_ask_ids.len(), open_ask_ids.join(", ")),
                json!({"node_id": actor_id, "open_ask_ids": open_ask_ids}),
            ));
        }
    }
    Ok(actor)
}

pub(crate) fn require_status(
    node: &NodeRecord,
    command: &str,
    allowed: &[NodeStatus],
) -> Result<(), VlvError> {
    if !allowed.contains(&node.status) {
        let statuses = allowed
            .iter()
            .map(|status| status.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(VlvError::rule_rejected(
            "INVALID_STATUS",
            format!("cannot {command} on node {} while it is {}; choose a node in an allowed state ({statuses})", node.id, node.status.as_str()),
            json!({"node_id": node.id, "current_status": node.status, "allowed_statuses": allowed}),
        ));
    }
    Ok(())
}
