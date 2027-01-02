use std::{
    io,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rusqlite::params;
use serde_json::json;

use super::{check_run_scope, output, required_text, warning};
use crate::{
    db,
    error::{RuleCode, VlvError},
    guardrail::{authorize_write, require_status, WriteAction},
    model::{AnswerArgs, AskArgs, AskStatus, NodeStatus, NoteAddArgs, NoteListArgs, NoteScope},
    protocol::{format_command, CommandOutput},
};

pub fn cmd_ask(
    state_dir: &Path,
    actor: Option<&str>,
    args: AskArgs,
) -> Result<CommandOutput, VlvError> {
    required_text(&args.question, "--question")?;
    let mut conn = db::open_db_existing(state_dir)?;
    let (mut result, run, ask_id) = db::with_write_tx(&mut conn, |tx| {
        let node = db::get_node(tx, &args.node)?;
        let run = db::get_run(tx, &node.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::AskSelf,
        )?;

        let ask_id = db::next_id(tx, "ask")?;
        let now = db::now_rfc3339();
        tx.execute(
            "INSERT INTO asks(id, run_id, node_id, attempt, status, question, options_json, context_refs_json, created_at)
             VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6, ?7, ?8)",
            params![ask_id, run.id, node.id, node.attempt, args.question,
                json!(args.options).to_string(), json!(args.context_refs).to_string(), now],
        )?;
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "ask_created",
            Some(&actor.id),
            &json!({"ask_id": ask_id, "attempt": node.attempt, "question": args.question,
                "options": args.options, "context_refs": args.context_refs}),
            &now,
        )?;
        let result = output(
            "ask",
            json!({
                "ask_id": ask_id, "node_id": node.id, "attempt": node.attempt, "status": AskStatus::Open,
                "event_seq": event_seq,
            }),
        );
        Ok((result, run, ask_id))
    })?;

    let command = run.notify_cmd.or_else(|| {
        std::env::var("VLV_NOTIFY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    let mut succeeded = false;
    if let Some(cmd) = &command {
        match notify(cmd, state_dir, &ask_id, &run.id, &args) {
            Ok(()) => succeeded = true,
            Err(err) => result.warnings.push(warning(
                crate::protocol::WarningCode::NotifyHookFailed,
                format!("ask {ask_id} was persisted before notification (do not re-ask; if still awaiting an answer, keep node active and end this turn); notification hook failed: {err}"),
            )),
        }
    }
    result.data["notify_triggered"] = json!(command.is_some());
    result.data["notify_succeeded"] = json!(succeeded);
    Ok(result)
}

fn notify(cmd: &str, state: &Path, ask_id: &str, run_id: &str, args: &AskArgs) -> io::Result<()> {
    #[cfg(windows)]
    let (shell, flag) = ("cmd", "/C");
    #[cfg(not(windows))]
    let (shell, flag) = ("sh", "-c");
    let mut command = Command::new(shell);
    command
        .args([flag, cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("VLV_ASK_ID", ask_id)
        .env("VLV_NODE_ID", &args.node)
        .env("VLV_RUN_ID", run_id)
        .env("VLV_QUESTION", &args.question)
        .env("VLV_STATE", state);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("exited with {status}")))
            };
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let timeout = "timed out after 5 seconds";
            return Err(io::Error::other(match terminate_notify(&mut child) {
                Ok(()) => timeout.into(),
                Err(err) => format!("{timeout}; cleanup failed: {err}"),
            }));
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

fn terminate_notify(child: &mut Child) -> io::Result<()> {
    let pid = child.id();
    #[cfg(unix)]
    let group_kill = Command::new("kill")
        .args(["-9", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(windows)]
    let group_kill = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let group_kill = group_kill.and_then(|status| {
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "process tree termination exited with {status}"
            )))
        }
    });

    let fallback = if group_kill.is_err() {
        child.kill()
    } else {
        Ok(())
    };
    let reap = child.wait();
    match (group_kill, fallback, reap) {
        (Ok(()), Ok(()), Ok(_)) => Ok(()),
        (group, fallback, reap) => {
            let errors: Vec<_> = [group.err(), fallback.err(), reap.err()]
                .into_iter()
                .flatten()
                .map(|err| err.to_string())
                .collect();
            Err(io::Error::other(errors.join(", ")))
        }
    }
}

