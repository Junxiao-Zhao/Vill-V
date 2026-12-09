use std::{collections::HashSet, path::Path};

use rusqlite::{params, Connection, Transaction};
use serde_json::{json, Value};

use crate::{
    db::{self, SUBTREE_CTE},
    error::VlvError,
    guardrail,
    model::{
        AmendArgs, AmendBy, CancelArgs, Contract, EventArgs, GatherPolicy, NextArgs, NodeRecord,
        NodeStatus, PickArgs, ReportArgs, ReportPayload, ReportStatus, RetryArgs,
    },
    protocol::{format_resume_command, CommandOutput, NextAction},
};

use super::{output, read_json, validate_contract_and_warnings};

type VlvResult<T = CommandOutput> = Result<T, VlvError>;

struct NodeWrite<'a> {
    tx: &'a Transaction<'a>,
    node: NodeRecord,
    actor: Option<&'a str>,
    state_dir: &'a Path,
    now: String,
}

impl NodeWrite<'_> {
    fn event(&self, kind: &str, data: &Value) -> VlvResult<i64> {
        let (tx, node, actor, now) = (self.tx, &self.node, self.actor, &self.now);
        db::append_event(tx, &node.run_id, Some(&node.id), kind, actor, data, now)
    }

    fn wake(&self, mut result: CommandOutput, targets: &[(String, String)]) -> VlvResult {
        let wake = guardrail::compute_wake_list(self.tx, targets, db::now_epoch_ms())?;
        result.next_actions = guardrail::wake_to_next_actions(&wake, self.state_dir);
        result.data["wake"] = json!(wake);
        Ok(result)
    }

    fn wake_other(&self, id: Option<&str>, reason: String) -> Option<(String, String)> {
        Some((id.filter(|&id| Some(id) != self.actor)?.into(), reason))
    }
}

