use std::{
    io,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use super::{output, resolve_decision_owner, views::answer_action, warning};
use crate::{
    db::{
        append_event, check_node_blockers, dispatch_owner_thread, expire_overdue_leases, get_node,
        get_run, json_column, next_id, now_epoch_ms, now_rfc3339, open_db_existing, query,
        with_write_tx,
    },
    error::VlvError,
    guardrail::{
        check_answer, check_bind_or_event, check_cancel_or_retry, check_release, compute_wake_list,
        wake_to_next_actions,
    },
    model::{
        AnswerArgs, AskArgs, DecideArgs, LeaseArgs, NodeKind, NodeStatus, NoteAddArgs,
        NoteListArgs, ReleaseArgs,
    },
    path_scope::{note_matches_scope, paths_overlap, resolve_scope_path},
    protocol::{format_resume_command, CommandOutput, NextAction},
};

const INSERT_DECISION: &str =
    "INSERT INTO decisions (id, run_id, node_id, ask_id, summary, scope, rationale,
                            artifact_refs_json, affected_owner_node_id, created_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";

fn required_text<'a>(text: &'a str, field: &str) -> Result<&'a str, VlvError> {
    let text = text.trim();
    (!text.is_empty())
        .then_some(text)
        .ok_or_else(|| VlvError::usage(format!("{field} must not be blank")))
}

fn affected_owner(conn: &Connection, id: Option<&str>) -> Result<Value, VlvError> {
    match id {
        Some(id) => Ok(json!({"node_id": id, "handle": get_node(conn, id)?.handle})),
        None => Ok(Value::Null),
    }
}

fn add_wake(
    conn: &Connection,
    result: &mut CommandOutput,
    ids: impl IntoIterator<Item = String>,
    actor: Option<&str>,
    reason: &str,
    state_dir: &Path,
) -> Result<(), VlvError> {
    let targets: Vec<_> = ids
        .into_iter()
        .filter(|id| Some(id.as_str()) != actor)
        .map(|id| (id, reason.to_owned()))
        .collect();
    let wake = compute_wake_list(conn, &targets, now_epoch_ms())?;
    result.next_actions = wake_to_next_actions(&wake, state_dir);
    result.data["wake"] = json!(wake);
    Ok(())
}

#[rustfmt::skip]
pub fn cmd_ask(state_dir: &Path, actor: Option<&str>, args: AskArgs) -> Result<CommandOutput, VlvError> {
    required_text(&args.question, "question")?;
    let mut conn = open_db_existing(state_dir)?;
    let (mut result, run, ask_id) = with_write_tx(&mut conn, |tx| {
        let node = get_node(tx, &args.node_id)?;
        check_bind_or_event(tx, actor, &node.id)?;
        if node.status.is_terminal() {
            return Err(VlvError::rule_rejected("INVALID_STATUS", "terminal nodes cannot ask"));
        }
        let run = get_run(tx, &node.run_id)?;
        let ask_id = next_id(tx, "ask", "ask")?;
        let now = now_rfc3339();
        let blocking = !args.non_blocking;
        let sql = "INSERT INTO asks (id, run_id, node_id, question, options_json, context_refs_json,
                                    blocking, status, created_at)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'open', ?8)";
        tx.execute(sql, params![ask_id, run.id, node.id, args.question, json!(args.options).to_string(),
            json!(args.context_refs).to_string(), blocking, now])?;
        let event = "ask_created";
        let data = json!({"ask_id": ask_id, "question": args.question, "blocking": blocking});
        append_event(tx, &run.id, Some(&node.id), event, actor, &data, &now)?;
        let data = json!({"ask_id": ask_id, "node_id": node.id, "blocking": blocking});
        let mut result = output("ask", data);
        let owner = dispatch_owner_thread(tx, &node.id)?;
        let targets = owner.into_iter().chain([run.root_node_id.clone()]);
        add_wake(tx, &mut result, targets, actor, event, state_dir)?;
        result.next_actions.push(answer_action(state_dir, &ask_id, &node.id));
        Ok((result, run, ask_id))
    })?;
    let hook = run.notify_cmd.as_deref().filter(|cmd| !cmd.trim().is_empty());
    result.data["notify_triggered"] = json!(hook.is_some());
    if let Err(err) = hook.map(|cmd| notify(cmd, state_dir, &ask_id, &run.id, &args)).transpose() {
        result.warnings.push(warning("NOTIFY_HOOK_FAILED", err.to_string()));
    }
    Ok(result)
}

