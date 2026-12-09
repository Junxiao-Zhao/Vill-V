use std::{collections::HashSet, path::Path};

use rusqlite::{params, Connection};

use crate::{
    db::{get_node, is_ancestor, nearest_ancestor_thread},
    error::VlvError,
    model::{AmendBy, NodeKind, NodeRecord},
    protocol::{format_resume_command, NextAction, WakeEntry},
};

fn ensure_actor_exists(conn: &Connection, actor: Option<&str>) -> Result<(), VlvError> {
    if let Some(actor) = actor {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM nodes WHERE id = ?1)",
            [actor],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(VlvError::not_found(format!("actor {actor} does not exist")));
        }
    }
    Ok(())
}

fn violation(actor: &str, node_id: &str) -> VlvError {
    VlvError::rule_rejected(
        "GUARDRAIL_VIOLATION",
        format!("actor {actor} cannot act on node {node_id}"),
    )
}

pub fn check_report(conn: &Connection, actor: Option<&str>, node_id: &str) -> Result<(), VlvError> {
    ensure_actor_exists(conn, actor)?;
    match actor {
        Some(actor) if actor != node_id => Err(violation(actor, node_id)),
        _ => Ok(()),
    }
}

pub use check_report as check_resume;

pub fn check_spawn(
    conn: &Connection,
    actor: Option<&str>,
    parent: &NodeRecord,
) -> Result<(), VlvError> {
    ensure_actor_exists(conn, actor)?;
    if let Some(actor) = actor {
        if actor != parent.id
            && !(parent.kind == NodeKind::Worker
                && nearest_ancestor_thread(conn, &parent.id)?.as_deref() == Some(actor))
        {
            return Err(violation(actor, &parent.id));
        }
    }
    Ok(())
}

pub fn check_cancel_or_retry(
    conn: &Connection,
    actor: Option<&str>,
    node_id: &str,
) -> Result<(), VlvError> {
    ensure_actor_exists(conn, actor)?;
    if let Some(actor) = actor {
        if actor != node_id && !is_ancestor(conn, actor, node_id)? {
            return Err(violation(actor, node_id));
        }
    }
    Ok(())
}

pub use check_cancel_or_retry as check_bind_or_event;
pub use check_cancel_or_retry as check_pick;

pub fn check_answer(conn: &Connection, actor: Option<&str>, run_id: &str) -> Result<(), VlvError> {
    let Some(actor) = actor else {
        return Ok(());
    };
    let node = get_node(conn, actor).map_err(|err| match err {
        VlvError::NotFound(_) => VlvError::not_found(format!("actor {actor} does not exist")),
        err => err,
    })?;
    if node.run_id != run_id || node.kind != NodeKind::Thread {
        return Err(VlvError::rule_rejected(
            "GUARDRAIL_VIOLATION",
            format!("actor {actor} must be a thread in run {run_id} to answer"),
        ));
    }
    Ok(())
}

pub fn check_release(
    conn: &Connection,
    actor: Option<&str>,
    node: &NodeRecord,
    has_needs_verify: bool,
) -> Result<(), VlvError> {
    if !has_needs_verify {
        return check_cancel_or_retry(conn, actor, &node.id);
    }
    ensure_actor_exists(conn, actor)?;
    if let Some(actor) = actor {
        if !(node.parent_id.is_none() && actor == node.id || is_ancestor(conn, actor, &node.id)?) {
            return Err(violation(actor, &node.id));
        }
    }
    Ok(())
}

pub fn check_amend(
    conn: &Connection,
    actor: Option<&str>,
    node: &NodeRecord,
    by: AmendBy,
) -> Result<(), VlvError> {
    match by {
        AmendBy::Human => check_cancel_or_retry(conn, actor, &node.id),
        AmendBy::Parent => {
            ensure_actor_exists(conn, actor)?;
            let parent_id = node.parent_id.as_deref().ok_or_else(|| {
                VlvError::rule_rejected(
                    "GUARDRAIL_VIOLATION",
                    format!("root node {} has no parent to amend its contract", node.id),
                )
            })?;
            if let Some(actor) = actor.filter(|actor| *actor != parent_id) {
                return Err(violation(actor, &node.id));
            }
            Ok(())
        }
    }
}

pub fn compute_wake_list(
    conn: &Connection,
    targets: &[(String, String)],
    now_ms: i64,
) -> Result<Vec<WakeEntry>, VlvError> {
    let mut seen = HashSet::new();
    let mut wake = Vec::new();
    let mut query = conn.prepare(
        "SELECT status IN ('done', 'cancelled'), handle,
                EXISTS(SELECT 1 FROM waiters WHERE node_id = n.id AND expires_at_ms > ?2)
         FROM nodes n WHERE n.id = ?1",
    )?;
    for (node_id, reason) in targets {
        if !seen.insert(node_id) {
            continue;
        }
        let (terminal, handle, waiting): (bool, _, bool) = query
            .query_row(params![node_id, now_ms], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        if !terminal {
            wake.push(WakeEntry {
                node_id: node_id.clone(),
                action: if waiting { "none" } else { "wake" }.into(),
                handle,
                reason: reason.clone(),
            });
        }
    }
    Ok(wake)
}

pub fn wake_to_next_actions(wake: &[WakeEntry], state_dir: &Path) -> Vec<NextAction> {
    wake.iter()
        .filter(|entry| entry.action == "wake")
        .map(|entry| NextAction {
            kind: "wake".into(),
            node_id: Some(entry.node_id.clone()),
            target_thread_id: None,
            handle: entry.handle.clone(),
            reason: entry.reason.clone(),
            command: Some(format_resume_command(&entry.node_id, state_dir)),
        })
        .collect()
}
