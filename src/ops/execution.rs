use std::path::Path;

use rusqlite::{params, Transaction};
use serde_json::{json, Value};

use super::{budget_exceeded, output, read_json, required_text, validate_dependency, warning};
use crate::{
    db,
    error::{RuleCode, VlvError},
    guardrail::{authorize_write, require_status, root_open_asks_guidance, WriteAction},
    model::{
        AmendArgs, CancelArgs, Contract, FailArgs, NodeRecord, NodeStatus, ReportArgs,
        ReportPayload, ReportStatus, RetryArgs,
    },
    protocol::{format_command, CommandOutput},
};

fn active_descendants(command: &str, node: &str, ids: &[String], guidance: &str) -> VlvError {
    VlvError::rule_rejected(
        RuleCode::ActiveDescendants,
        format!(
            "cannot {command} on node {node}: {} descendant(s) block it ({}); {guidance}",
            ids.len(),
            ids.join(", ")
        ),
        json!({"node_id": node, "active_descendants": ids}),
    )
}

fn report_payload(args: &ReportArgs) -> Result<ReportPayload, VlvError> {
    if let Some(path) = &args.file {
        return read_json(path, "report");
    }
    let (Some(status), Some(summary)) = (args.status, &args.summary) else {
        return Err(VlvError::usage(
            "provide a report with --file or supply both --status and --summary",
            json!({"arguments": ["--file", "--status", "--summary"]}),
        ));
    };
    required_text(summary, "--summary")?;
    Ok(ReportPayload {
        status,
        summary: summary.clone(),
        outputs: args.output.iter().cloned().map(Value::String).collect(),
        escalations: Vec::new(),
        followups: Vec::new(),
        score: None,
    })
}

fn check_contract_version(
    state_dir: &Path,
    node: &NodeRecord,
    expected: Option<u64>,
) -> Result<(), VlvError> {
    if let Some(expected) = expected {
        if expected != node.contract_version {
            let show_cmd = format_command(state_dir, &format!("show {}", node.id));
            return Err(VlvError::conflict(
                format!("contract version mismatch on {}: expected {expected}, current is {}; use {show_cmd} to read the updated contract and re-verify your work against it before reporting done", node.id, node.contract_version),
                json!({"node_id": node.id, "expected_contract_version": expected, "current_contract_version": node.contract_version}),
            ));
        }
    } else if node.parent_id.is_some() {
        return Err(VlvError::usage(
            format!("report done on {} requires --contract-version; use the version of the contract you fulfilled", node.id),
            json!({"node_id": node.id, "argument": "--contract-version"}),
        ));
    }
    Ok(())
}

pub fn cmd_report(
    state_dir: &Path,
    actor: Option<&str>,
    args: ReportArgs,
) -> Result<CommandOutput, VlvError> {
    let report = report_payload(&args)?;
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        let action = match report.status {
            ReportStatus::Done => WriteAction::ReportDoneSelf,
            ReportStatus::Failed => WriteAction::ReportFailedSelf,
        };
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            action,
        )?;
        let now = db::now_rfc3339();
        let cancelled_asks = match report.status {
            ReportStatus::Done => {
                check_contract_version(state_dir, &node, args.contract_version)?;
                let facts = db::subtree_completion_facts(tx, &node.id)?;
                if !facts.open_ask_ids.is_empty() {
                    let guidance = if actor.id == run.root_node_id {
                        root_open_asks_guidance(state_dir, &run.id, &run.root_node_id)
                    } else {
                        "wait for root to answer the open asks".into()
                    };
                    return Err(VlvError::rule_rejected(
                        RuleCode::NotReady,
                        format!("cannot report done on {}: {} open ask(s) in its subtree ({}); {guidance}", node.id, facts.open_ask_ids.len(), facts.open_ask_ids.join(", ")),
                        json!({"node_id": node.id, "open_ask_ids": facts.open_ask_ids}),
                    ));
                }
                if !facts.non_terminal_descendants.is_empty() {
                    return Err(active_descendants(
                        "report done",
                        &node.id,
                        &facts.non_terminal_descendants,
                        "finish or cancel every pending, active or failed descendant",
                    ));
                }
                Vec::new()
            }
            ReportStatus::Failed => {
                let facts = db::subtree_completion_facts(tx, &node.id)?;
                if !facts.pending_or_active_descendants.is_empty() {
                    return Err(active_descendants(
                        "report failed",
                        &node.id,
                        &facts.pending_or_active_descendants,
                        "wait for them to finish or have them cancelled first",
                    ));
                }
                let asks = db::own_open_asks(tx, &node.id)?;
                db::cancel_open_asks(tx, &asks)?;
                asks
            }
        };
        let status = NodeStatus::from(report.status);
        let release_reason = match report.status {
            ReportStatus::Done => "node_done",
            ReportStatus::Failed => "node_failed",
        };
        let released_leases = db::release_leases_for_nodes(
            tx,
            &run.id,
            std::slice::from_ref(&node.id),
            &actor.id,
            release_reason,
            &now,
        )?;
        tx.execute(
            "UPDATE nodes SET status = ?1, last_report_json = ?2,
                              last_report_attempt = attempt, updated_at = ?3 WHERE id = ?4",
            params![status.as_str(), json!(report).to_string(), now, node.id],
        )?;
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "node_reported",
            Some(&actor.id),
            &json!({"attempt": node.attempt, "contract_version": node.contract_version, "report": report,
                    "cancelled_asks": cancelled_asks}),
            &now,
        )?;
        Ok(output(
            "report",
            json!({"node_id": node.id, "status": status, "attempt": node.attempt,
            "last_report_attempt": node.attempt, "cancelled_asks": cancelled_asks,
            "released_leases": released_leases, "event_seq": event_seq}),
        ))
    })
}