#[rustfmt::skip]
fn notify(cmd: &str, state: &Path, ask_id: &str, run_id: &str, args: &AskArgs) -> io::Result<()> {
    #[cfg(windows)]
    let (shell, flag) = ("cmd", "/C");
    #[cfg(not(windows))]
    let (shell, flag) = ("sh", "-c");
    let mut child = Command::new(shell)
        .args([flag, cmd])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .env("VLV_ASK_ID", ask_id).env("VLV_NODE_ID", &args.node_id)
        .env("VLV_RUN_ID", run_id).env("VLV_QUESTION", &args.question).env("VLV_STATE", state)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::Error::other(format!("notification hook exited with {status}")));
            }
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let kill = child.kill();
            let reap = child.wait();
            let timeout = "notification hook timed out after 5 seconds";
            return Err(io::Error::other(match kill.and(reap) {
                Ok(_) => timeout.into(),
                Err(err) => format!("{timeout}. Cleanup failed: {err}"),
            }));
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

#[rustfmt::skip]
pub fn cmd_answer(state_dir: &Path, actor: Option<&str>, args: AnswerArgs) -> Result<CommandOutput, VlvError> {
    required_text(&args.text, "answer text")?;
    let mut conn = open_db_existing(state_dir)?;
    with_write_tx(&mut conn, |tx| {
        let (run_id, node_id, status): (String, String, String) = tx.query_row(
            "SELECT run_id, node_id, status FROM asks WHERE id = ?1", [&args.ask_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional()?.ok_or_else(|| VlvError::not_found(format!("ask {} does not exist", args.ask_id)))?;
        check_answer(tx, actor, &run_id)?;
        if status != "open" {
            return Err(VlvError::conflict(format!("ask {} is {status}", args.ask_id)));
        }
        let node = get_node(tx, &node_id)?;
        let owner = resolve_decision_owner(&node, &get_run(tx, &run_id)?, args.scope);
        let decision_id = next_id(tx, "decision", "dec")?;
        let now = now_rfc3339();
        let artifacts = json!(args.artifacts).to_string();
        tx.execute(INSERT_DECISION, params![decision_id, run_id, node_id, args.ask_id,
            args.text, args.scope.as_str(), args.rationale, artifacts, owner, now])?;
        let sql = "UPDATE asks SET status = 'answered', answer_text = ?1, selected_option = ?2,
                                   artifact_refs_json = ?3, decision_id = ?4, answered_at = ?5
                   WHERE id = ?6 AND status = 'open'";
        tx.execute(sql, params![args.text, args.option, artifacts, decision_id, now, args.ask_id])?;
        let event = "ask_answered";
        let data = json!({
            "ask_id": args.ask_id, "decision_id": decision_id, "scope": args.scope,
            "answer_text": args.text, "selected_option": args.option, "artifact_refs": args.artifacts,
            "affected_owner_node_id": owner,
        });
        append_event(tx, &run_id, Some(&node_id), event, actor, &data, &now)?;
        let target = match (node.status.is_terminal(), node.kind) {
            (true, _) => None,
            (false, NodeKind::Thread) => Some(node_id.clone()),
            (false, NodeKind::Worker) => dispatch_owner_thread(tx, &node_id)?,
        };
        let mut result = output("answer", json!({
            "ask_id": args.ask_id, "decision_id": decision_id, "node_id": node_id,
            "scope": args.scope, "affected_owner": affected_owner(tx, owner.as_deref())?,
        }));
        let targets = target.iter().cloned().chain(owner);
        add_wake(tx, &mut result, targets, actor, event, state_dir)?;
        if node.kind == NodeKind::Worker && node.status == NodeStatus::Blocked
            && check_node_blockers(tx, &node_id)?.is_empty()
        {
            result.next_actions.push(NextAction {
                kind: "resume_unblocked".into(),
                command: Some(format_resume_command(&node_id, state_dir)),
                node_id: Some(node_id),
                target_thread_id: target,
                handle: node.handle,
                reason: "node has no remaining blockers".into(),
            });
        }
        Ok(result)
    })
}

#[rustfmt::skip]
pub fn cmd_decide(state_dir: &Path, actor: Option<&str>, args: DecideArgs) -> Result<CommandOutput, VlvError> {
    required_text(&args.summary, "decision summary")?;
    let mut conn = open_db_existing(state_dir)?;
    with_write_tx(&mut conn, |tx| {
        let node = get_node(tx, &args.node_id)?;
        check_bind_or_event(tx, actor, &node.id)?;
        if node.status.is_terminal() {
            return Err(VlvError::rule_rejected("INVALID_STATUS", "terminal nodes cannot decide"));
        }
        let owner = resolve_decision_owner(&node, &get_run(tx, &node.run_id)?, args.scope);
        let decision_id = next_id(tx, "decision", "dec")?;
        let now = now_rfc3339();
        let artifacts = json!(args.artifacts).to_string();
        tx.execute(INSERT_DECISION, params![decision_id, node.run_id, node.id, Option::<&str>::None,
            args.summary, args.scope.as_str(), args.rationale, artifacts, owner, now])?;
        let event = "decision_recorded";
        let data = json!({
            "decision_id": decision_id, "scope": args.scope, "summary": args.summary,
            "rationale": args.rationale, "artifact_refs": args.artifacts, "affected_owner_node_id": owner,
        });
        append_event(tx, &node.run_id, Some(&node.id), event, actor, &data, &now)?;
        let mut result = output("decide", json!({
            "decision_id": decision_id, "node_id": node.id, "scope": args.scope,
            "affected_owner": affected_owner(tx, owner.as_deref())?,
        }));
        add_wake(tx, &mut result, owner, actor, event, state_dir)?;
        Ok(result)
    })
}

#[rustfmt::skip]
pub fn cmd_note_add(state_dir: &Path, actor: Option<&str>, args: NoteAddArgs) -> Result<CommandOutput, VlvError> {
    required_text(&args.content, "note content")?;
    let mut conn = open_db_existing(state_dir)?;
    with_write_tx(&mut conn, |tx| {
        let node = get_node(tx, &args.node_id)?;
        check_bind_or_event(tx, actor, &node.id)?;
        if let Some(id) = &args.supersedes {
            let sql = "SELECT run_id FROM notes WHERE id = ?1";
            let run_id: String = tx.query_row(sql, [id], |r| r.get(0))
                .optional()?.ok_or_else(|| VlvError::not_found(format!("note {id} does not exist")))?;
            if run_id != node.run_id {
                let message = format!("note {id} belongs to another run");
                return Err(VlvError::rule_rejected("RUN_MISMATCH", message));
            }
        }
        let note_id = next_id(tx, "note", "note")?;
        let now = now_rfc3339();
        let sql = "INSERT INTO notes (id, run_id, author_node_id, scope, content, supersedes_note_id, created_at)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
        tx.execute(sql, params![note_id, node.run_id, node.id, args.scope, args.content, args.supersedes, now])?;
        let data = json!({"note_id": note_id, "run_id": node.run_id, "author_node_id": node.id,
                          "scope": args.scope, "supersedes_note_id": args.supersedes});
        append_event(tx, &node.run_id, Some(&node.id), "note_added", actor, &data, &now)?;
        Ok(output("note add", data))
    })
}

#[rustfmt::skip]
pub fn cmd_note_list(state_dir: &Path, args: NoteListArgs) -> Result<CommandOutput, VlvError> {
    let conn = open_db_existing(state_dir)?;
    let node = args.node_id.as_deref().map(|id| get_node(&conn, id)).transpose()?;
    if let Some(id) = &args.run_id {
        get_run(&conn, id)?;
        if node.as_ref().is_some_and(|node| node.run_id != *id) {
            return Err(VlvError::rule_rejected("RUN_MISMATCH", "node belongs to another run"));
        }
    }
    let run_id = args.run_id.as_deref().or_else(|| node.as_ref().map(|node| node.run_id.as_str()));
    let mut stmt = conn.prepare(
        "WITH candidates AS (
            SELECT n.*, n.rowid AS position, r.workspace, EXISTS(
                SELECT 1 FROM notes s WHERE s.run_id = n.run_id AND s.supersedes_note_id = n.id
            ) AS superseded FROM notes n JOIN runs r ON r.id = n.run_id
            WHERE (?1 IS NULL OR n.run_id = ?1)
         ) SELECT scope, workspace, json_object(
             'id', id, 'run_id', run_id, 'author_node_id', author_node_id, 'scope', scope,
             'content', content, 'supersedes_note_id', supersedes_note_id, 'created_at', created_at,
             'superseded', json(iif(superseded, 'true', 'false'))
         ) AS entry FROM candidates WHERE ?2 OR NOT superseded ORDER BY position DESC",
    )?;
    let mut rows = stmt.query(params![run_id, args.include_superseded])?;
    let (mut notes, mut total) = (Vec::<Value>::new(), 0);
    let filter = args.scope.as_deref().map(str::trim);
    while let Some(row) = rows.next()? {
        let scope: String = row.get("scope")?;
        let matches = if let Some(filter) = filter {
            let workspace: String = row.get("workspace")?;
            let workspace = Path::new(&workspace);
            let scope = scope.trim();
            scope == filter || (!filter.is_empty() && !scope.is_empty()
                && paths_overlap(&resolve_scope_path(scope, workspace), &resolve_scope_path(filter, workspace)))
        } else {
            node.as_ref().is_none_or(|node| note_matches_scope(&scope, node, &node.contract, &node.workspace))
        };
        if matches {
            total += 1;
            if notes.len() < args.limit {
                notes.push(json_column(row, "entry")?);
            }
        }
    }
    let data = json!({"total_matching": total, "notes": notes, "omitted": total - notes.len()});
    Ok(output("note list", data))
}

enum LeaseOutcome {
    Granted(CommandOutput),
    Rejected(VlvError),
}

#[rustfmt::skip]
pub fn cmd_lease(state_dir: &Path, actor: Option<&str>, args: LeaseArgs) -> Result<CommandOutput, VlvError> {
    let resource = required_text(&args.resource, "resource")?;
    if args.capacity == Some(0) {
        return Err(VlvError::usage("capacity must be at least 1"));
    }
    if args.ttl == Some(0) {
        return Err(VlvError::usage("ttl must be at least 1"));
    }
    let mut conn = open_db_existing(state_dir)?;
    match with_write_tx(&mut conn, |tx| {
        let node = get_node(tx, &args.node_id)?;
        check_cancel_or_retry(tx, actor, &node.id)?;
        if node.status != NodeStatus::Running {
            let message = format!("node {} must be running to acquire a lease", node.id);
            return Err(VlvError::rule_rejected("INVALID_STATUS", message));
        }
        let (now_ms, now) = (now_epoch_ms(), now_rfc3339());
        let expires_at_ms = args.ttl.map(|seconds| {
            i64::try_from(i128::from(now_ms) + i128::from(seconds) * 1000)
                .map_err(|_| VlvError::usage("ttl exceeds the supported timestamp range"))
        }).transpose()?;
        expire_overdue_leases(tx, &node.run_id, Some(resource), now_ms, &now)?;
        let held: Vec<(String, u32)> = query(tx,
            "SELECT holder_node_id, capacity FROM leases
             WHERE run_id = ?1 AND resource = ?2 AND status IN ('active', 'needs_verify') ORDER BY rowid",
            params![node.run_id, resource], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if held.iter().any(|(holder, _)| *holder == node.id) {
            let message = format!("node {} already holds {resource}", node.id);
            return Ok(LeaseOutcome::Rejected(VlvError::conflict(message)));
        }
        let capacity = match (held.first(), args.capacity) {
            (Some((_, cap)), Some(req)) if req != *cap => {
                let message = format!("capacity mismatch for {resource}: expected {cap}, got {req}");
                return Ok(LeaseOutcome::Rejected(VlvError::conflict(message)));
            }
            (Some((_, cap)), _) => *cap,
            (None, req) => req.unwrap_or(1),
        };
        if held.len() >= capacity as usize {
            let holders: Vec<_> = held.iter().map(|(holder, _)| holder).collect();
            let details = json!({"resource": resource, "capacity": capacity, "holders": holders});
            return Ok(LeaseOutcome::Rejected(VlvError::rule_rejected_with(
                "RESOURCE_EXHAUSTED", format!("all {capacity} slots for {resource} are held"),
                Some(details), vec![],
            )));
        }
        let lease_id = next_id(tx, "lease", "lease")?;
        let sql = "INSERT INTO leases (id, run_id, resource, capacity, holder_node_id, status, expires_at_ms, acquired_at)
                   VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?7)";
        tx.execute(sql, params![lease_id, node.run_id, resource, capacity, node.id, expires_at_ms, now])?;
        let data = json!({"lease_id": lease_id, "resource": resource, "capacity": capacity,
                          "holder_node_id": node.id, "expires_at_ms": expires_at_ms});
        append_event(tx, &node.run_id, Some(&node.id), "lease_acquired", actor, &data, &now)?;
        Ok(LeaseOutcome::Granted(output("lease", data)))
    })? {
        LeaseOutcome::Granted(result) => Ok(result),
        LeaseOutcome::Rejected(err) => Err(err),
    }
}

enum ReleaseOutcome {
    Released(CommandOutput),
    Rejected(VlvError),
}

#[rustfmt::skip]
pub fn cmd_release(state_dir: &Path, actor: Option<&str>, args: ReleaseArgs) -> Result<CommandOutput, VlvError> {
    let resource = required_text(&args.resource, "resource")?;
    let mut conn = open_db_existing(state_dir)?;
    match with_write_tx(&mut conn, |tx| {
        let node = get_node(tx, &args.node_id)?;
        check_release(tx, actor, &node, false)?;
        let (now_ms, now) = (now_epoch_ms(), now_rfc3339());
        expire_overdue_leases(tx, &node.run_id, Some(resource), now_ms, &now)?;
        let held: Vec<(String, bool)> = query(tx,
            "SELECT id, status = 'needs_verify' FROM leases WHERE run_id = ?1 AND resource = ?2
             AND holder_node_id = ?3 AND status IN ('active', 'needs_verify') ORDER BY rowid",
            params![node.run_id, resource, node.id], |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if held.is_empty() {
            let message = format!("node {} holds no lease for {resource}", node.id);
            return Ok(ReleaseOutcome::Rejected(VlvError::not_found(message)));
        }
        let has_needs_verify = held.iter().any(|(_, needs_verify)| *needs_verify);
        if has_needs_verify {
            if let Err(err) = check_release(tx, actor, &node, true) {
                return Ok(ReleaseOutcome::Rejected(err));
            }
        }
        let sql = "UPDATE leases SET status = 'released', released_at = ?1 WHERE id = ?2";
        let mut update = tx.prepare(sql)?;
        let mut lease_ids = Vec::new();
        for (id, reclaimed) in held {
            update.execute(params![now, id])?;
            let data = json!({"lease_id": id, "resource": resource,
                              "holder_node_id": node.id, "reclaimed_needs_verify": reclaimed});
            append_event(tx, &node.run_id, Some(&node.id), "lease_released", actor, &data, &now)?;
            lease_ids.push(id);
        }
        let data = json!({"lease_ids": lease_ids, "holder_node_id": node.id, "resource": resource,
                          "reclaimed_needs_verify": has_needs_verify});
        Ok(ReleaseOutcome::Released(output("release", data)))
    })? {
        ReleaseOutcome::Released(result) => Ok(result),
        ReleaseOutcome::Rejected(err) => Err(err),
    }
}
