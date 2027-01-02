use std::path::Path;

use rusqlite::params;
use serde_json::{json, Value};

use super::{
    budget_exceeded, output, read_json, read_json_object, required_text, validate_dependency,
    warning,
};
use crate::{
    db,
    error::{RuleCode, VlvError},
    guardrail::{authorize_write, WriteAction},
    model::{Contract, InitArgs, NodeRecord, NodeStatus, ResumeArgs, SpawnArgs},
    protocol::{format_brief, format_command, resolve_state_dir, CommandOutput},
};

fn init_contract(args: &InitArgs) -> Result<Contract, VlvError> {
    if let Some(goal) = &args.goal {
        required_text(goal, "--goal")?;
    }
    let mut contract = if let Some(path) = &args.contract {
        let mut raw: Value = read_json_object(path, "contract")?;
        if let (Some(fields), Some(goal)) = (raw.as_object_mut(), &args.goal) {
            fields.insert("goal".into(), json!(goal));
        }
        serde_json::from_value(raw)
            .map_err(|err| super::json_serde_error(path, "contract", &err))?
    } else {
        let goal = args.goal.as_deref().ok_or_else(|| {
            VlvError::usage(
                "init requires --goal or a contract with a goal",
                json!({"argument": "--goal"}),
            )
        })?;
        Contract {
            goal: goal.into(),
            scope: String::new(),
            acceptance: String::new(),
            budget: Default::default(),
            inputs: Vec::new(),
        }
    };

    let budget = &args.budget;
    contract.budget.max_depth = budget.max_depth.or(contract.budget.max_depth);
    contract.budget.max_children = budget.max_children.or(contract.budget.max_children);
    contract.budget.max_retries = budget.max_retries.or(contract.budget.max_retries);
    Ok(contract)
}

pub fn cmd_init(state_dir: &Path, args: InitArgs) -> Result<CommandOutput, VlvError> {
    let contract = init_contract(&args)?;
    let workspace = match &args.workspace {
        Some(path) => resolve_state_dir(path)?,
        None => std::env::current_dir()?,
    };
    let workspace = workspace.to_str().ok_or_else(|| {
        VlvError::usage(
            "--workspace requires a UTF-8 path; choose a directory with a UTF-8 name",
            json!({"argument": "--workspace"}),
        )
    })?;
    if let Some(notify) = &args.notify {
        required_text(notify, "--notify")?;
    }

    let mut conn = db::open_db_for_init(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        if !args.new_run {
            let candidate_roots = db::list_run_roots(tx, false, None)?;
            if !candidate_roots.is_empty() {
                let tree_cmd = format_command(state_dir, "tree");
                return Err(VlvError::rule_rejected(
                    RuleCode::ActiveRunExists,
                    format!(
                        "the state database already has an active run; use {tree_cmd} to recover it or pass --new-run to start another"
                    ),
                    json!({"candidate_roots": candidate_roots}),
                ));
            }
        }
        let run_id = db::next_id(tx, "run")?;
        let root_id = db::next_id(tx, "n")?;
        let now = db::now_rfc3339();
        tx.execute(
            "INSERT INTO runs(id, root_node_id, workspace, max_depth, notify_cmd, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                run_id,
                root_id,
                workspace,
                contract.budget.max_depth,
                args.notify,
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO nodes(id, run_id, depth, status, attempt, contract_json,
                               claimed_at, created_at, updated_at)
             VALUES (?1, ?2, 0, 'active', 1, ?3, ?4, ?4, ?4)",
            params![root_id, run_id, json!(contract).to_string(), now],
        )?;
        db::append_event(
            tx,
            &run_id,
            Some(&root_id),
            "run_initialized",
            None,
            &json!({"workspace": workspace, "contract_version": 1, "contract": contract}),
            &now,
        )?;
        Ok(output(
            "init",
            json!({"node_id": root_id, "run_id": run_id, "parent_id": null, "status": NodeStatus::Active, "attempt": 1, "contract_version": 1, "contract": contract}),
        ))
    })
}

fn spawn_output(
    state_dir: &Path,
    parent_id: &str,
    node: &NodeRecord,
    reused: bool,
) -> CommandOutput {
    let omit_brief = reused && node.status != NodeStatus::Pending;
    let mut result = output(
        "spawn",
        json!({
            "node_id": node.id, "run_id": node.run_id, "parent_id": parent_id, "status": node.status,
            "attempt": node.attempt, "contract_version": node.contract_version, "idempotent_reused": reused,
            "brief": if omit_brief { None } else { Some(format_brief(&node.id, &node.run_id, state_dir, node.attempt)) },
        }),
    );
    if omit_brief {
        let next_cmd = format_command(state_dir, &format!("next {parent_id}"));
        let show_cmd = format_command(state_dir, &format!("show {}", node.id));
        result.warnings.push(warning(
            crate::protocol::WarningCode::IdempotentReuseNonPending,
            format!(
                "reused node {} is already {}; brief omitted; skip dispatch and reconcile via {next_cmd} or {show_cmd}",
                node.id,
                node.status.as_str(),
            ),
        ));
    }
    result
}