fn cancel_nodes(tx: &Transaction<'_>, ids: &[String], now: &str) -> Result<(), VlvError> {
    tx.execute(
        "UPDATE nodes SET status = 'cancelled', updated_at = ?1
         WHERE id IN (SELECT value FROM json_each(?2))",
        params![now, json!(ids).to_string()],
    )?;
    Ok(())
}

pub fn cmd_fail(
    state_dir: &Path,
    actor: Option<&str>,
    args: FailArgs,
) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::FailNode,
        )?;
        require_status(
            &node,
            state_dir,
            "fail",
            &[NodeStatus::Pending, NodeStatus::Active],
        )?;
        if let Some(expected) = args
            .target_attempt
            .filter(|attempt| *attempt != node.attempt)
        {
            return Err(VlvError::conflict(
                format!("target attempt mismatch on {}: expected {expected}, current is {}; discard the stale failure callback", node.id, node.attempt),
                json!({"node_id": node.id, "expected_target_attempt": expected, "current_attempt": node.attempt}),
            ));
        }

        let facts = db::subtree_completion_facts(tx, &node.id)?;
        if !args.cascade && !facts.pending_or_active_descendants.is_empty() {
            let next_cmd = format_command(state_dir, &format!("next {} --explain", node.id));
            let show_cmd = format_command(state_dir, &format!("show {}", node.id));
            return Err(active_descendants(
                "fail",
                &node.id,
                &facts.pending_or_active_descendants,
                &format!("inspect via {next_cmd} or {show_cmd}; --cascade cancels all pending, active, or failed descendants and their open asks. Stop any live units first"),
            ));
        }

        let now = db::now_rfc3339();
        let (cancelled_descendants, cancelled_asks, affected_dependents) = if args.cascade {
            cancel_nodes(tx, &facts.non_terminal_descendants, &now)?;
            let affected = db::affected_dependents_of_cancelled(
                tx,
                &run.id,
                &facts.non_terminal_descendants,
                std::slice::from_ref(&node.id),
            )?;
            (facts.non_terminal_descendants, facts.open_ask_ids, affected)
        } else {
            (Vec::new(), db::own_open_asks(tx, &node.id)?, Vec::new())
        };
        db::update_node_status(tx, &node.id, NodeStatus::Failed, &now)?;
        db::cancel_open_asks(tx, &cancelled_asks)?;
        let mut release_ids = vec![node.id.clone()];
        release_ids.extend(cancelled_descendants.iter().cloned());
        let released_leases = db::release_leases_for_nodes(
            tx,
            &run.id,
            &release_ids,
            &actor.id,
            "node_failed",
            &now,
        )?;
        let mut data = json!({
            "node_id": node.id, "status": NodeStatus::Failed, "cancelled_descendants": cancelled_descendants,
            "cancelled_asks": cancelled_asks, "affected_dependents": affected_dependents,
            "released_leases": released_leases,
        });
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "node_failed",
            Some(&actor.id),
            &json!({"attempt": node.attempt, "reason": args.reason, "changes": data}),
            &now,
        )?;
        data["event_seq"] = json!(event_seq);
        Ok(output("fail", data))
    })
}

