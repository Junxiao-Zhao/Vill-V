use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, Params, Row};
use serde_json::{json, Value};

use crate::{
    db::{
        append_event, ask_from_row, check_node_blockers, dispatch_owner_thread, get_node, get_run,
        json_column, next_id, node_from_row, now_rfc3339, open_db_existing, open_db_for_init,
        set_node_status, with_write_tx,
    },
    error::VlvError,
    guardrail::{check_bind_or_event, check_resume, check_spawn},
    model::{
        canonical_spawn_fingerprint, BindArgs, Contract, InitArgs, LocateArgs, NodeKind,
        NodeRecord, NodeStatus, ResumeArgs, SpawnArgs,
    },
    path_scope::{deepest_prefix_len, normalize_lexical, note_matches_scope},
    protocol::{
        format_brief, format_resume_command, format_retry_command, resolve_state_dir,
        CommandOutput, NextAction, WarningItem,
    },
};

use super::{output, read_json, validate_contract_and_warnings, warning};

fn workspace(raw: Option<PathBuf>) -> Result<PathBuf, VlvError> {
    Ok(normalize_lexical(&resolve_state_dir(
        raw.as_deref().unwrap_or(Path::new(".")),
    )?))
}

fn query<T>(
    db: &Connection,
    sql: &str,
    params: impl Params,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, VlvError> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt
        .query_map(params, map)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn resume_action(id: &str, state: &Path, reason: &str) -> NextAction {
    NextAction {
        kind: "resume".into(),
        node_id: Some(id.into()),
        target_thread_id: None,
        handle: None,
        reason: reason.into(),
        command: Some(format_resume_command(id, state)),
    }
}

pub fn cmd_init(state_dir: &Path, args: InitArgs) -> Result<CommandOutput, VlvError> {
    if args.goal.trim().is_empty() {
        return Err(VlvError::usage("goal must not be empty"));
    }
    let dir = workspace(args.workspace)?;
    let dir = dir
        .to_str()
        .ok_or_else(|| VlvError::usage("workspace must be UTF-8"))?;
    let roles: BTreeMap<String, String> = args
        .roles
        .as_deref()
        .map(|path| read_json(path, "roles"))
        .transpose()?
        .unwrap_or_default();
    let mut contract: Contract = match args.contract {
        Some(path) => read_json(&path, "contract")?,
        None => serde_json::from_value(json!({"goal": args.goal, "scope": "", "acceptance": ""}))
            .expect("init creates a valid default contract"),
    };
    contract.goal = args.goal;
    let contract_json = json!(contract).to_string();
    with_write_tx(&mut open_db_for_init(state_dir)?, |tx| {
        validate_contract_and_warnings(tx, None, None, None, Path::new(dir), &contract, &roles)?;
        if !args.new_run {
            let sql = "SELECT r.id, r.root_node_id FROM runs r JOIN nodes n ON n.id = r.root_node_id
                       WHERE r.workspace = ?1 AND n.status NOT IN ('done', 'cancelled') ORDER BY r.id";
            let runs: Vec<(String, String)> =
                query(tx, sql, [dir], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if !runs.is_empty() {
                let actions = runs
                    .iter()
                    .map(|(_, id)| resume_action(id, state_dir, "resume existing active run"))
                    .collect();
                let active: Vec<_> = runs
                    .iter()
                    .map(|(run, id)| json!({"run_id": run, "root_node_id": id}))
                    .collect();
                return Err(VlvError::rule_rejected_with(
                    "ACTIVE_RUN_EXISTS",
                    "workspace has an active run",
                    Some(json!({"active_runs": active})),
                    actions,
                ));
            }
        }
        let now = now_rfc3339();
        let run = next_id(tx, "run", "run")?;
        let id = next_id(tx, "node", "n")?;
        tx.execute("INSERT INTO runs(id, root_node_id, workspace, notify_cmd, roles_json, created_at, updated_at)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![run, id, dir, args.notify, json!(roles).to_string(), now])?;
        tx.execute("INSERT INTO nodes(id, run_id, depth, kind, role, status, gather, spawn_fingerprint,
                        contract_json, contract_version, workspace, claimed_at, created_at, updated_at)
                    VALUES (?1, ?2, 0, 'thread', ?3, 'running', 'all', '', ?4, 1, ?5, ?6, ?6, ?6)",
            params![id, run, contract.role, contract_json, dir, now])?;
        tx.execute("INSERT INTO contract_revisions(node_id, version, amended_by, contract_json, created_at)
                    VALUES (?1, 1, 'init', ?2, ?3)", params![id, contract_json, now])?;
        append_event(
            tx,
            &run,
            Some(&id),
            "run_initialized",
            None,
            &json!({"workspace": dir}),
            &now,
        )?;
        Ok(output(
            "init",
            json!({"run_id": run, "root_node_id": id, "node": get_node(tx, &id)?}),
        ))
    })
}

fn spawn_output(
    tx: &Connection,
    state: &Path,
    node: NodeRecord,
    roles: &BTreeMap<String, String>,
    reused: bool,
    warnings: Vec<WarningItem>,
) -> Result<CommandOutput, VlvError> {
    let hint = node
        .role
        .as_ref()
        .and_then(|role| roles.get(role))
        .map(String::as_str);
    let data = json!({"node_id": node.id, "node": node, "idempotent_reused": reused,
        "brief": format_brief(&node.id, &node.run_id, state, hint), "routing_hint": hint});
    let mut result = output("spawn", data);
    result.warnings = warnings;
    let ready = node.status == NodeStatus::Pending && check_node_blockers(tx, &node.id)?.is_empty();
    if ready {
        result
            .next_actions
            .push(resume_action(&node.id, state, "claim the spawned node"));
    }
    Ok(result)
}

fn budget_error(limit: &str, id: &str) -> VlvError {
    VlvError::rule_rejected("BUDGET_EXCEEDED", format!("node {id} exceeds {limit}"))
}

pub fn cmd_spawn(
    state_dir: &Path,
    actor: Option<&str>,
    args: SpawnArgs,
) -> Result<CommandOutput, VlvError> {
    let mut contract: Contract = read_json(&args.contract, "contract")?;
    if args
        .role
        .as_ref()
        .zip(contract.role.as_ref())
        .is_some_and(|(a, b)| a != b)
    {
        return Err(VlvError::usage("--role differs from contract.role"));
    }
    contract.role = args.role.or(contract.role);
    let mut after = args.after;
    after.sort_unstable();
    after.dedup();
    with_write_tx(&mut open_db_existing(state_dir)?, |tx| {
        let parent = get_node(tx, &args.parent_id)?;
        check_spawn(tx, actor, &parent)?;
        let run = &parent.run_id;
        let (role, round) = (contract.role.as_deref(), args.round_loop.as_deref());
        let fingerprint =
            canonical_spawn_fingerprint(args.kind, role, args.gather, round, &after, &contract);
        if let Some(key) = &args.key {
            let sql = "SELECT * FROM nodes WHERE parent_id = ?1 AND idempotency_key = ?2";
            if let Some(node) = tx
                .query_row(sql, params![parent.id, key], node_from_row)
                .optional()?
            {
                if node.spawn_fingerprint != fingerprint {
                    return Err(VlvError::conflict(format!(
                        "spawn key {key} has different inputs"
                    )));
                }
                return spawn_output(tx, state_dir, node, &get_run(tx, run)?.roles, true, vec![]);
            }
        }
        if parent.status.is_terminal() {
            return Err(VlvError::rule_rejected(
                "INVALID_PARENT",
                "parent is terminal",
            ));
        }
        if args.kind == NodeKind::Thread && parent.kind != NodeKind::Thread {
            return Err(VlvError::rule_rejected(
                "INVALID_PARENT",
                "threads require a thread parent",
            ));
        }
        for id in &after {
            if get_node(tx, id)?.run_id != *run || id == &parent.id {
                let message =
                    format!("dependency {id} must be in this run and differ from the parent");
                return Err(VlvError::rule_rejected("INVALID_DEPENDENCY", message));
            }
        }
        let roles = get_run(tx, run)?.roles;
        let id = next_id(tx, "node", "n")?;
        let warnings = validate_contract_and_warnings(
            tx,
            Some(run),
            Some(&id),
            Some(&parent.id),
            &parent.workspace,
            &contract,
            &roles,
        )?;
        let depth = parent.depth + 1;
        let mut ancestor = parent.clone();
        loop {
            if ancestor
                .contract
                .budget
                .max_depth
                .is_some_and(|max| depth - ancestor.depth > max)
            {
                return Err(budget_error("max_depth", &ancestor.id));
            }
            let Some(id) = ancestor.parent_id else { break };
            ancestor = get_node(tx, &id)?;
        }
        let (children, rounds): (u32, u32) = tx.query_row(
            "SELECT COUNT(*), COUNT(CASE WHEN round_loop = ?2 THEN 1 END)
             FROM nodes WHERE parent_id = ?1 AND status <> 'cancelled'",
            params![parent.id, round],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let budget = &parent.contract.budget;
        if budget.max_children.is_some_and(|max| children >= max) {
            return Err(budget_error("max_children", &parent.id));
        }
        if let Some(name) = round.filter(|name| {
            budget
                .effective_max_rounds(name)
                .is_some_and(|max| rounds >= max)
        }) {
            return Err(budget_error(&format!("max_rounds.{name}"), &parent.id));
        }
        let now = now_rfc3339();
        let json = json!(contract).to_string();
        tx.execute("INSERT INTO nodes(id, run_id, parent_id, depth, kind, role, status, gather, round_loop, round_index,
                        idempotency_key, spawn_fingerprint, contract_json, contract_version, workspace, created_at, updated_at)
                    SELECT ?1, run_id, id, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?8, ?9, ?10, 1, workspace, ?11, ?11
                    FROM nodes WHERE id = ?12",
            params![id, depth, args.kind.as_str(), role, args.gather.to_db_string(), round, round.map(|_| rounds + 1),
                args.key, fingerprint, json, now, parent.id])?;
        for dep in &after {
            tx.execute(
                "INSERT INTO node_deps(node_id, dep_node_id) VALUES (?1, ?2)",
                params![id, dep],
            )?;
        }
        tx.execute("INSERT INTO contract_revisions(node_id, version, amended_by, actor_node_id, contract_json, created_at)
                    VALUES (?1, 1, 'spawn', ?2, ?3, ?4)", params![id, actor, json, now])?;
        append_event(
            tx,
            run,
            Some(&id),
            "node_spawned",
            actor,
            &json!({"parent_id": parent.id}),
            &now,
        )?;
        spawn_output(tx, state_dir, get_node(tx, &id)?, &roles, false, warnings)
    })
}

fn resume_summary(db: &Connection, node: &NodeRecord, limit: usize) -> Result<Value, VlvError> {
    let scope = params![node.id, node.run_id];
    let sql = "SELECT * FROM nodes WHERE parent_id = ?1 AND run_id = ?2 ORDER BY id";
    let direct_children: Vec<_> = query(db, sql, scope, node_from_row)?.into_iter().map(|child| json!({
        "node_id": child.id, "kind": child.kind, "role": child.role, "goal": child.contract.goal,
        "status": child.status, "handle": child.handle, "unconfirmed": child.status == NodeStatus::Pending
    })).collect();
    let sql = "WITH RECURSIVE subtree(id, depth, status) AS (
                   SELECT id, depth, status FROM nodes WHERE id = ?1 AND run_id = ?2
                   UNION ALL SELECT n.id, n.depth, n.status FROM nodes n JOIN subtree s ON n.parent_id = s.id WHERE n.run_id = ?2
               ) SELECT (SELECT json_group_object(status, total) FROM
                         (SELECT status, COUNT(*) AS total FROM subtree WHERE depth > ?3 + 1 GROUP BY status)) AS counts,
                        (SELECT COUNT(*) FROM asks JOIN subtree ON asks.node_id = subtree.id
                         WHERE asks.run_id = ?2 AND asks.status = 'open')";
    let (counts, asks): (Value, i64) =
        db.query_row(sql, params![node.id, node.run_id, node.depth], |r| {
            Ok((json_column(r, "counts")?, r.get(1)?))
        })?;
    let sql = "SELECT * FROM asks WHERE node_id = ?1 AND run_id = ?2 AND status = 'open' ORDER BY created_at, rowid";
    let open_asks = query(db, sql, scope, ask_from_row)?;
    let sql = "SELECT json_object('id', id, 'run_id', run_id, 'node_id', node_id, 'ask_id', ask_id, 'scope', scope,
                    'summary', summary, 'rationale', rationale, 'artifact_refs', json(artifact_refs_json),
                    'affected_owner_node_id', affected_owner_node_id, 'created_at', created_at) AS entry
               FROM decisions WHERE run_id = ?2 AND (node_id = ?1 OR affected_owner_node_id = ?1 OR scope = 'global')
               ORDER BY created_at DESC, rowid DESC LIMIT 10";
    let decisions: Vec<Value> = query(db, sql, scope, |r| json_column(r, "entry"))?;
    let sql = "SELECT json_object('seq', seq, 'run_id', run_id, 'node_id', node_id, 'event_type', event_type,
                    'actor_node_id', actor_node_id, 'data', json(data_json), 'created_at', created_at) AS entry
               FROM events WHERE node_id = ?1 AND run_id = ?2 ORDER BY seq DESC LIMIT 5";
    let events: Vec<Value> = query(db, sql, scope, |r| json_column(r, "entry"))?;
    let mut stmt = db.prepare(
        "SELECT n.scope, json_object('id', n.id, 'run_id', n.run_id, 'scope', n.scope, 'content', n.content,
             'author_node_id', n.author_node_id, 'supersedes_note_id', n.supersedes_note_id, 'created_at', n.created_at) AS entry
         FROM notes n WHERE n.run_id = ?1
         AND NOT EXISTS(SELECT 1 FROM notes s WHERE s.run_id = n.run_id AND s.supersedes_note_id = n.id)
         ORDER BY n.created_at DESC, n.rowid DESC")?;
    let mut rows = stmt.query([&node.run_id])?;
    let (mut notes, mut omitted) = (Vec::new(), 0);
    while let Some(row) = rows.next()? {
        let scope: String = row.get("scope")?;
        if note_matches_scope(&scope, node, &node.contract, &node.workspace) {
            if notes.len() < limit {
                notes.push(json_column::<Value>(row, "entry")?);
            } else {
                omitted += 1;
            }
        }
    }
    Ok(json!({
        "node": node, "last_event": events.first(), "direct_children": direct_children,
        "descendant_counts": counts, "open_asks": open_asks, "subtree_open_asks_count": asks,
        "recent_decisions": decisions, "notes": notes, "omitted_notes": omitted, "recent_events": events
    }))
}

pub fn cmd_resume(
    state_dir: &Path,
    actor: Option<&str>,
    args: ResumeArgs,
) -> Result<CommandOutput, VlvError> {
    with_write_tx(&mut open_db_existing(state_dir)?, |tx| {
        let id = &args.node_id;
        let node = get_node(tx, id)?;
        check_resume(tx, actor, id)?;
        let blockers = check_node_blockers(tx, id)?;
        let mut result = output("resume", Value::Null);
        let event = match node.status {
            NodeStatus::Pending if !blockers.is_empty() => {
                return Err(VlvError::rule_rejected_with(
                    "NOT_READY",
                    "node has unresolved blockers",
                    Some(json!(blockers)),
                    vec![],
                ));
            }
            NodeStatus::Pending => Some("node_claimed"),
            NodeStatus::Blocked if blockers.is_empty() => Some("node_resumed"),
            NodeStatus::Failed => {
                let reason = "node is failed; run vlv retry before resuming";
                result
                    .warnings
                    .push(warning("RETRY_REQUIRED", reason.into()));
                result.next_actions.push(NextAction {
                    kind: "retry".into(),
                    node_id: Some(id.clone()),
                    handle: None,
                    reason: reason.into(),
                    target_thread_id: dispatch_owner_thread(tx, id)?.or_else(|| Some(id.clone())),
                    command: Some(format_retry_command(id, state_dir)),
                });
                None
            }
            NodeStatus::Done | NodeStatus::Cancelled => {
                result.warnings.push(warning(
                    "TERMINAL_NODE",
                    format!("node is {}", node.status.as_str()),
                ));
                None
            }
            NodeStatus::Running | NodeStatus::Blocked => None,
        };
        if !node.status.is_terminal() && node.status != NodeStatus::Failed {
            let now = now_rfc3339();
            if event.is_some() {
                set_node_status(tx, id, NodeStatus::Running, &now)?;
            }
            let claimed = node.status == NodeStatus::Pending;
            let changed = tx.execute("UPDATE nodes SET handle = COALESCE(?1, handle), actual_model = COALESCE(?2, actual_model),
                        updated_at = ?3, claimed_at = COALESCE(claimed_at, CASE WHEN ?5 THEN ?3 END)
                        WHERE id = ?4 AND (?5 OR (?1 IS NOT NULL AND ?1 IS NOT handle) OR (?2 IS NOT NULL AND ?2 IS NOT actual_model))",
                params![args.handle, args.model, now, id, claimed])?;
            if let Some(event) = event.or((changed != 0).then_some("node_metadata_updated")) {
                let data = json!({"handle": args.handle, "actual_model": args.model});
                append_event(tx, &node.run_id, Some(id), event, actor, &data, &now)?;
            }
        }
        let node = get_node(tx, id)?;
        if let Some(model) = &node.actual_model {
            let model = model.trim().to_lowercase();
            for other in &node.contract.differ_from {
                let actual = get_node(tx, other)?.actual_model;
                if actual.is_some_and(|actual| model == actual.trim().to_lowercase()) {
                    result.warnings.push(warning(
                        "DIFFER_FROM",
                        format!("actual model matches node {other}"),
                    ));
                }
            }
        }
        result.data = resume_summary(tx, &node, args.notes_limit)?;
        result.data["blockers"] = json!(blockers);
        Ok(result)
    })
}

pub fn cmd_bind(
    state_dir: &Path,
    actor: Option<&str>,
    args: BindArgs,
) -> Result<CommandOutput, VlvError> {
    with_write_tx(&mut open_db_existing(state_dir)?, |tx| {
        let id = &args.node_id;
        let node = get_node(tx, id)?;
        check_bind_or_event(tx, actor, id)?;
        let now = now_rfc3339();
        tx.execute(
            "UPDATE nodes SET handle = ?1, updated_at = ?2 WHERE id = ?3",
            params![args.handle, now, id],
        )?;
        let seq = append_event(
            tx,
            &node.run_id,
            Some(id),
            "node_bound",
            actor,
            &json!({"handle": args.handle}),
            &now,
        )?;
        Ok(output(
            "bind",
            json!({"node_id": id, "handle": args.handle, "event_seq": seq}),
        ))
    })
}

pub fn cmd_locate(state_dir: &Path, args: LocateArgs) -> Result<CommandOutput, VlvError> {
    let use_workspace = args.workspace.is_some() || args.handle.is_none();
    let cwd = use_workspace
        .then(|| workspace(args.workspace))
        .transpose()?;
    let db = open_db_existing(state_dir)?;
    let mut stmt = db.prepare(
        "SELECT n.*, (SELECT MAX(seq) FROM events WHERE node_id = n.id AND run_id = n.run_id) AS last_event_seq
         FROM nodes n WHERE ?1 OR n.status NOT IN ('done', 'cancelled')")?;
    let mut rows = stmt.query([args.all])?;
    let mut matches = Vec::new();
    while let Some(row) = rows.next()? {
        let dir: String = row.get("workspace")?;
        let handle: Option<String> = row.get("handle")?;
        let exact = args.handle.is_some() && args.handle == handle;
        let prefix = cwd
            .as_ref()
            .and_then(|cwd| deepest_prefix_len(cwd, Path::new(&dir)));
        if exact || prefix.is_some() {
            let node = node_from_row(row)?;
            let seq: Option<i64> = row.get("last_event_seq")?;
            let goal = node
                .contract
                .goal
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let entry = json!({
                "node_id": node.id, "run_id": node.run_id, "handle": handle, "workspace": dir, "status": node.status,
                "goal": goal, "last_event_seq": seq, "updated_at": node.updated_at
            });
            matches.push(((exact, prefix, seq, node.updated_at), entry));
        }
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0));
    let candidates: Vec<_> = matches
        .into_iter()
        .take(args.limit)
        .map(|(_, entry)| entry)
        .collect();
    Ok(output("locate", json!({"candidates": candidates})))
}
