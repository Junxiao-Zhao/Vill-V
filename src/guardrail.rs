use std::path::Path;

use rusqlite::Transaction;
use serde_json::json;

use crate::{
    db::{get_node, is_ancestor, own_open_asks},
    error::{RuleCode, VlvError},
    model::{NodeRecord, NodeStatus, RunRecord},
    protocol::format_command,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WriteAction<'a> {
    SpawnChild,
    ResumeSelf,
    ReportDoneSelf,
    ReportFailedSelf,
    FailNode,
    RetryNode,
    CancelNode,
    AmendNode,
    AskSelf,
    Answer(&'a str),
    NoteAdd,
    ResourceSet,
    ResourceAcquire { model: bool },
    ResourceRelease,
    ResourceCooldown,
    ResourceRecover,
}

impl WriteAction<'_> {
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
            Self::Answer(_) => "answer",
            Self::NoteAdd => "note add",
            Self::ResourceSet => "resource set",
            Self::ResourceAcquire { .. } => "resource acquire",
            Self::ResourceRelease => "resource release",
            Self::ResourceCooldown => "resource cooldown",
            Self::ResourceRecover => "resource recover",
        }
    }
}

pub fn authorize_write(
    tx: &Transaction<'_>,
    state_dir: &Path,
    actor_opt: Option<&str>,
    attempt_opt: Option<u64>,
    target_run: &RunRecord,
    target_node: Option<&NodeRecord>,
    action: WriteAction<'_>,
) -> Result<NodeRecord, VlvError> {
    use NodeStatus::{Active, Failed, Pending};
    use WriteAction::*;

    let command = action.command();
    let root_id = &target_run.root_node_id;
    let target_id = target_node.map_or(root_id.as_str(), |node| node.id.as_str());
    let target_is_root = target_id == root_id;
    let parent_id = target_node.and_then(|node| node.parent_id.as_deref());
    let actor_id = actor_opt.ok_or_else(|| {
        let mut details = json!({"argument": "--as", "target_id": target_id});
        let required_id = match action {
            Answer(ask_id) => {
                details["root_node_id"] = json!(root_id);
                details["ask_id"] = json!(ask_id);
                root_id.as_str()
            }
            ResourceSet => {
                details["root_node_id"] = json!(root_id);
                root_id.as_str()
            }
            SpawnChild | ResumeSelf | ReportDoneSelf | ReportFailedSelf | AskSelf => target_id,
            RetryNode | CancelNode if target_is_root => target_id,
            _ => "<actor>",
        };
        VlvError::usage(
            format!("{command} requires --as {required_id}; supply the acting node ID"),
            details,
        )
    })?;
    let actor = get_node(tx, actor_id)?;

    let role = || match action {
        SpawnChild | ResumeSelf | ReportDoneSelf | ReportFailedSelf | AskSelf => {
            "the target node itself"
        }
        RetryNode | CancelNode if target_is_root => "the root node itself",
        FailNode | RetryNode | CancelNode => "a strict ancestor of the target node",
        AmendNode => "the direct parent or the root node",
        Answer(_) | ResourceSet => "the root node",
        NoteAdd => "the target node itself or the root node",
        ResourceAcquire { model: true } => "the holder node's direct parent or the root node",
        ResourceAcquire { model: false } | ResourceRelease => {
            "the holder node itself, its direct parent, or the root node"
        }
        ResourceCooldown | ResourceRecover => "any active node in the run",
    };
    let role_guidance = || match action {
        AmendNode => match parent_id {
            Some(parent_id) => format!("the direct parent {parent_id} or root node {root_id}"),
            None => format!("the root node {root_id}"),
        },
        Answer(_) | ResourceSet => format!("the root node {root_id}"),
        ResourceAcquire { model: false } | ResourceRelease => match parent_id {
            Some(parent_id) => {
                format!("{target_id}, its direct parent {parent_id}, or root node {root_id}")
            }
            None => format!("the root node {root_id}"),
        },
        _ => role().to_owned(),
    };
    let violation_details = || {
        let mut details = json!({"actor_id": actor_id, "target_id": target_id, "root_node_id": root_id, "required_actor": role()});
        match action {
            AmendNode => details["parent_id"] = json!(parent_id),
            Answer(ask_id) => details["ask_id"] = json!(ask_id),
            _ => {}
        }
        details
    };
    if actor.run_id != target_run.id {
        let mut details = violation_details();
        details["actor_run_id"] = json!(actor.run_id);
        details["target_run_id"] = json!(target_run.id);
        return Err(VlvError::rule_rejected(
            RuleCode::GuardrailViolation,
            format!("actor {actor_id} belongs to run {}, target {target_id} belongs to run {}; invoke it as {} from the target run", actor.run_id, target_run.id, role_guidance()),
            details,
        ));
    }

    let is_root = actor_id == root_id;
    let self_target = actor_id == target_id;
    let allowed_actor = match action {
        SpawnChild | ResumeSelf | ReportDoneSelf | ReportFailedSelf | AskSelf => self_target,
        RetryNode | CancelNode if target_is_root => self_target,
        FailNode if target_is_root || self_target => false,
        FailNode | RetryNode | CancelNode => is_ancestor(tx, actor_id, target_id)?,
        AmendNode => is_root || parent_id == Some(actor_id),
        Answer(_) | ResourceSet => is_root,
        NoteAdd => self_target || is_root,
        ResourceAcquire { model: true } => {
            !self_target && !target_is_root && (is_root || parent_id == Some(actor_id))
        }
        ResourceAcquire { model: false } | ResourceRelease => {
            self_target || is_root || parent_id == Some(actor_id)
        }
        ResourceCooldown | ResourceRecover => true,
    };
    if !allowed_actor {
        let mut details = violation_details();
        let show_target = format_command(state_dir, &format!("show {target_id}"));
        let message = if action == FailNode && target_is_root {
            details["reason"] = json!("root_cannot_be_failed");
            if self_target {
                if actor.status.is_terminal() {
                    format!(
                        "cannot fail root {target_id}; it is terminal ({}); inspect via {show_target}",
                        actor.status.as_str()
                    )
                } else if actor.status == Failed {
                    let retry_cmd =
                        format_command(state_dir, &format!("retry {target_id} --as {target_id}"));
                    format!("cannot fail root {target_id}; it is already failed. Inspect via {show_target} or use {retry_cmd} to retry")
                } else if let Some(expected) =
                    attempt_opt.filter(|expected| *expected != actor.attempt)
                {
                    format!("cannot fail root {target_id}; root has no strict ancestor, and --attempt {expected} does not match current attempt {}. Inspect via {show_target}", actor.attempt)
                } else {
                    let report_cmd = format_command(
                        state_dir,
                        &format!(
                            "report {target_id} --status failed --summary \"...\" --as {target_id}"
                        ),
                    );
                    let cancel_cmd =
                        format_command(state_dir, &format!("cancel {target_id} --as {target_id}"));
                    format!("cannot fail root {target_id}; root has no strict ancestor. Use {report_cmd}. Use {cancel_cmd} only to discard the entire run")
                }
            } else {
                format!("actor {actor_id} cannot fail root {target_id}; the fail command requires a strict ancestor")
            }
        } else if action == (ResourceAcquire { model: true }) && self_target {
            "resource acquire --role is only for acquiring a model for a child node; use --for <child_id>".into()
        } else if action == FailNode && self_target {
            if actor.status == Active {
                let report_cmd = format_command(
                    state_dir,
                    &format!("report {target_id} --status failed --summary \"...\" --attempt <attempt> --as {target_id}"),
                );
                format!("fail is for strict ancestors; to fail yourself, run {report_cmd}")
            } else if actor.status == Pending {
                format!("fail is for strict ancestors; node {target_id} is pending, so inspect via {show_target} or claim it via your dispatch brief before reporting failure")
            } else {
                format!(
                    "fail is for strict ancestors; node {target_id} is already {}; inspect via {show_target}",
                    actor.status.as_str()
                )
            }
        } else {
            format!(
                "actor {actor_id} cannot {command} for {target_id}; invoke it as {}",
                role_guidance()
            )
        };
        return Err(VlvError::rule_rejected(
            RuleCode::GuardrailViolation,
            message,
            details,
        ));
    }

    if action == ResumeSelf && is_root {
        let show_root = format_command(state_dir, &format!("show {actor_id}"));
        let guidance = match actor.status {
            Active => format!("use {show_root} to recover context"),
            Failed => {
                let retry_root =
                    format_command(state_dir, &format!("retry {actor_id} --as {actor_id}"));
                format!("use {retry_root} to retry or {show_root} to inspect it")
            }
            NodeStatus::Done | NodeStatus::Cancelled => {
                format!("it is terminal; use {show_root} to inspect it")
            }
            Pending => unreachable!("a root node cannot be pending"),
        };
        return Err(VlvError::rule_rejected(
            RuleCode::InvalidStatus,
            format!("root {actor_id} cannot be resumed; {guidance}"),
            json!({"node_id": actor_id, "current_status": actor.status, "reason": "root_cannot_resume"}),
        ));
    }
    let allowed = match action {
        ResumeSelf => &[Pending, Active][..],
        RetryNode | CancelNode if is_root && self_target => &[Active, Failed],
        _ => &[Active],
    };
    require_status(&actor, state_dir, command, allowed)?;

    match attempt_opt {
        Some(expected) if expected != actor.attempt => {
            return Err(VlvError::conflict(
                format!("attempt mismatch on {actor_id}: expected {expected}, current is {}; stop this turn because the claim has changed", actor.attempt),
                json!({"node_id": actor_id, "expected_attempt": expected, "current_attempt": actor.attempt}),
            ));
        }
        None if action == ResumeSelf => {
            return Err(VlvError::usage(
                format!("{command} as {actor_id} requires --attempt; use the expected attempt from your dispatch brief. If you lost it, end this turn for parent recovery"),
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
        || (matches!(action, ResourceAcquire { .. })
            && target_node.is_some_and(|node| node.status == Pending))
        || (!is_root
            && !matches!(
                action,
                ResumeSelf
                    | AskSelf
                    | ReportDoneSelf
                    | ReportFailedSelf
                    | NoteAdd
                    | ResourceRelease
                    | ResourceCooldown
                    | ResourceRecover
            ));
    if check_asks {
        let open_ask_ids = own_open_asks(tx, actor_id)?;
        if !open_ask_ids.is_empty() {
            let guidance = if is_root {
                root_open_asks_guidance(state_dir, &target_run.id, root_id)
            } else {
                "wait for the root node to answer or end this turn".into()
            };
            return Err(VlvError::rule_rejected(
                RuleCode::NotReady,
                format!(
                    "cannot {command} while node {actor_id} has {} open ask(s) ({}); {guidance}",
                    open_ask_ids.len(),
                    open_ask_ids.join(", ")
                ),
                json!({"node_id": actor_id, "open_ask_ids": open_ask_ids}),
            ));
        }
    }
    Ok(actor)
}

pub(crate) fn root_open_asks_guidance(state_dir: &Path, run_id: &str, root_id: &str) -> String {
    let tree_cmd = format_command(state_dir, &format!("tree --run {run_id}"));
    let answer_cmd = format_command(
        state_dir,
        &format!("answer <ask_id> --text \"...\" --as {root_id}"),
    );
    format!("inspect open asks via {tree_cmd} and record the human's answer with {answer_cmd}")
}

pub(crate) fn require_status(
    node: &NodeRecord,
    state_dir: &Path,
    command: &str,
    allowed: &[NodeStatus],
) -> Result<(), VlvError> {
    if !allowed.contains(&node.status) {
        let guidance = if node.status == NodeStatus::Pending && allowed == [NodeStatus::Active] {
            let resume_cmd = format_command(
                state_dir,
                &format!("resume {0} --attempt <expected> --as {0}", node.id),
            );
            format!("if you hold a dispatch brief for this attempt, claim it first via {resume_cmd} (otherwise end this turn for parent recovery)")
        } else if node.status.is_terminal() {
            "the node is terminal and immutable; do not retry".into()
        } else {
            let statuses = allowed
                .iter()
                .map(|status| status.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("allowed states: {statuses}")
        };
        return Err(VlvError::rule_rejected(
            RuleCode::InvalidStatus,
            format!(
                "cannot {command} on node {} while it is {}; {guidance}",
                node.id,
                node.status.as_str()
            ),
            json!({"node_id": node.id, "current_status": node.status, "allowed_statuses": allowed}),
        ));
    }
    Ok(())
}