pub fn cmd_retry(
    state_dir: &Path,
    actor: Option<&str>,
    args: RetryArgs,
) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::RetryNode,
        )?;
        require_status(&node, state_dir, "retry", &[NodeStatus::Failed])?;
        let ancestors = db::ancestors_including_self(tx, &node.id)?;
        if let Some(ancestor) = ancestors
            .iter()
            .find(|a| a.id != node.id && a.status != NodeStatus::Active)
        {
            return Err(VlvError::rule_rejected(
                RuleCode::NotReady,
                format!("cannot retry {} while ancestor {} is {}; restore that ancestor to active first", node.id, ancestor.id, ancestor.status.as_str()),
                json!({"node_id": node.id, "ancestor_id": ancestor.id, "ancestor_status": ancestor.status}),
            ));
        }
        if let Some((max, source)) = ancestors
            .iter()
            .filter_map(|ancestor| {
                ancestor
                    .contract
                    .budget
                    .max_retries
                    .map(|max| (max, ancestor.id.as_str()))
            })
            .min_by_key(|(max, _)| *max)
            .filter(|(max, _)| node.retry_count >= *max)
        {
            return Err(budget_exceeded(
                &node.id,
                "max_retries",
                node.retry_count.into(),
                max.into(),
                source,
                if node.id == run.root_node_id {
                    "the root has exhausted its retry budget; cancel the root only to discard the run"
                } else if actor.id == run.root_node_id {
                    "amend the limiting budget or cancel the node"
                } else {
                    "have the limiting node's parent or root amend the budget, or cancel the node"
                },
            ));
        }

        db::check_mixed_cycle(tx, &run.id, &node.id).map_err(|mut error| {
            if let VlvError::RuleRejected {
                code: RuleCode::DependencyCycle,
                message,
                ..
            } = &mut error
            {
                let amend_cmd = format_command(
                    state_dir,
                    "amend <node> --drop-after <dep> --as <parent_or_root>",
                );
                message.push_str(&format!(
                    "; inspect details.dependency_edges and have the direct parent or root drop a cycle edge on a pending or failed node via {amend_cmd}"
                ));
            }
            error
        })?;
        let now = db::now_rfc3339();
        let (status, claimed_at) = if node.parent_id.is_some() {
            (NodeStatus::Pending, None)
        } else {
            (NodeStatus::Active, Some(now.as_str()))
        };
        let (attempt, retry_count): (u64, u32) = tx.query_row(
            "UPDATE nodes SET status = ?1, attempt = attempt + 1, retry_count = retry_count + 1,
                              claimed_at = ?2, updated_at = ?3 WHERE id = ?4 RETURNING attempt, retry_count",
            params![status.as_str(), claimed_at, now, node.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let released_leases = db::release_leases_for_nodes(
            tx,
            &run.id,
            std::slice::from_ref(&node.id),
            &actor.id,
            "node_retried",
            &now,
        )?;
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "node_retried",
            Some(&actor.id),
            &json!({"attempt": attempt, "retry_count": retry_count, "status": status, "reason": args.reason}),
            &now,
        )?;
        Ok(output(
            "retry",
            json!({"node_id": node.id, "status": status, "attempt": attempt,
            "retry_count": retry_count, "released_leases": released_leases, "event_seq": event_seq}),
        ))
    })
}

pub fn cmd_cancel(
    state_dir: &Path,
    actor: Option<&str>,
    args: CancelArgs,
) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::CancelNode,
        )?;
        require_status(
            &node,
            state_dir,
            "cancel",
            &[NodeStatus::Pending, NodeStatus::Active, NodeStatus::Failed],
        )?;
        let facts = db::subtree_completion_facts(tx, &node.id)?;
        let now = db::now_rfc3339();
        let mut cancelled_nodes = vec![node.id.clone()];
        cancelled_nodes.extend(facts.non_terminal_descendants);
        cancel_nodes(tx, &cancelled_nodes, &now)?;
        db::cancel_open_asks(tx, &facts.open_ask_ids)?;
        let released_leases = db::release_leases_for_nodes(
            tx,
            &run.id,
            &cancelled_nodes,
            &actor.id,
            "node_cancelled",
            &now,
        )?;
        let affected_dependents =
            db::affected_dependents_of_cancelled(tx, &run.id, &cancelled_nodes, &[])?;
        let mut data = json!({
            "node_id": node.id, "status": NodeStatus::Cancelled, "cancelled_nodes": cancelled_nodes,
            "cancelled_asks": facts.open_ask_ids, "affected_dependents": affected_dependents,
            "released_leases": released_leases,
        });
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "node_cancelled",
            Some(&actor.id),
            &json!({"reason": args.reason, "changes": data}),
            &now,
        )?;
        data["event_seq"] = json!(event_seq);
        Ok(output("cancel", data))
    })
}