fn write_node(
    state_dir: &Path,
    actor: Option<&str>,
    id: &str,
    apply: impl FnOnce(NodeWrite<'_>) -> VlvResult,
) -> VlvResult {
    db::with_write_tx(&mut db::open_db_existing(state_dir)?, |tx| {
        apply(NodeWrite {
            tx,
            node: db::get_node(tx, id)?,
            actor,
            state_dir,
            now: db::now_rfc3339(),
        })
    })
}

fn invalid_status(node: &NodeRecord, rule: &str) -> VlvError {
    VlvError::rule_rejected("INVALID_STATUS", format!("node {} {rule}", node.id))
}

fn scan_nodes(conn: &Connection, root: Option<&str>) -> VlvResult<Vec<NodeRecord>> {
    let sql = format!(
        "{SUBTREE_CTE}
         SELECT n.* FROM nodes n WHERE n.id IN (SELECT id FROM subtree)
         OR (?1 IS NULL AND n.run_id IN (
            SELECT r.id FROM runs r JOIN nodes root ON root.id = r.root_node_id
            WHERE root.status NOT IN ('done', 'cancelled')
         )) ORDER BY n.id"
    );
    let nodes = db::query(conn, &sql, [root], db::node_from_row)?;
    if let Some(root) = root.filter(|_| nodes.is_empty()) {
        return Err(VlvError::not_found(format!("node {root} does not exist")));
    }
    Ok(nodes)
}

fn ready_action(
    node: &NodeRecord,
    owner: Option<String>,
    pending: bool,
    state_dir: &Path,
) -> NextAction {
    let (kind, reason) = if pending {
        ("confirm_or_dispatch", "pending node ready for confirmation")
    } else {
        ("resume_unblocked", "node has no remaining blockers")
    };
    NextAction {
        kind: kind.into(),
        node_id: Some(node.id.clone()),
        target_thread_id: owner,
        handle: node.handle.clone(),
        reason: reason.into(),
        command: Some(format_resume_command(&node.id, state_dir)),
    }
}

fn explain(conn: &Connection, node: &NodeRecord, blockers: db::NodeBlockers) -> VlvResult<Value> {
    let reasons = [
        (!blockers.unsatisfied_deps.is_empty()).then_some("dep_not_done"),
        (!blockers.open_blocking_asks.is_empty()).then_some("open_blocking_ask"),
        (node.status == NodeStatus::Blocked).then_some("node_blocked"),
        (node.status == NodeStatus::Failed).then_some("node_failed"),
    ];
    let reasons: Vec<_> = reasons.into_iter().flatten().collect();
    let mut seen = HashSet::from([node.id.clone()]);
    let mut remaining = blockers.unsatisfied_deps.clone();
    let mut chain = vec![json!({"node_id": node.id, "status": node.status, "blockers": blockers})];
    while let Some((id, status)) = remaining.pop() {
        if seen.insert(id.clone()) {
            let blockers = db::check_node_blockers(conn, &id)?;
            chain.push(json!({"node_id": id, "status": status, "blockers": blockers}));
            remaining.extend(blockers.unsatisfied_deps);
        }
    }
    Ok(json!({
        "node_id": node.id, "status": node.status, "reasons": reasons, "blocking_chain": chain,
    }))
}

pub fn cmd_next(state_dir: &Path, args: NextArgs) -> VlvResult {
    let mut conn = db::open_db_existing(state_dir)?;
    let snapshot = conn.transaction()?;
    let mut ready = Vec::new();
    let mut blocked = Vec::new();
    let mut result = output("next", Value::Null);
    for node in scan_nodes(&snapshot, args.node_id.as_deref())? {
        let pending = node.status == NodeStatus::Pending;
        let claimable = pending || node.status == NodeStatus::Blocked;
        if !(claimable || args.explain && node.status == NodeStatus::Failed) {
            continue;
        }
        let blockers = db::check_node_blockers(&snapshot, &node.id)?;
        if claimable && blockers.is_empty() {
            let owner = db::dispatch_owner_thread(&snapshot, &node.id)?;
            let relay_required = node.parent_id.is_some() && node.parent_id != owner;
            ready.push(json!({
                "node_id": node.id, "parent_id": node.parent_id, "kind": node.kind, "role": node.role,
                "goal": node.contract.goal, "handle": node.handle, "has_handle": node.handle.is_some(),
                "pending_confirmation": pending, "relay_required": relay_required, "relay_thread_id": owner,
                "ready_reason": if pending { "pending_claim" } else { "unblocked_resume" },
            }));
            let action = ready_action(&node, owner, pending, state_dir);
            result.next_actions.push(action);
        } else if args.explain {
            blocked.push(explain(&snapshot, &node, blockers)?);
        }
    }
    result.data = json!({"ready": ready});
    if args.explain {
        result.data["blocked_nodes"] = json!(blocked);
    }
    snapshot.commit()?;
    Ok(result)
}

pub fn cmd_event(state_dir: &Path, actor: Option<&str>, args: EventArgs) -> VlvResult {
    write_node(state_dir, actor, &args.node_id, |write| {
        let id = &write.node.id;
        guardrail::check_bind_or_event(write.tx, actor, id)?;
        let data = args.data.map_or(Value::Null, |raw| {
            serde_json::from_str(&raw).unwrap_or(Value::String(raw))
        });
        let seq = write.event(&args.event_type, &data)?;
        let data = json!({"seq": seq, "node_id": id, "event_type": args.event_type});
        Ok(output("event", data))
    })
}

fn picked_count(conn: &Connection, parent: &str) -> VlvResult<u32> {
    let sql = "SELECT COUNT(*) FROM nodes WHERE parent_id = ?1 AND picked = 1";
    Ok(conn.query_row(sql, [parent], |row| row.get(0))?)
}

fn check_gather(conn: &Connection, node: &NodeRecord) -> VlvResult<()> {
    let unfinished: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE parent_id = ?1 AND status NOT IN ('done', 'cancelled')
            AND (?2 = 'all' OR status IN ('pending', 'running', 'blocked')))",
        params![node.id, node.gather.to_db_string()], |r| r.get(0),
    )?;
    let satisfied = match node.gather {
        GatherPolicy::All => !unfinished,
        GatherPolicy::Pick(k) => {
            let count = picked_count(conn, &node.id)?;
            count >= k || (count > 0 && !unfinished)
        }
    };
    if !satisfied {
        let message = format!("node {} has not satisfied its gather policy", node.id);
        return Err(VlvError::rule_rejected("GATHER_UNSATISFIED", message));
    }
    Ok(())
}

