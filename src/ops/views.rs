use std::{collections::HashMap, fmt::Write, path::Path};

use rusqlite::{params, types::ValueRef, Connection, Row};
use serde_json::{json, Map, Value};

use super::output;
use crate::{
    db::{get_node, get_run, json_column, open_db_existing, query, SUBTREE_CTE},
    error::VlvError,
    model::{ExportArgs, ExportFormat, InboxArgs, TreeArgs},
    protocol::{format_answer_command, CommandOutput, NextAction},
};

pub fn cmd_tree(state_dir: &Path, args: TreeArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = open_db_existing(state_dir)?;
    let tx = conn.transaction()?;
    let (node, run) = (args.node_id.as_deref(), args.run_id.as_deref());
    check_scope(&tx, node, run)?;
    let sql = format!(
        "{SUBTREE_CTE} SELECT n.id, n.parent_id, n.kind, n.role, n.actual_model, n.status,
                n.gather, n.round_loop, n.round_index, n.picked, n.handle,
                json_extract(n.contract_json, '$.goal') AS goal,
                (SELECT json_group_array(dep_node_id) FROM node_deps WHERE node_id = n.id) AS deps_json,
                (SELECT COUNT(*) FROM asks WHERE node_id = n.id AND status = 'open') AS open_asks_count,
                (SELECT json_group_array(json_object('id', id, 'resource', resource, 'capacity', capacity,
                            'status', status, 'expires_at_ms', expires_at_ms))
                 FROM leases WHERE holder_node_id = n.id AND status IN ('active', 'needs_verify')) AS active_leases_json
         FROM nodes n WHERE (?1 IS NULL OR n.id IN subtree) AND (?2 IS NULL OR n.run_id = ?2)
         ORDER BY n.depth DESC, n.id"
    );
    let rows = query(&tx, &sql, params![node, run], row_json)?;
    tx.commit()?;
    let mut counts = HashMap::new();
    for row in &rows {
        *counts.entry(text(&row["status"]).to_owned()).or_insert(0) += 1;
    }
    let tree = forest(rows, node);
    let mut human = String::new();
    render_tree(&tree, "", true, &mut human);
    let mut out = output("tree", json!({"tree": tree, "status_counts": counts}));
    out.human_override = Some(human.trim_end_matches('\n').to_owned());
    Ok(out)
}

pub fn cmd_inbox(state_dir: &Path, args: InboxArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = open_db_existing(state_dir)?;
    let tx = conn.transaction()?;
    let (node, run) = (args.node_id.as_deref(), args.run_id.as_deref());
    check_scope(&tx, node, run)?;
    let sql = format!(
        "{SUBTREE_CTE} SELECT a.*, n.status AS node_status,
                json_extract(n.contract_json, '$.goal') AS node_goal
         FROM asks a JOIN nodes n ON n.id = a.node_id
         WHERE (?1 IS NULL OR a.node_id IN subtree) AND (?2 IS NULL OR a.run_id = ?2)
               AND (?3 OR a.status = 'open') ORDER BY a.created_at, a.id"
    );
    let asks = query(&tx, &sql, params![node, run, args.all], row_json)?;
    tx.commit()?;
    let mut out = output("inbox", json!({"asks": asks}));
    out.next_actions = asks
        .iter()
        .filter(|ask| ask["status"] == "open")
        .map(|ask| answer_action(state_dir, text(&ask["id"]), text(&ask["node_id"])))
        .collect();
    Ok(out)
}

fn check_scope(db: &Connection, node: Option<&str>, run: Option<&str>) -> Result<(), VlvError> {
    run.map(|id| get_run(db, id)).transpose()?;
    let node = node.map(|id| get_node(db, id)).transpose()?;
    if let (Some(run), Some(node)) = (run, node) {
        if node.run_id != run {
            let message = format!("node {} belongs to run {}", node.id, node.run_id);
            return Err(VlvError::rule_rejected("RUN_MISMATCH", message));
        }
    }
    Ok(())
}

pub(crate) fn answer_action(state_dir: &Path, ask_id: &str, node_id: &str) -> NextAction {
    NextAction {
        kind: "answer".into(),
        node_id: Some(node_id.into()),
        target_thread_id: None,
        handle: None,
        reason: format!("answer open ask {ask_id}"),
        command: Some(format_answer_command(ask_id, state_dir)),
    }
}