pub fn cmd_answer(
    state_dir: &Path,
    actor: Option<&str>,
    args: AnswerArgs,
) -> Result<CommandOutput, VlvError> {
    required_text(&args.text, "--text")?;
    let mut conn = db::open_db_existing(state_dir)?;
    db::with_write_tx(&mut conn, |tx| {
        let ask = db::get_ask(tx, &args.ask_id)?;
        let node = db::get_node(tx, &ask.node_id)?;
        let run = db::get_run(tx, &ask.run_id)?;
        let actor = authorize_write(
            tx,
            state_dir,
            actor,
            args.attempt,
            &run,
            Some(&node),
            WriteAction::Answer(&ask.id),
        )?;
        if ask.status != AskStatus::Open {
            let show_cmd = format_command(state_dir, &format!("show {}", ask.node_id));
            return Err(VlvError::conflict(
                format!(
                    "ask {} is already {}; use {show_cmd} to inspect it and answer an open ask",
                    ask.id,
                    ask.status.as_str(),
                ),
                json!({"ask_id": ask.id, "status": ask.status, "node_id": ask.node_id}),
            ));
        }

        let now = db::now_rfc3339();
        tx.execute(
            "UPDATE asks SET status = 'answered', answer_text = ?1, selected_option = ?2,
                             artifact_refs_json = ?3, rationale = ?4, answered_at = ?5 WHERE id = ?6",
            params![args.text, args.option, json!(args.artifacts).to_string(), args.rationale, now, ask.id],
        )?;
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&ask.node_id),
            "ask_answered",
            Some(&actor.id),
            &json!({"ask_id": ask.id, "attempt": ask.attempt, "answer_text": args.text, "selected_option": args.option,
                "artifact_refs": args.artifacts, "rationale": args.rationale}),
            &now,
        )?;
        Ok(output(
            "answer",
            json!({
                "ask_id": ask.id, "node_id": ask.node_id, "status": AskStatus::Answered, "event_seq": event_seq,
            }),
        ))
    })
}

pub fn cmd_note_add(
    state_dir: &Path,
    actor: Option<&str>,
    args: NoteAddArgs,
) -> Result<CommandOutput, VlvError> {
    required_text(&args.content, "--content")?;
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
            WriteAction::NoteAdd,
        )?;
        let is_root = actor.id == run.root_node_id;
        let terminal_override =
            is_root && args.scope == NoteScope::Run && args.supersedes.is_some();
        if !terminal_override {
            require_status(
                &node,
                state_dir,
                "note add",
                &[NodeStatus::Pending, NodeStatus::Active, NodeStatus::Failed],
            )?;
        }

        if let Some(id) = &args.supersedes {
            let old = db::get_note(tx, id)?;
            let details = json!({
                "note_id": id,
                "node_id": node.id,
                "note_run_id": old.run_id,
                "target_run_id": run.id,
                "note_node_id": old.node_id,
                "note_scope": old.scope,
                "scope": args.scope,
                "author_node_id": old.author_node_id,
                "actor_id": actor.id,
            });
            if old.run_id != run.id {
                return Err(VlvError::rule_rejected(
                    RuleCode::GuardrailViolation,
                    format!(
                        "note {id} belongs to run {}, not {}; cannot supersede a note across runs",
                        old.run_id, run.id
                    ),
                    details,
                ));
            }
            if !is_root && actor.id != old.author_node_id {
                return Err(VlvError::rule_rejected(
                    RuleCode::GuardrailViolation,
                    format!(
                        "actor {} cannot supersede note {id} by {}; have the original author or root update the note",
                        actor.id, old.author_node_id
                    ),
                    details,
                ));
            }
            if old.node_id != node.id || old.scope != args.scope {
                return Err(VlvError::rule_rejected(
                    RuleCode::GuardrailViolation,
                    format!(
                        "note {id} is mounted on {} with scope {}; supersede it on the same node and scope",
                        old.node_id,
                        old.scope.as_str()
                    ),
                    details,
                ));
            }
            if old.superseded {
                let list_cmd = format_command(
                    state_dir,
                    &format!(
                        "note list --node {} --scope {}",
                        old.node_id,
                        old.scope.as_str()
                    ),
                );
                return Err(VlvError::conflict(
                    format!("note {id} has already been superseded; use {list_cmd} (in run {}) to find the latest note", old.run_id),
                    details,
                ));
            }
        }

        let note_id = db::next_id(tx, "note")?;
        let now = db::now_rfc3339();
        tx.execute(
            "INSERT INTO notes(id, run_id, node_id, author_node_id, scope, topic, content, supersedes_note_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![note_id, run.id, node.id, actor.id, args.scope.as_str(), args.topic,
                args.content, args.supersedes, now],
        )?;
        let mut data = json!({"note_id": note_id, "run_id": run.id, "node_id": node.id,
            "author_node_id": actor.id, "scope": args.scope, "topic": args.topic,
            "supersedes_note_id": args.supersedes});
        let event_seq = db::append_event(
            tx,
            &run.id,
            Some(&node.id),
            "note_added",
            Some(&actor.id),
            &data,
            &now,
        )?;
        data["event_seq"] = json!(event_seq);
        let mut result = output("note add", data);
        if is_root && actor.id != node.id && args.scope == NoteScope::Run {
            result.warnings.push(warning(
                crate::protocol::WarningCode::RootRunNoteOnChild,
                format!(
                    "note {note_id} is attached to {} and is visible across run {}",
                    node.id, run.id
                ),
            ));
        }
        Ok(result)
    })
}