pub fn cmd_report(state_dir: &Path, actor: Option<&str>, args: ReportArgs) -> VlvResult {
    let report: ReportPayload = match (args.file, args.status, args.summary) {
        (Some(path), None, None) => read_json(&path, "report")?,
        (None, Some(status), Some(summary)) => {
            if summary.trim().is_empty() {
                return Err(VlvError::usage("report summary must not be blank"));
            }
            ReportPayload {
                status,
                summary,
                outputs: Vec::new(),
                score: None,
                escalations: Vec::new(),
                followups: Vec::new(),
            }
        }
        _ => {
            return Err(VlvError::usage(
                "provide either --file <path|-> or both --status and --summary",
            ))
        }
    };
    write_node(state_dir, actor, &args.node_id, |write| {
        let (tx, node, status) = (write.tx, &write.node, report.status);
        guardrail::check_report(tx, actor, &node.id)?;
        if node.status != NodeStatus::Running {
            return Err(invalid_status(node, "must be running to report"));
        }
        if status == ReportStatus::Done {
            check_gather(tx, node)?;
        }
        db::set_node_status(tx, &node.id, status.into(), &write.now)?;
        let mut report = json!(report);
        let sql = "UPDATE nodes SET last_report_json = ?1 WHERE id = ?2";
        tx.execute(sql, params![report.to_string(), node.id])?;
        let reason = format!("child {} reported {}", node.id, status.as_str());
        let parent = write.wake_other(node.parent_id.as_deref(), reason);
        let mut targets: Vec<_> = parent.into_iter().collect();
        if status == ReportStatus::Done {
            let mut seen = HashSet::new();
            let mut unblocked_dispatch_targets = Vec::new();
            let sql = "SELECT d.node_id FROM node_deps d JOIN nodes n ON n.id = d.node_id
                       WHERE d.dep_node_id = ?1 AND n.status = 'pending' ORDER BY d.node_id";
            let mut stmt = tx.prepare(sql)?;
            for id in stmt.query_map([&node.id], |row| row.get::<_, String>(0))? {
                let id = id?;
                if !db::check_node_blockers(tx, &id)?.is_empty() {
                    continue;
                }
                if let Some(owner) = db::dispatch_owner_thread(tx, &id)? {
                    if seen.insert(owner.clone()) {
                        unblocked_dispatch_targets.push(owner.clone());
                        targets.push((owner, format!("downstream {id} unblocked")));
                    }
                }
            }
            report["unblocked_dispatch_targets"] = json!(unblocked_dispatch_targets);
        }
        let seq = write.event("node_reported", &report)?;
        let data = json!({"node_id": node.id, "status": status, "event_seq": seq});
        write.wake(output("report", data), &targets)
    })
}

pub fn cmd_retry(state_dir: &Path, actor: Option<&str>, args: RetryArgs) -> VlvResult {
    write_node(state_dir, actor, &args.node_id, |write| {
        let (tx, node) = (write.tx, &write.node);
        guardrail::check_cancel_or_retry(tx, actor, &node.id)?;
        if node.status != NodeStatus::Failed {
            return Err(invalid_status(node, "must be failed to retry"));
        }
        db::set_node_status(tx, &node.id, NodeStatus::Pending, &write.now)?;
        let seq = write.event("node_retried", &json!({"reason": args.reason}))?;
        let owner = db::dispatch_owner_thread(tx, &node.id)?;
        let target = write.wake_other(owner.as_deref(), format!("node {} retried", node.id));
        let data = json!({"node_id": node.id, "status": NodeStatus::Pending, "event_seq": seq});
        let mut result = write.wake(output("retry", data), target.as_slice())?;
        if db::check_node_blockers(tx, &node.id)?.is_empty() {
            let action = ready_action(node, owner, true, state_dir);
            result.next_actions.push(action);
        }
        Ok(result)
    })
}