pub fn cmd_spawn(
    state_dir: &Path,
    actor: Option<&str>,
    mut args: SpawnArgs,
) -> Result<CommandOutput, VlvError> {
    let contract = match &args.contract {
        Some(path) => read_json(path, "contract")?,
        None => {
            let goal = args.goal.take().ok_or_else(|| {
                VlvError::usage(
                    "spawn requires --goal or --contract",
                    json!({"argument": "--goal"}),
                )
            })?;
            required_text(&goal, "--goal")?;
            Contract {
                goal,
                scope: args.scope.take().unwrap_or_default(),
                acceptance: args.acceptance.take().unwrap_or_default(),
                budget: args.budget,
                inputs: Vec::new(),
            }
        }
    };
    args.after.sort();
    args.after.dedup();
    let contract_json = json!(contract).to_string();
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let parent = db::get_node(tx, &args.parent)?;
        let run = db::get_run(tx, &parent.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&parent),
            WriteAction::SpawnChild,
        )?;

        if let Some(key) = &args.key {
            if let Some((node, same)) = db::find_keyed_child(tx, &parent.id, key, &contract_json)? {
                if same && db::query::<String>(tx, "SELECT depends_on_node_id FROM node_deps WHERE node_id = ?1 ORDER BY depends_on_node_id", [&node.id], |row| row.get(0))? == args.after {
                    return Ok(spawn_output(state_dir, &parent.id, &node, true));
                }
                let show_cmd = format_command(state_dir, &format!("show {}", node.id));
                return Err(VlvError::conflict(
                    format!("key {key:?} already identifies child {}; inspect its current contract and dependencies via {show_cmd} before retrying or choosing a new key", node.id),
                    json!({"key": key, "existing_node_id": node.id}),
                ));
            }
        }

        let ancestors = db::ancestors_including_self(tx, &parent.id)?;
        let depth = parent.depth + 1;
        let max_depth = run
            .max_depth
            .map(|max| (u64::from(max), run.root_node_id.as_str()))
            .into_iter()
            .chain(ancestors.iter().filter_map(|node| {
                node.contract
                    .budget
                    .max_depth
                    .map(|max| (u64::from(node.depth) + u64::from(max), node.id.as_str()))
            }))
            .min_by_key(|(max, _)| *max);
        if let Some((max, source)) = max_depth.filter(|(max, _)| u64::from(depth) > *max) {
            let guidance = if run
                .max_depth
                .is_some_and(|ceiling| u64::from(ceiling) == max)
            {
                "the run max_depth ceiling is immutable; reduce nesting".into()
            } else if actor.id == run.root_node_id {
                format!("reduce nesting or amend the limiting node budget on {source} within the run ceiling")
            } else {
                format!("reduce nesting or have the limiting node's parent or root amend the budget on {source} within the run ceiling")
            };
            return Err(budget_exceeded(
                &parent.id,
                "max_depth",
                depth.into(),
                max,
                source,
                &guidance,
            ));
        }
        if let Some((max, source)) = ancestors
            .iter()
            .filter_map(|node| {
                node.contract
                    .budget
                    .max_children
                    .map(|max| (max, node.id.as_str()))
            })
            .min_by_key(|(max, _)| *max)
        {
            let count: u64 = tx.query_row(
                "SELECT COUNT(*) FROM nodes WHERE run_id = ?1 AND parent_id = ?2 AND status <> 'cancelled'",
                params![run.id, parent.id],
                |row| row.get(0),
            )?;
            if count >= u64::from(max) {
                let guidance = if actor.id == run.root_node_id {
                    format!("amend the limiting budget on {source} if more children are needed")
                } else {
                    format!("have the limiting node's parent or root amend the budget on {source} if more children are needed")
                };
                return Err(budget_exceeded(&parent.id, "max_children", count, max.into(), source,
                    &format!("max_children counts all non-cancelled children, including done children; {guidance}")));
            }
        }

        for dep in &args.after {
            validate_dependency(tx, None, &run.id, dep)?;
        }
        let id = db::next_id(tx, "n")?;
        let now = db::now_rfc3339();
        tx.execute(
            "INSERT INTO nodes(id, run_id, parent_id, depth, status, contract_json, idempotency_key,
                               created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?7)",
            params![id, run.id, parent.id, depth, contract_json, args.key, now],
        )?;
        for dep in &args.after {
            tx.execute("INSERT INTO node_deps VALUES (?1, ?2)", params![id, dep])?;
        }
        if !args.after.is_empty() {
            db::check_mixed_cycle(tx, &run.id, &id)?;
        }
        db::append_event(
            tx,
            &run.id,
            Some(&id),
            "node_spawned",
            Some(&actor.id),
            &json!({"parent_id": parent.id, "after": args.after, "contract_version": 1, "contract": contract}),
            &now,
        )?;
        let node = db::get_node(tx, &id)?;
        Ok(spawn_output(state_dir, &parent.id, &node, false))
    })
}