pub fn cmd_note_list(state_dir: &Path, args: NoteListArgs) -> Result<CommandOutput, VlvError> {
    if args.scope == Some(NoteScope::Subtree) && args.node.is_none() {
        return Err(VlvError::usage(
            "--scope subtree requires --node <node_id>; pass --node <node_id> or omit --scope (passing --run <run_id> if multiple runs are active) to list run-scoped notes",
            json!({"argument": "--node"}),
        ));
    }
    let mut conn = db::open_db_readonly(state_dir)?;
    let tx = conn.transaction()?;
    let node = args
        .node
        .as_deref()
        .map(|id| db::get_node(&tx, id))
        .transpose()?;
    let run = args.run.as_deref();
    if let Some(id) = run {
        db::get_run(&tx, id)?;
    }
    check_run_scope(node.as_ref(), run)?;
    let topic = args.topic.as_deref();
    let page = if let Some(node) = &node {
        db::applicable_notes_for_node(
            &tx,
            node,
            args.scope,
            topic,
            args.include_superseded,
            args.limit,
        )?
    } else {
        let run_id = if let Some(id) = run {
            Some(id.to_owned())
        } else {
            let roots = db::list_run_roots(&tx, false, None)?;
            match roots.as_slice() {
                [] => None,
                [root] => Some(root.run_id.clone()),
                _ => {
                    return Err(VlvError::rule_rejected(
                        RuleCode::AmbiguousActiveRun,
                        format!("{} runs are active; use --run to select one", roots.len()),
                        json!({"candidate_roots": roots}),
                    ))
                }
            }
        };
        match run_id {
            Some(id) => db::list_notes(
                &tx,
                None,
                &id,
                args.scope,
                topic,
                args.include_superseded,
                args.limit,
            )?,
            None => db::NotesPage {
                notes: Vec::new(),
                omitted: 0,
            },
        }
    };
    tx.commit()?;
    let total_matching = page.notes.len() + page.omitted;
    let mut result = output(
        "note list",
        json!({
            "total_matching": total_matching, "notes": page.notes, "omitted_notes": page.omitted,
        }),
    );
    if page.omitted > 0 {
        result.warnings.push(warning(
            crate::protocol::WarningCode::NotesTruncated,
            format!(
                "{} note(s) omitted; pass --limit {total_matching} or filter by --topic",
                page.omitted
            ),
        ));
    }
    Ok(result)
}