pub fn cmd_pick(state_dir: &Path, actor: Option<&str>, args: PickArgs) -> VlvResult {
    write_node(state_dir, actor, &args.container_id, |write| {
        let (tx, container) = (write.tx, &write.node);
        let child = db::get_node(tx, &args.child_id)?;
        guardrail::check_pick(tx, actor, &container.id)?;
        let reject = |rule| VlvError::rule_rejected("INVALID_PICK", rule);
        let GatherPolicy::Pick(k) = container.gather else {
            return Err(reject("container must have a pick gather policy"));
        };
        if child.parent_id.as_deref() != Some(&container.id) || child.status != NodeStatus::Done {
            return Err(reject("pick requires a done direct child of the container"));
        }
        let mut count = picked_count(tx, &container.id)?;
        if !child.picked {
            if container.status.is_terminal() || count >= k {
                return Err(reject("container must be active and below its pick target"));
            }
            tx.execute("UPDATE nodes SET picked = 1 WHERE id = ?1", [&child.id])?;
            write.event("child_picked", &json!({"child_id": child.id}))?;
            count += 1;
        }
        let data = json!({
            "container_id": container.id, "child_id": child.id,
            "picked_count": count, "target_k": k, "satisfied": count >= k,
        });
        Ok(output("pick", data))
    })
}

pub fn cmd_cancel(state_dir: &Path, actor: Option<&str>, args: CancelArgs) -> VlvResult {
    write_node(state_dir, actor, &args.node_id, |write| {
        let (tx, node) = (write.tx, &write.node);
        guardrail::check_cancel_or_retry(tx, actor, &node.id)?;
        let mut cancelled = Vec::new();
        let sql = "UPDATE asks SET status = 'cancelled' WHERE node_id = ?1 AND status = 'open'";
        for child in scan_nodes(tx, Some(&node.id))? {
            if child.status.is_terminal() {
                continue;
            }
            db::set_node_status(tx, &child.id, NodeStatus::Cancelled, &write.now)?;
            tx.execute(sql, [&child.id])?;
            cancelled.push(child.id);
        }
        if cancelled.is_empty() {
            let data = json!({"node_id": node.id, "cancelled_nodes": cancelled, "event_seq": null, "wake": []});
            return Ok(output("cancel", data));
        }
        let event = json!({"reason": args.reason, "cancelled_nodes": cancelled});
        let seq = write.event("node_cancelled", &event)?;
        let reason = format!("child {} cancelled", node.id);
        let target = write.wake_other(node.parent_id.as_deref(), reason);
        let data = json!({"node_id": node.id, "cancelled_nodes": cancelled, "event_seq": seq});
        write.wake(output("cancel", data), target.as_slice())
    })
}

pub fn cmd_amend(state_dir: &Path, actor: Option<&str>, args: AmendArgs) -> VlvResult {
    let contract: Contract = read_json(&args.contract, "contract")?;
    write_node(state_dir, actor, &args.node_id, |write| {
        let (tx, node, now) = (write.tx, &write.node, &write.now);
        guardrail::check_amend(tx, actor, node, args.by)?;
        if node.status.is_terminal() {
            return Err(invalid_status(node, "is terminal and cannot be amended"));
        }
        let run = db::get_run(tx, &node.run_id)?;
        let warnings = validate_contract_and_warnings(
            tx,
            Some(&node.run_id),
            Some(&node.id),
            node.parent_id.as_deref(),
            &node.workspace,
            &contract,
            &run.roles,
        )?;
        let version = node.contract_version + 1;
        let contract_json = json!(contract).to_string();
        tx.execute("UPDATE nodes SET contract_json = ?1, role = ?2, contract_version = ?3, updated_at = ?4 WHERE id = ?5",
            params![contract_json, contract.role, version, now, node.id])?;
        tx.execute("INSERT INTO contract_revisions (node_id, version, amended_by, actor_node_id, contract_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![node.id, version, args.by.as_str(), actor, contract_json, now])?;
        let event = json!({"contract_version": version, "amended_by": args.by});
        let seq = write.event("contract_amended", &event)?;

        let mut targets = Vec::new();
        if args.by == AmendBy::Human {
            targets.extend(write.wake_other(
                node.parent_id.as_deref(),
                format!("child {} contract amended", node.id),
            ));
        }
        if args.by == AmendBy::Parent || actor != Some(node.id.as_str()) {
            targets.push((node.id.clone(), "contract amended".into()));
        }
        let data = json!({"node_id": node.id, "contract_version": version, "event_seq": seq});
        let mut result = write.wake(output("amend", data), &targets)?;
        result.warnings = warnings;
        Ok(result)
    })
}