pub fn cmd_resume(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResumeArgs,
) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::ResumeSelf,
        )?;

        let parent_id = node
            .parent_id
            .as_deref()
            .expect("an authorized resume has a parent");
        let parent = db::get_node(tx, parent_id)?;
        if parent.status != NodeStatus::Active {
            return Err(VlvError::rule_rejected(
                RuleCode::NotReady,
                format!("cannot resume {} while parent {parent_id} is {}; have its ancestor restore it to active first", node.id, parent.status.as_str()),
                json!({"node_id": node.id, "parent_id": parent_id, "parent_status": parent.status}),
            ));
        }
        let parent_asks = db::own_open_asks(tx, parent_id)?;
        if !parent_asks.is_empty() {
            return Err(VlvError::rule_rejected(
                RuleCode::NotReady,
                format!("cannot resume {} while parent {parent_id} has {} open ask(s) ({}); wait for root to answer them", node.id, parent_asks.len(), parent_asks.join(", ")),
                json!({"node_id": node.id, "parent_id": parent_id, "parent_status": parent.status, "open_ask_ids": parent_asks}),
            ));
        }

        let schedule = db::evaluate_subtree_schedule(tx, &node.id)?;
        let entry = &schedule[&node.id];
        if !entry.own_blockers_empty() {
            let mut blockers = Vec::new();
            if !entry.open_ask_ids.is_empty() {
                blockers.push(format!("open asks [{}]", entry.open_ask_ids.join(", ")));
            }
            if !entry.unsatisfied_deps.is_empty() {
                blockers.push(format!(
                    "unsatisfied dependencies [{}]",
                    entry.unsatisfied_deps.join(", ")
                ));
            }
            let guidance = if entry.has_cancelled_dep {
                "cancelled dependencies cannot complete; end this turn so the parent can resolve them via vlv amend --drop-after or vlv cancel"
            } else {
                "wait for the blockers to clear"
            };
            return Err(VlvError::rule_rejected(
                RuleCode::NotReady,
                format!(
                    "cannot resume {}: {}; {guidance}",
                    node.id,
                    blockers.join(", ")
                ),
                json!({"node_id": node.id, "open_ask_ids": entry.open_ask_ids, "unsatisfied_deps": entry.unsatisfied_deps, "has_cancelled_dep": entry.has_cancelled_dep}),
            ));
        }

        let now = db::now_rfc3339();
        let attempt: u64 = tx.query_row(
            "UPDATE nodes SET status = 'active', attempt = attempt + 1, claimed_at = ?1, updated_at = ?1
             WHERE id = ?2 AND attempt = ?3 RETURNING attempt",
            params![now, node.id, args.attempt.expect("authorized resume has a matching attempt")],
            |row| row.get(0),
        )?;
        db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "node_resumed",
            Some(&node.id),
            &json!({"attempt": attempt, "contract_version": node.contract_version}),
            &now,
        )?;

        let notes = db::applicable_note_indices_for_node(tx, &node, args.notes_limit)?;
        let mut result = output(
            "resume",
            json!({
                "node_id": node.id, "run_id": node.run_id, "parent_id": parent_id, "status": NodeStatus::Active,
                "attempt": attempt, "contract_version": node.contract_version, "retry_count": node.retry_count,
                "contract": node.contract, "last_report": node.last_report, "last_report_attempt": node.last_report_attempt,
                "asks": db::own_asks(tx, &node.id, true)?, "notes": notes.notes, "omitted_notes": notes.omitted,
                "direct_children": db::direct_children(tx, &node.id)?, "latest_external_note_id": db::latest_external_note_id(tx, &node)?,
            }),
        );
        if node.status == NodeStatus::Active && !(entry.just_unblocked || entry.needs_attention) {
            result.warnings.push(warning(crate::protocol::WarningCode::ReclaimedActiveNode,
                format!("reclaimed active node {} at attempt {attempt}; earlier workers can no longer write to this node", node.id)));
        }
        if notes.omitted > 0 {
            let total = notes.notes.len() + notes.omitted;
            let list_cmd = format_command(
                state_dir,
                &format!("note list --node {} --limit {total}", node.id),
            );
            result.warnings.push(warning(
                crate::protocol::WarningCode::NotesTruncated,
                format!(
                    "{} older note(s) omitted; run {list_cmd} to inspect them",
                    notes.omitted
                ),
            ));
        }
        Ok(result)
    })
}