pub fn cmd_export(state_dir: &Path, args: ExportArgs) -> Result<CommandOutput, VlvError> {
    let mut conn = open_db_existing(state_dir)?;
    let tx = conn.transaction()?;
    let run = args.run_id.as_deref();
    check_scope(&tx, None, run)?;
    let mut snapshot = Map::new();
    let node_scope = "node_id IN (SELECT id FROM nodes WHERE run_id = ?1)";
    for (table, scope, order) in [
        ("runs", "id = ?1", "id"),
        ("nodes", "run_id = ?1", "depth DESC, id"),
        ("node_deps", node_scope, "node_id, dep_node_id"),
        ("contract_revisions", node_scope, "id"),
        ("events", "run_id = ?1", "seq"),
        ("asks", "run_id = ?1", "id"),
        ("decisions", "run_id = ?1", "id"),
        ("notes", "run_id = ?1", "id"),
        ("leases", "run_id = ?1", "id"),
    ] {
        let sql = format!("SELECT * FROM {table} WHERE (?1 IS NULL OR {scope}) ORDER BY {order}");
        let rows = query(&tx, &sql, [run], row_json)?;
        snapshot.insert(table.into(), Value::Array(rows));
    }
    tx.commit()?;
    let snapshot = Value::Object(snapshot);
    let format = args.format.as_str();
    let raw = match args.format {
        ExportFormat::Json if args.out.is_none() => return Ok(output("export", snapshot)),
        ExportFormat::Json => snapshot.to_string(),
        ExportFormat::Markdown => render_markdown(&snapshot),
    };
    if let Some(path) = &args.out {
        std::fs::write(path, &raw)?;
        let data = json!({"format": format, "written_path": path, "bytes": raw.len()});
        return Ok(output("export", data));
    }
    let mut out = output("export", json!({"format": format, "markdown": raw}));
    out.human_override = Some(raw.trim_end_matches('\n').into());
    Ok(out)
}

fn row_json(row: &Row<'_>) -> rusqlite::Result<Value> {
    let mut data = Map::new();
    for (i, name) in row.as_ref().column_names().into_iter().enumerate() {
        let key = name.strip_suffix("_json");
        let value = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            _ if key.is_some() => json_column(row, name)?,
            ValueRef::Integer(n) if matches!(name, "blocking" | "picked") => json!(n != 0),
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(n) => json!(n),
            _ => json!(row.get::<_, String>(i)?),
        };
        data.insert(key.unwrap_or(name).into(), value);
    }
    Ok(Value::Object(data))
}

fn forest(rows: Vec<Value>, root: Option<&str>) -> Vec<Value> {
    let mut children = HashMap::<Option<String>, Vec<Value>>::new();
    for mut row in rows {
        let id = text(&row["id"]);
        let parent = row["parent_id"].as_str().filter(|_| root != Some(id));
        let parent = parent.map(str::to_owned);
        row["children"] = Value::Array(children.remove(&Some(id.to_owned())).unwrap_or_default());
        children.entry(parent).or_default().push(row);
    }
    children.remove(&None).unwrap_or_default()
}

fn render_tree(nodes: &[Value], prefix: &str, roots: bool, out: &mut String) {
    for (i, node) in nodes.iter().enumerate() {
        let last = i + 1 == nodes.len();
        let (branch, indent) = match (roots, last) {
            (true, _) => ("", ""),
            (false, true) => ("└─ ", "   "),
            (false, false) => ("├─ ", "│  "),
        };
        let goal = text(&node["goal"]).replace('\n', " ");
        let (id, status) = (text(&node["id"]), text(&node["status"]));
        writeln!(out, "{prefix}{branch}{id} [{status}] {goal}").unwrap();
        let prefix = format!("{prefix}{indent}");
        render_tree(array(&node["children"]), &prefix, false, out);
    }
}

#[rustfmt::skip]
const MARKDOWN_SECTIONS: &[(&str, &str, &[&str])] = &[
    ("Contract Revisions", "contract_revisions", &["node_id", "version", "amended_by", "contract"]),
    ("Decisions", "decisions", &["id", "node_id", "scope", "summary", "rationale"]),
    ("Asks", "asks", &["id", "node_id", "status", "question", "answer_text"]),
    ("Notes", "notes", &["id", "author_node_id", "scope", "content"]),
    ("Leases", "leases", &["id", "resource", "holder_node_id", "status"]),
    ("Recent Events", "events", &["seq", "node_id", "event_type", "created_at"]),
];

fn render_markdown(snapshot: &Value) -> String {
    let mut out = String::from("# villv export\n\n## Runs\n\n");
    for run in array(&snapshot["runs"]) {
        writeln!(out, "- {} · {}", text(&run["id"]), text(&run["workspace"])).unwrap();
    }
    let nodes = array(&snapshot["nodes"]).iter().map(|node| json!({
        "id": node["id"], "parent_id": node["parent_id"], "status": node["status"], "goal": node["contract"]["goal"],
    })).collect();
    out.push_str("\n## Node Tree\n\n```text\n");
    render_tree(&forest(nodes, None), "", true, &mut out);
    out.push_str("```\n");
    for &(title, key, fields) in MARKDOWN_SECTIONS {
        write!(out, "\n## {title}\n\n").unwrap();
        let rows = array(&snapshot[key]);
        let rows = match key {
            "events" => &rows[rows.len().saturating_sub(20)..],
            _ => rows,
        };
        for row in rows {
            let details = fields
                .iter()
                .map(|key| &row[key])
                .filter(|value| !value.is_null())
                .map(|value| match value {
                    Value::String(s) => s.replace('\n', " "),
                    value => value.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" · ");
            writeln!(out, "- {details}").unwrap();
        }
    }
    out
}

fn text(value: &Value) -> &str {
    value.as_str().expect("view field must be a string")
}
fn array(value: &Value) -> &[Value] {
    value.as_array().expect("view field must be an array")
}