pub fn cmd_amend(
    state_dir: &Path,
    actor: Option<&str>,
    mut args: AmendArgs,
) -> Result<CommandOutput, VlvError> {
    let changes_deps = !(args.drop_after.is_empty() && args.add_after.is_empty());
    if args.contract.is_none() && !changes_deps {
        return Err(VlvError::usage(
            "amend needs at least one change; pass --contract, --drop-after, or --add-after",
            json!({"arguments": ["--contract", "--drop-after", "--add-after"]}),
        ));
    }
    let contract: Option<Contract> = args
        .contract
        .as_deref()
        .map(|path| read_json(path, "contract"))
        .transpose()?;
    args.drop_after.sort();
    args.drop_after.dedup();
    args.add_after.sort();
    args.add_after.dedup();

    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::AmendNode,
        )?;

        if changes_deps {
            require_status(
                &node,
                state_dir,
                "amend dependencies",
                &[NodeStatus::Pending, NodeStatus::Failed],
            )?;
        } else {
            require_status(
                &node,
                state_dir,
                "amend contract",
                &[NodeStatus::Pending, NodeStatus::Active, NodeStatus::Failed],
            )?;
        }

        if let Some(expected) = args.expected_contract_version {
            if expected != node.contract_version {
                let show_cmd = format_command(state_dir, &format!("show {}", node.id));
                return Err(VlvError::conflict(
                    format!(
                        "contract version mismatch on {}: expected {expected}, current is {}; inspect {show_cmd} and merge your changes against the current contract",
                        node.id, node.contract_version
                    ),
                    json!({"node_id": node.id, "expected_contract_version": expected, "current_contract_version": node.contract_version}),
                ));
            }
        }

        if let (Some(contract), Some(max)) = (&contract, run.max_depth) {
            if let Some(requested) = contract.budget.max_depth {
                let depth = u64::from(node.depth) + u64::from(requested);
                if depth > u64::from(max) {
                    return Err(budget_exceeded(&node.id, "max_depth", depth, max.into(), &run.root_node_id,
                        "set the relative depth so node depth plus max_depth fits within the immutable run max_depth ceiling"));
                }
            } else if node.id == run.root_node_id {
                return Err(VlvError::rule_rejected(
                    RuleCode::BudgetExceeded,
                    format!("root {} has an immutable run max_depth ceiling of {max}; set max_depth to {max} or less in the amended contract", node.id),
                    json!({"node_id": node.id, "limit": "max_depth", "current": null, "max": max,
                           "limit_source_node_id": run.root_node_id}),
                ));
            }
        }
        let mut warnings = Vec::new();
        for dep in &args.drop_after {
            let removed = tx.execute(
                "DELETE FROM node_deps WHERE node_id = ?1 AND depends_on_node_id = ?2",
                params![node.id, dep],
            )?;
            if removed == 0 {
                warnings.push(warning(
                    crate::protocol::WarningCode::DependencyNotFound,
                    format!("dependency {dep} is not attached to {}", node.id),
                ));
            }
        }
        for dep in &args.add_after {
            validate_dependency(tx, Some(&node.id), &run.id, dep)?;
            tx.execute(
                "INSERT OR IGNORE INTO node_deps VALUES (?1, ?2)",
                params![node.id, dep],
            )?;
        }
        if !args.add_after.is_empty() {
            db::check_mixed_cycle(tx, &run.id, &node.id)?;
        }

        let new_contract_json = contract.as_ref().map(|c| json!(c).to_string());
        let now = db::now_rfc3339();
        let (version, event_type) = if let Some(contract_json) = &new_contract_json {
            let version: u64 = tx.query_row(
                "UPDATE nodes SET contract_json = ?1, contract_version = contract_version + 1,
                                  updated_at = ?2 WHERE id = ?3 RETURNING contract_version",
                params![contract_json, now, node.id],
                |row| row.get(0),
            )?;
            (version, "contract_amended")
        } else {
            tx.execute(
                "UPDATE nodes SET updated_at = ?1 WHERE id = ?2",
                params![now, node.id],
            )?;
            (node.contract_version, "deps_amended")
        };
        let mut event = json!({"contract_version": version, "drop_after": args.drop_after, "add_after": args.add_after});
        if let Some(contract) = &contract {
            event["contract"] = json!(contract);
        }
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            event_type,
            Some(&actor.id),
            &event,
            &now,
        )?;
        let mut result = output(
            "amend",
            json!({"node_id": node.id, "status": node.status, "contract_version": version, "event_seq": event_seq}),
        );
        result.warnings = warnings;
        Ok(result)
    })
}
