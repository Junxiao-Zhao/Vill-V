use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::Path,
};

use rusqlite::params;
use serde_json::{json, Value};

use super::{check_run_scope, output, warning};
use crate::{
    db::{self, SUBTREE_CTE},
    error::{RuleCode, VlvError},
    model::{NextArgs, NodeStatus, ShowArgs, TreeArgs},
    protocol::{format_brief, format_command, CommandOutput},
};

pub fn cmd_show(state_dir: &Path, args: ShowArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_readonly(state_dir)?;
    let tx = conn.transaction()?;
    let node = db::get_node(&tx, &args.node)?;
    let asks = db::own_asks(&tx, &node.id, false)?;
    let deps = db::dependencies(&tx, &node.id)?;
    let latest_external_note_id = db::latest_external_note_id(&tx, &node)?;
    let mut data = json!({
        "node_id": node.id, "run_id": node.run_id, "parent_id": node.parent_id,
        "depth": node.depth, "status": node.status, "attempt": node.attempt,
        "retry_count": node.retry_count, "contract_version": node.contract_version,
        "contract": node.contract, "last_report": node.last_report,
        "last_report_attempt": node.last_report_attempt, "claimed_at": node.claimed_at,
        "created_at": node.created_at, "updated_at": node.updated_at,
        "deps": deps, "asks": asks, "latest_external_note_id": latest_external_note_id,
    });
    if args.brief {
        data["brief"] = if node.status == NodeStatus::Pending {
            json!(format_brief(
                &node.id,
                &node.run_id,
                state_dir,
                node.attempt
            ))
        } else {
            Value::Null
        };
    }
    let (omitted, count) = if args.full {
        let notes = db::applicable_notes_for_node(&tx, &node, None, None, false, args.notes_limit)?;
        let count = notes.notes.len();
        data["notes"] = json!(notes.notes);
        data["direct_children"] = json!(db::direct_children_full(&tx, &node.id)?);
        data["recent_events"] = json!(db::recent_events(&tx, &node.id, 5)?);
        let subtree_asks = db::query(
            &tx,
            &format!("{SUBTREE_CTE}
              SELECT a.status, json_object('ask_id', a.id, 'node_id', a.node_id, 'attempt', a.attempt,
                     'question', a.question, 'answer_text', a.answer_text) AS entry
              FROM subtree s JOIN nodes n ON n.id = s.id JOIN asks a ON a.node_id = n.id
              WHERE n.id <> ?1 AND n.status <> 'cancelled' AND a.status IN ('open','answered')
              ORDER BY a.rowid"),
            [&node.id],
            |row| Ok((row.get::<_, String>("status")?, db::json_column::<Value>(row, "entry")?)),
        )?;
        let (mut open, mut answered) = (Vec::new(), Vec::new());
        for (status, entry) in subtree_asks {
            if status == "open" {
                open.push(entry);
            } else {
                answered.push(entry);
            }
        }
        data["subtree_asks_summary"] = json!({"open": open, "answered": answered});
        (notes.omitted, count)
    } else {
        let notes = db::applicable_note_indices_for_node(&tx, &node, args.notes_limit)?;
        let count = notes.notes.len();
        data["notes"] = json!(notes.notes);
        data["direct_children"] = json!(db::direct_children(&tx, &node.id)?);
        (notes.omitted, count)
    };
    data["omitted_notes"] = json!(omitted);
    tx.commit()?;
    let mut result = output("show", data);
    if omitted > 0 {
        let total = count + omitted;
        let list_cmd = format_command(
            state_dir,
            &format!("note list --node {} --limit {total}", node.id),
        );
        result.warnings.push(warning(
            crate::protocol::WarningCode::NotesTruncated,
            format!(
                "{} older note(s) omitted; run {list_cmd} to inspect them",
                omitted
            ),
        ));
    }
    Ok(result)
}

pub fn cmd_tree(state_dir: &Path, args: TreeArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_readonly(state_dir)?;
    let tx = conn.transaction()?;
    let node = args
        .node
        .as_deref()
        .map(|id| db::get_node(&tx, id))
        .transpose()?;
    let run_filter = args.run.as_deref();
    if let Some(id) = run_filter {
        db::get_run(&tx, id)?;
    }
    check_run_scope(node.as_ref(), run_filter)?;

    let run_id = run_filter.or_else(|| node.as_ref().map(|node| node.run_id.as_str()));
    let runs = db::list_run_roots(&tx, args.all || run_id.is_some(), run_id)?;
    let no_active_runs = !args.all
        && run_id.is_none()
        && runs.is_empty()
        && tx.query_row("SELECT EXISTS(SELECT 1 FROM runs)", [], |row| {
            row.get::<_, bool>(0)
        })?;
    let run_ids: Vec<_> = runs.iter().map(|root| &root.run_id).collect();
    let selection = format!(
        "{SUBTREE_CTE}, selected AS (
        SELECT n.*, n.rowid AS node_rowid FROM nodes n WHERE (?1 IS NULL OR n.id IN (SELECT id FROM subtree))
          AND n.run_id IN (SELECT value FROM json_each(?2))
    )"
    );
    let scope = json!(run_ids).to_string();
    let rows = db::query(&tx,
        &format!("{selection}
         SELECT n.id, n.parent_id, n.status, json_object(
            'node_id', n.id, 'run_id', n.run_id, 'parent_id', n.parent_id, 'status', n.status,
            'depth', n.depth, 'goal', json_extract(n.contract_json, '$.goal'), 'attempt', n.attempt,
            'contract_version', n.contract_version,
            'dep_ids', (SELECT json_group_array(d.depends_on_node_id ORDER BY d.depends_on_node_id)
                     FROM node_deps d WHERE d.node_id = n.id),
            'own_open_asks', (SELECT COUNT(*) FROM asks a WHERE a.node_id = n.id AND a.status = 'open')
         ) AS entry FROM selected n ORDER BY n.depth DESC, n.node_rowid"),
        params![args.node, scope],
        |row| Ok((
            row.get::<_, String>("id")?, row.get::<_, Option<String>>("parent_id")?,
            row.get::<_, String>("status")?, db::json_column::<Value>(row, "entry")?,
        )),
    )?;
    let open_asks = db::query(
        &tx,
        &format!(
            "{selection} SELECT a.* FROM selected n JOIN asks a ON a.node_id = n.id
                                  WHERE a.status = 'open' ORDER BY a.rowid"
        ),
        params![args.node, scope],
        db::ask_from_row,
    )?;
    tx.commit()?;

    let mut forest = HashMap::<String, Vec<Value>>::new();
    let mut tree = Vec::new();
    let mut status_counts = BTreeMap::<String, usize>::new();
    for (id, parent, status, mut entry) in rows {
        *status_counts.entry(status).or_default() += 1;
        entry["children"] = json!(forest.remove(&id).unwrap_or_default());
        match parent {
            Some(parent) if args.node.as_deref() != Some(&id) => {
                forest.entry(parent).or_default().push(entry);
            }
            _ => tree.push(entry),
        }
    }
    let mut result = output(
        "tree",
        json!({
            "runs": runs, "tree": tree, "open_asks": open_asks, "status_counts": status_counts,
        }),
    );
    if no_active_runs {
        result.warnings.push(warning(
            crate::protocol::WarningCode::NoActiveRuns,
            "no active runs; pass --all to inspect completed or cancelled runs".into(),
        ));
    }
    Ok(result)
}

pub fn cmd_next(state_dir: &Path, args: NextArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = db::open_db_readonly(state_dir)?;
    let tx = conn.transaction()?;
    let parent_id = match args.node {
        Some(id) => Some(id),
        None => {
            let roots = db::list_run_roots(&tx, false, None)?;
            match roots.as_slice() {
                [] => None,
                [root] => Some(root.root_node_id.clone()),
                _ => {
                    let next_cmd = format_command(state_dir, "next <parent>");
                    return Err(VlvError::rule_rejected(
                        RuleCode::AmbiguousActiveRun,
                        format!(
                            "{} runs are active; use {next_cmd} with one of the candidate roots",
                            roots.len()
                        ),
                        json!({"candidate_roots": roots}),
                    ));
                }
            }
        }
    };
    let parent = parent_id
        .as_deref()
        .map(|id| db::get_node(&tx, id))
        .transpose()?;
    let latest_external_note_id = parent
        .as_ref()
        .map(|node| db::latest_external_note_id(&tx, node))
        .transpose()?
        .flatten();
    let run_active_nodes = match &parent {
        Some(node) => db::run_active_non_root_nodes(&tx, &node.run_id)?,
        None => 0,
    };
    let mut data = json!({
        "parent_id": parent_id, "parent_status": parent.as_ref().map(|n| n.status),
        "parent_attempt": parent.as_ref().map(|n| n.attempt),
        "parent_contract_version": parent.as_ref().map(|n| n.contract_version),
        "parent_latest_external_note_id": latest_external_note_id,
        "parent_open_asks": 0,
        "run_active_nodes": run_active_nodes,
        "can_report_done": false, "ready_to_start": [], "active": [], "needs_action": [], "waiting_deps": [],
    });
    if args.explain {
        data["explain"] = json!({"blockers": []});
    }
    let mut warnings = Vec::new();
    if let Some(parent) = parent.filter(|parent| parent.status == NodeStatus::Active) {
        let schedule = db::evaluate_subtree_schedule(&tx, &parent.id)?;
        let parent_schedule = &schedule[&parent.id];
        data["parent_open_asks"] = json!(parent_schedule.open_ask_ids.len());
        data["can_report_done"] = json!(parent_schedule.can_report_done());
        let parent_can_dispatch = parent_schedule.open_ask_ids.is_empty();

        let mut ready_to_start = Vec::new();
        let mut suppressed_ready = 0;
        let mut active = Vec::new();
        let mut needs_action = Vec::new();
        let mut waiting_deps = Vec::new();
        for id in &parent_schedule.children {
            let child = &schedule[id];
            let mut entry = json!({"node_id": child.id, "status": child.status, "goal": child.goal,
                "attempt": child.attempt, "contract_version": child.contract_version});
            match child.status {
                NodeStatus::Pending if child.ready_to_start() => {
                    if parent_can_dispatch {
                        ready_to_start.push(entry);
                    } else {
                        suppressed_ready += 1;
                    }
                }
                NodeStatus::Active => {
                    entry["has_children"] = json!(!child.children.is_empty());
                    entry["own_open_asks"] = json!(child.open_ask_ids.len());
                    entry["subtree_open_asks"] = json!(child.subtree_open_asks);
                    entry["resumable"] = json!(child.own_blockers_empty());
                    entry["just_unblocked"] = json!(child.just_unblocked);
                    entry["needs_attention"] = json!(child.needs_attention);
                    active.push(entry);
                }
                NodeStatus::Failed => {
                    entry["reason"] = json!("failed");
                    needs_action.push(entry);
                }
                NodeStatus::Pending if child.broken_dep() => {
                    entry["reason"] = json!("broken_dep");
                    entry["unsatisfied_deps"] = json!(child.unsatisfied_deps);
                    needs_action.push(entry);
                }
                NodeStatus::Pending => {
                    entry["unsatisfied_deps"] = json!(child.unsatisfied_deps);
                    waiting_deps.push(entry);
                }
                NodeStatus::Done | NodeStatus::Cancelled => {}
            }
        }
        data["ready_to_start"] = json!(ready_to_start);
        data["active"] = json!(active);
        data["needs_action"] = json!(needs_action);
        data["waiting_deps"] = json!(waiting_deps);

        if suppressed_ready > 0 {
            let tree_cmd = format_command(state_dir, &format!("tree --run {}", parent.run_id));
            let message = format!(
                "{suppressed_ready} ready child(ren) withheld from ready_to_start until node {}'s open asks are answered; inspect open asks via {tree_cmd} and wait for the root node to record the human's answer",
                parent.id
            );
            warnings.push(warning(
                crate::protocol::WarningCode::ParentOpenAsksBlocking,
                message,
            ));
        }

        if args.explain {
            let blocker_json = |entry: &db::ScheduleNode, in_subtree: bool| {
                json!({
                    "node_id": entry.id, "status": entry.status, "open_ask_ids": entry.open_ask_ids,
                    "unsatisfied_deps": entry.unsatisfied_deps, "has_cancelled_dep": entry.has_cancelled_dep,
                    "in_subtree": in_subtree,
                })
            };
            let mut blockers = Vec::new();
            let mut queue = VecDeque::new();
            let mut enqueued = HashSet::new();
            let enqueue = |queue: &mut VecDeque<(String, bool)>,
                           enqueued: &mut HashSet<(String, bool)>,
                           id: &str,
                           expand_children: bool| {
                let key = (id.to_owned(), expand_children);
                if enqueued.insert(key.clone()) {
                    queue.push_back(key);
                }
            };
            for entry in schedule
                .values()
                .filter(|entry| !entry.status.is_terminal())
            {
                if !entry.own_blockers_empty() || entry.status == NodeStatus::Failed {
                    blockers.push(blocker_json(entry, true));
                }
                for dep in &entry.unsatisfied_deps {
                    if !schedule.contains_key(dep) {
                        enqueue(&mut queue, &mut enqueued, dep, true);
                    }
                }
            }
            if !queue.is_empty() {
                let run = db::get_run(&tx, &parent.run_id)?;
                let run_schedule = db::evaluate_subtree_schedule(&tx, &run.root_node_id)?;
                let mut seen = HashSet::new();
                let mut expanded_children = HashSet::new();
                while let Some((id, expand_children)) = queue.pop_front() {
                    let entry = &run_schedule[&id];
                    if entry.status.is_terminal() {
                        continue;
                    }
                    if seen.insert(id.clone()) {
                        blockers.push(blocker_json(entry, false));
                        for dep in &entry.unsatisfied_deps {
                            if !schedule.contains_key(dep) {
                                enqueue(&mut queue, &mut enqueued, dep, true);
                            }
                        }
                        if entry.status == NodeStatus::Pending
                            || (entry.status == NodeStatus::Active
                                && (entry.just_unblocked || entry.needs_attention))
                        {
                            if let Some(pid) = &entry.parent_id {
                                if !schedule.contains_key(pid) {
                                    let parent_entry = &run_schedule[pid];
                                    if parent_entry.status != NodeStatus::Active
                                        || !parent_entry.open_ask_ids.is_empty()
                                    {
                                        enqueue(&mut queue, &mut enqueued, pid, false);
                                    }
                                }
                            }
                        }
                    }
                    if expand_children
                        && entry.status == NodeStatus::Active
                        && expanded_children.insert(id)
                    {
                        for child in &entry.children {
                            if !schedule.contains_key(child)
                                && !run_schedule[child].status.is_terminal()
                            {
                                enqueue(&mut queue, &mut enqueued, child, true);
                            }
                        }
                    }
                }
            }
            blockers.sort_by(|a, b| a["node_id"].as_str().cmp(&b["node_id"].as_str()));
            data["explain"] = json!({"blockers": blockers});
        }
    }
    tx.commit()?;
    let mut result = output("next", data);
    result.warnings = warnings;
    Ok(result)
}
