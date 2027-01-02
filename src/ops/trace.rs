use super::{output, resource};
use crate::{
    db,
    error::{RuleCode, VlvError},
    model::{AskRecord, AskStatus, NodeRecord, NodeStatus, NoteRecord, TraceArgs},
    protocol::CommandOutput,
};
use rusqlite::params;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
};

fn bad(message: impl Into<String>) -> VlvError {
    VlvError::rule_rejected(RuleCode::DatabaseError, message, json!({}))
}

fn millis(s: &str) -> Result<i64, VlvError> {
    let b = s.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
        || ![0..4, 5..7, 8..10, 11..13, 14..16, 17..19, 20..23]
            .iter()
            .all(|r| b[r.clone()].iter().all(u8::is_ascii_digit))
    {
        return Err(bad(format!("invalid timestamp {s:?}")));
    }
    let number = |r: std::ops::Range<usize>| -> i64 { s[r].parse().unwrap() };
    let (year, month, day, hour, minute, second, ms) = (
        number(0..4),
        number(5..7),
        number(8..10),
        number(11..13),
        number(14..16),
        number(17..19),
        number(20..23),
    );
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&month)
        || day < 1
        || day > days[(month - 1) as usize]
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(bad(format!("invalid timestamp {s:?}")));
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Ok((((era * 146097 + doe - 719468) * 24 + hour) * 60 * 60 + minute * 60 + second) * 1000 + ms)
}

struct Event {
    seq: i64,
    node: Option<String>,
    kind: String,
    actor: Option<String>,
    at: String,
    data: Value,
    offset: i64,
}
struct Item {
    record: NodeRecord,
    key: Option<String>,
    children: Vec<String>,
    branch: Option<String>,
    deps: Vec<String>,
    intervals: Vec<Value>,
    contracts: Vec<Value>,
    reports: Vec<Value>,
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value, VlvError> {
    v.get(key)
        .ok_or_else(|| bad(format!("missing event field {key}")))
}
fn array<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, VlvError> {
    field(v, key)?
        .as_array()
        .ok_or_else(|| bad(format!("event field {key} must be an array")))
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, VlvError> {
    field(v, key)?
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| bad(format!("event field {key} must be a non-blank string")))
}
fn number(v: &Value, key: &str) -> Result<u64, VlvError> {
    field(v, key)?
        .as_u64()
        .ok_or_else(|| bad(format!("event field {key} must be an unsigned integer")))
}
fn close(item: &mut Item, e: &Event, outcome: &str, outputs: bool) {
    if let Some(i) = item.intervals.last_mut().filter(|i| i["outcome"] == "open") {
        i["end_event_seq"] = json!(e.seq);
        i["ended_at"] = json!(e.at);
        i["end_offset_ms"] = json!(e.offset);
        i["duration_ms"] = json!((e.offset - i["start_offset_ms"].as_i64().unwrap()).max(0));
        i["outcome"] = json!(outcome);
        i["has_registered_outputs"] = json!(outputs);
    }
}
fn relation(
    items: &[Item],
    index: &HashMap<String, usize>,
    node: &str,
    actor: &str,
) -> Result<(String, usize), VlvError> {
    let mut id = node;
    let mut hops = 0;
    loop {
        if id == actor {
            return Ok((if hops == 0 { "self" } else { "ancestor" }.into(), hops));
        }
        id = items[*index
            .get(id)
            .ok_or_else(|| bad("unknown node in ancestry"))?]
        .record
        .parent_id
        .as_deref()
        .ok_or_else(|| bad("actor is not an ancestor"))?;
        hops += 1;
    }
}
fn outcomes(items: &[&Item]) -> Value {
    let mut v = json!({"denominator_unit":"non_root_leaf_nodes","total_leaves":items.len(),"done_first_pass":0,"done_after_reclaim":0,"done_after_retry":0,"done_total":0,"active":0,"pending":0,"failed":0,"cancelled_unclaimed":0,"cancelled_after_claim":0});
    for n in items {
        let key = match n.record.status {
            NodeStatus::Done if n.record.retry_count > 0 => "done_after_retry",
            NodeStatus::Done if n.intervals.iter().any(|i| i["outcome"] == "reclaimed") => {
                "done_after_reclaim"
            }
            NodeStatus::Done => "done_first_pass",
            NodeStatus::Cancelled if n.intervals.is_empty() => "cancelled_unclaimed",
            NodeStatus::Cancelled => "cancelled_after_claim",
            NodeStatus::Active => "active",
            NodeStatus::Pending => "pending",
            NodeStatus::Failed => "failed",
        };
        v[key] = json!(v[key].as_u64().unwrap() + 1);
        if n.record.status == NodeStatus::Done {
            v["done_total"] = json!(v["done_total"].as_u64().unwrap() + 1);
        }
    }
    v
}
fn source(path: &Path, schema_version: i32) -> Value {
    json!({
        "state_dir": path.to_string_lossy(),
        "db_path": path.join(db::DB_FILENAME).to_string_lossy(),
        "schema_version": schema_version,
    })
}
fn interval_summary(items: &[&Item]) -> Value {
    let names = [
        "reported_done",
        "reported_failed_with_outputs",
        "reported_failed_without_outputs",
        "failed_by_ancestor",
        "cancelled",
        "reclaimed",
        "open",
    ];
    let mut by = serde_json::Map::new();
    for name in names {
        by.insert(name.into(), json!({"count":0,"duration_ms":0}));
    }
    let mut count = 0;
    let mut duration = 0;
    for i in items.iter().flat_map(|n| &n.intervals) {
        let name = i["outcome"].as_str().unwrap();
        let ms = i["duration_ms"].as_i64().unwrap();
        count += 1;
        duration += ms;
        let b = by.get_mut(name).unwrap();
        b["count"] = json!(b["count"].as_u64().unwrap() + 1);
        b["duration_ms"] = json!(b["duration_ms"].as_i64().unwrap() + ms);
    }
    json!({"scope":"non_root_leaf_claim_intervals","total_intervals":count,"total_duration_ms":duration,"by_outcome":by})
}

const TRACE_HTML_TEMPLATE: &str = include_str!("trace.html");

fn escape_html_json(snapshot: &Value) -> String {
    let mut escaped = String::new();
    for c in snapshot.to_string().chars() {
        match c {
            '<' => escaped.push_str("\\u003c"),
            '>' => escaped.push_str("\\u003e"),
            '&' => escaped.push_str("\\u0026"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            _ => escaped.push(c),
        }
    }
    escaped
}

pub fn cmd_trace(state: &Path, args: TraceArgs) -> Result<CommandOutput, VlvError> {
    let snapshot = build_trace_snapshot(state, &args.run)?;
    let Some(html_path) = args.html else {
        return Ok(output("trace", snapshot));
    };
    let (prefix, suffix) = TRACE_HTML_TEMPLATE
        .split_once("__VLV_TRACE_JSON__")
        .unwrap();
    let html = format!("{prefix}{}{suffix}", escape_html_json(&snapshot));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&html_path)
        .map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                VlvError::conflict(
                    format!(
                        "output HTML file already exists: {}; choose a new path",
                        html_path.display()
                    ),
                    json!({"path": html_path.to_string_lossy()}),
                )
            } else {
                VlvError::rule_rejected(
                    RuleCode::IoError,
                    format!(
                        "failed to create HTML output {}: {err}",
                        html_path.display()
                    ),
                    json!({"path": html_path.to_string_lossy(), "io_error": err.to_string()}),
                )
            }
        })?;
    file.write_all(html.as_bytes())
        .and_then(|_| file.flush())
        .map_err(|err| {
            VlvError::rule_rejected(
                RuleCode::IoError,
                format!(
                    "failed to write HTML output {}; newly created file may be incomplete: {err}",
                    html_path.display()
                ),
                json!({"path": html_path.to_string_lossy(), "io_error": err.to_string()}),
            )
        })?;
    let resolved = match std::fs::canonicalize(&html_path) {
        Ok(path) => path,
        Err(_) if html_path.is_absolute() => html_path,
        Err(_) => std::env::current_dir()?.join(html_path),
    };
    Ok(output(
        "trace",
        json!({
            "format": "html", "html_path": resolved.to_string_lossy(), "bytes_written": html.len(),
            "source": snapshot["source"], "observed_at": snapshot["observed_at"],
            "run": snapshot["run"], "window": snapshot["window"],
            "counts": {
                "nodes": snapshot["nodes"].as_array().unwrap().len(),
                "events": snapshot["events"].as_array().unwrap().len(),
                "notes": snapshot["notes"].as_array().unwrap().len(),
                "asks": snapshot["asks"].as_array().unwrap().len(),
                "dependencies": snapshot["dependencies"].as_array().unwrap().len(),
                "amendments": snapshot["amendments"].as_array().unwrap().len(),
                "resources": snapshot["resources"].as_array().unwrap().len(),
            }
        }),
    ))
}

fn resource_key(value: &Value) -> Option<(Option<&str>, &str)> {
    if let Some(kind) = value["target_kind"].as_str() {
        value["target_id"].as_str().map(|id| (Some(kind), id))
    } else {
        value["resource_id"].as_str().map(|id| (None, id))
    }
}

#[derive(Default)]
struct ResourceCounts {
    capacity: Option<u64>,
    active: usize,
    peak: usize,
    acquisitions: usize,
    cooldowns: usize,
}

fn build_trace_snapshot(state: &Path, run_id: &str) -> Result<Value, VlvError> {
    let mut conn = db::open_db_readonly(state)?;
    let schema_version = db::db_schema_version(&conn)?;
    let tx = conn.transaction()?;
    let run = db::get_run(&tx, run_id)?;
    let pool = resource::load_trace_pool(&tx, run_id, schema_version)?;
    let rows: Vec<(NodeRecord, Option<String>)> = db::query(
        &tx,
        "SELECT * FROM nodes WHERE run_id = ?1 ORDER BY rowid",
        [run_id],
        |r| Ok((db::node_from_row(r)?, r.get("idempotency_key")?)),
    )?;
    let deps: Vec<(String,String)> = db::query(&tx,"SELECT d.node_id,d.depends_on_node_id FROM node_deps d JOIN nodes n ON n.id=d.node_id WHERE n.run_id=?1 ORDER BY d.node_id,d.depends_on_node_id",[run_id],|r| Ok((r.get(0)?,r.get(1)?)))?;
    let asks: Vec<AskRecord> = db::query(
        &tx,
        "SELECT * FROM asks WHERE run_id=?1 ORDER BY rowid",
        [run_id],
        db::ask_from_row,
    )?;
    let notes: Vec<(NoteRecord, Option<String>)> = db::query(
        &tx,
        "SELECT n.*, s.id IS NOT NULL AS superseded, s.id AS superseded_by_note_id \
         FROM notes n LEFT JOIN notes s ON s.supersedes_note_id=n.id AND s.run_id=n.run_id \
         WHERE n.run_id=?1 ORDER BY n.rowid",
        [run_id],
        |r| Ok((db::note_from_row(r)?, r.get("superseded_by_note_id")?)),
    )?;
    let mut events: Vec<Event> = db::query(
        &tx,
        "SELECT * FROM events WHERE run_id=?1 ORDER BY seq",
        params![run_id],
        |r| {
            Ok(Event {
                seq: r.get("seq")?,
                node: r.get("node_id")?,
                kind: r.get("event_type")?,
                actor: r.get("actor_node_id")?,
                at: r.get("created_at")?,
                data: db::json_column(r, "data_json")?,
                offset: 0,
            })
        },
    )?;
    tx.commit()?;
    let last = events.last().ok_or_else(|| bad("run has no events"))?;
    let last_seq = last.seq;
    let last_at = last.at.clone();
    let start = millis(&run.created_at)?;
    let mut cutoff = start;
    let mut cutoff_at = run.created_at.clone();
    for e in &mut events {
        let ms = millis(&e.at)?;
        e.offset = ms - start;
        if ms > cutoff {
            cutoff = ms;
            cutoff_at = e.at.clone();
        }
    }
    for (n, _) in &rows {
        if let Some(claimed_at) = &n.claimed_at {
            millis(claimed_at)?;
        }
    }
    for t in rows
        .iter()
        .map(|(n, _)| &n.updated_at)
        .chain(asks.iter().map(|a| &a.created_at))
        .chain(asks.iter().filter_map(|a| a.answered_at.as_ref()))
        .chain(notes.iter().map(|(n, _)| &n.created_at))
    {
        let ms = millis(t)?;
        if ms > cutoff {
            cutoff = ms;
            cutoff_at = t.clone();
        }
    }
    let wall = (cutoff - start).max(0);
    let mut items: Vec<Item> = rows
        .into_iter()
        .map(|(record, key)| Item {
            record,
            key,
            children: vec![],
            branch: None,
            deps: vec![],
            intervals: vec![],
            contracts: vec![],
            reports: vec![],
        })
        .collect();
    let index: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(i, n)| (n.record.id.clone(), i))
        .collect();
    let root_index = *index
        .get(&run.root_node_id)
        .ok_or_else(|| bad("run root missing"))?;
    for i in 0..items.len() {
        let node = &items[i].record;
        if i == root_index {
            if node.parent_id.is_some() || node.depth != 0 {
                return Err(bad("run root must have no parent and depth zero"));
            }
        } else {
            let parent = node
                .parent_id
                .as_ref()
                .ok_or_else(|| bad("non-root node missing parent"))?;
            let pi = *index
                .get(parent)
                .ok_or_else(|| bad("node parent missing"))?;
            if node.depth.checked_sub(1) != Some(items[pi].record.depth) {
                return Err(bad("node depth must be one greater than its parent"));
            }
            let id = node.id.clone();
            items[pi].children.push(id);
        }
    }
    for i in 0..items.len() {
        let mut id = items[i].record.id.clone();
        while let Some(parent) = items[*index.get(&id).unwrap()].record.parent_id.as_ref() {
            if parent == &run.root_node_id {
                items[i].branch = Some(id.clone());
                break;
            }
            id = parent.clone();
        }
    }
    for (n, d) in &deps {
        if !index.contains_key(d) {
            return Err(bad("dependency target missing from run"));
        }
        items[*index.get(n).unwrap()].deps.push(d.clone());
    }
    let mut cancelled_asks: HashMap<String, String> = HashMap::new();
    let mut amendments = vec![];
    for e in &events {
        let id = e.node.as_ref();
        if matches!(
            e.kind.as_str(),
            "run_initialized" | "node_spawned" | "contract_amended"
        ) {
            let id = id.ok_or_else(|| bad("contract event missing node"))?;
            let version = number(&e.data, "contract_version")?;
            text(field(&e.data, "contract")?, "goal")?;
            items[*index.get(id).ok_or_else(||bad("unknown event node"))?].contracts.push(json!({"event_seq":e.seq,"contract_version":version,"event_type":e.kind,"actor_node_id":e.actor,"created_at":e.at}));
        }
        if matches!(e.kind.as_str(), "contract_amended" | "deps_amended") {
            let id = id.ok_or_else(|| bad("amendment missing node"))?;
            let actor = e
                .actor
                .as_ref()
                .ok_or_else(|| bad("amendment missing actor"))?;
            let (rel, hops) = relation(&items, &index, id, actor)?;
            amendments.push(json!({"event_seq":e.seq,"node_id":id,"actor_node_id":actor,"actor_relation":rel,"relation_hops":hops,"event_type":e.kind,"contract_version":number(&e.data,"contract_version")?,"add_after":array(&e.data,"add_after")?,"drop_after":array(&e.data,"drop_after")?,"created_at":e.at,"offset_ms":e.offset}));
        }
        if e.kind == "node_resumed" {
            let id = id.ok_or_else(|| bad("resume missing node"))?;
            let item = &mut items[*index.get(id).ok_or_else(|| bad("unknown resume node"))?];
            close(item, e, "reclaimed", false);
            item.intervals.push(json!({"attempt":number(&e.data,"attempt")?,"start_event_seq":e.seq,"started_at":e.at,"start_offset_ms":e.offset,"end_event_seq":null,"ended_at":null,"end_offset_ms":wall,"duration_ms":(wall-e.offset).max(0),"outcome":"open","has_registered_outputs":false,"ask_wait_ms":0}));
        }
        if e.kind == "node_reported" {
            let id = id.ok_or_else(|| bad("report missing node"))?;
            let report = field(&e.data, "report")?;
            text(report, "summary")?;
            let status = text(report, "status")?;
            let has = !array(report, "outputs")?.is_empty();
            let outcome = match status {
                "done" => "reported_done",
                "failed" if has => "reported_failed_with_outputs",
                "failed" => "reported_failed_without_outputs",
                _ => return Err(bad("invalid report status")),
            };
            let item = &mut items[*index.get(id).ok_or_else(|| bad("unknown report node"))?];
            item.reports.push(json!({"event_seq":e.seq,"attempt":number(&e.data,"attempt")?,"contract_version":number(&e.data,"contract_version")?,"status":status,"has_registered_outputs":has,"created_at":e.at}));
            close(item, e, outcome, has);
        }
        if e.kind == "node_failed" {
            let id = id.ok_or_else(|| bad("failure missing node"))?;
            close(
                &mut items[*index.get(id).ok_or_else(|| bad("unknown failed node"))?],
                e,
                "failed_by_ancestor",
                false,
            );
        }
        if matches!(e.kind.as_str(), "node_failed" | "node_cancelled") {
            let changes = field(&e.data, "changes")?;
            let key = if e.kind == "node_failed" {
                "cancelled_descendants"
            } else {
                "cancelled_nodes"
            };
            for n in array(changes, key)? {
                let id = n
                    .as_str()
                    .ok_or_else(|| bad("cancelled node must be a string"))?;
                close(
                    &mut items[*index.get(id).ok_or_else(|| bad("unknown cancelled node"))?],
                    e,
                    "cancelled",
                    false,
                );
            }
        }
        let cancelled = match e.kind.as_str() {
            "node_reported" => Some(array(&e.data, "cancelled_asks")?),
            "node_failed" | "node_cancelled" => {
                Some(array(field(&e.data, "changes")?, "cancelled_asks")?)
            }
            _ => None,
        };
        if let Some(ids) = cancelled {
            for a in ids {
                cancelled_asks.insert(
                    a.as_str()
                        .ok_or_else(|| bad("cancelled ask must be a string"))?
                        .to_owned(),
                    e.at.clone(),
                );
            }
        }
    }
    let mut trace_asks = vec![];
    for ask in &asks {
        let created = millis(&ask.created_at)? - start;
        let ended = match ask.status {
            AskStatus::Open => None,
            AskStatus::Answered => Some(
                ask.answered_at
                    .clone()
                    .ok_or_else(|| bad("answered ask has no answer timestamp"))?,
            ),
            AskStatus::Cancelled => Some(
                cancelled_asks
                    .get(&ask.id)
                    .cloned()
                    .ok_or_else(|| bad("cancelled ask has no cancelling event"))?,
            ),
        };
        let end = match &ended {
            Some(t) => millis(t)? - start,
            None => wall,
        };
        let mut v = serde_json::to_value(ask).unwrap();
        v["created_offset_ms"] = json!(created);
        v["ended_at"] = json!(ended);
        v["end_offset_ms"] = json!(end);
        v["wait_ms"] = json!((end - created).max(0));
        trace_asks.push(v);
    }
    for item in &mut items {
        for i in &mut item.intervals {
            let start_i = i["start_offset_ms"].as_i64().unwrap();
            let end_i = i["end_offset_ms"].as_i64().unwrap();
            let mut spans: Vec<(i64, i64)> = trace_asks
                .iter()
                .filter(|a| a["node_id"] == item.record.id && a["attempt"] == i["attempt"])
                .map(|a| {
                    (
                        a["created_offset_ms"].as_i64().unwrap().max(start_i),
                        a["end_offset_ms"].as_i64().unwrap().min(end_i),
                    )
                })
                .filter(|(a, b)| b > a)
                .collect();
            spans.sort();
            let mut sum = 0;
            let mut end = start_i;
            for (a, b) in spans {
                if b > end {
                    sum += b - a.max(end);
                    end = b;
                }
            }
            i["ask_wait_ms"] = json!(sum);
        }
    }
    let mut trace_notes = vec![];
    for (note, successor) in &notes {
        let (rel, hops) = relation(&items, &index, &note.node_id, &note.author_node_id)?;
        let mut v = serde_json::to_value(note).unwrap();
        v["superseded_by_note_id"] = json!(successor);
        v["author_relation"] = json!(rel);
        v["relation_hops"] = json!(hops);
        v["created_offset_ms"] = json!(millis(&note.created_at)? - start);
        trace_notes.push(v);
    }
    let leaves: Vec<&Item> = items
        .iter()
        .filter(|n| n.record.parent_id.is_some() && n.children.is_empty())
        .collect();
    let mut leaf_depths = BTreeSet::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut max_depth = 0;
    for n in &items {
        if n.children.is_empty() {
            leaf_depths.insert(n.record.depth);
        }
        *counts.entry(n.record.status.as_str()).or_default() += 1;
        max_depth = max_depth.max(n.record.depth);
    }
    let shape = if items.len() == 1 {
        "single_root"
    } else if max_depth == 1 {
        "flat"
    } else if leaf_depths.len() == 1 {
        "nested"
    } else {
        "mixed_depth"
    };
    let tree = json!({"shape":shape,"max_depth":max_depth,"leaf_depths":leaf_depths,"total_nodes":items.len(),"total_leaves":items.iter().filter(|n|n.children.is_empty()).count(),"non_root_nodes":items.len()-1,"non_root_leaves":leaves.len(),"status_counts":counts});
    let mut sweep = vec![];
    for n in &leaves {
        for i in &n.intervals {
            let a = i["start_offset_ms"].as_i64().unwrap();
            let b = i["end_offset_ms"].as_i64().unwrap();
            if b > a {
                sweep.push((a, 1, i["started_at"].as_str().unwrap().to_owned()));
                sweep.push((b, -1, String::new()));
            }
        }
    }
    sweep.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    let (mut active, mut peak) = (0_i64, 0_i64);
    let (mut peak_at, mut peak_offset) = (None, None);
    for (offset, delta, at) in sweep {
        active += delta;
        if active > peak {
            peak = active;
            peak_at = Some(at);
            peak_offset = Some(offset);
        }
    }
    let mut branches = vec![];
    for n in items.iter().filter(|n| n.record.depth == 1) {
        let members: Vec<&Item> = items
            .iter()
            .filter(|x| x.branch.as_deref() == Some(n.record.id.as_str()))
            .collect();
        let branch_leaves: Vec<&Item> = members
            .iter()
            .copied()
            .filter(|x| x.children.is_empty())
            .collect();
        let created = millis(&n.record.created_at)? - start;
        let is_open = !n.record.status.is_terminal();
        let end = if is_open {
            wall
        } else {
            millis(&n.record.updated_at)? - start
        };
        let ids: BTreeSet<&str> = members.iter().map(|x| x.record.id.as_str()).collect();
        branches.push(json!({
            "node_id": n.record.id,
            "idempotency_key": n.key,
            "goal": n.record.contract.goal,
            "status": n.record.status,
            "attempt": n.record.attempt,
            "contract_version": n.record.contract_version,
            "is_leaf": n.children.is_empty(),
            "descendant_count": members.len() - 1,
            "created_offset_ms": created,
            "span_end_offset_ms": end,
            "wall_ms": (end - created).max(0),
            "is_open": is_open,
            "retry_total": members.iter().map(|x|x.record.retry_count as usize).sum::<usize>(),
            "ancestor_note_count": trace_notes.iter().filter(|x|ids.contains(x["node_id"].as_str().unwrap()) && x["author_relation"]=="ancestor").count(),
            "amendment_count": amendments.iter().filter(|x|ids.contains(x["node_id"].as_str().unwrap())).count(),
            "leaf_outcomes": outcomes(&branch_leaves),
            "leaf_claim_intervals": interval_summary(&branch_leaves),
        }));
    }
    let longest = branches
        .iter()
        .max_by_key(|b| b["wall_ms"].as_i64().unwrap())
        .map(|b| json!({"node_id":b["node_id"],"wall_ms":b["wall_ms"],"is_open":b["is_open"]}));
    let mut ask_summary = json!({"total":asks.len(),"open":0,"answered":0,"cancelled":0,"wait_aggregation":"per_ask_sum","total_wait_ms":0,"answered_wait_ms":0,"open_wait_ms":0,"cancelled_wait_ms":0});
    for a in &trace_asks {
        let status = a["status"].as_str().unwrap();
        let key = format!("{status}_wait_ms");
        let ms = a["wait_ms"].as_i64().unwrap();
        ask_summary[status] = json!(ask_summary[status].as_i64().unwrap() + 1);
        ask_summary[&key] = json!(ask_summary[&key].as_i64().unwrap() + ms);
        ask_summary["total_wait_ms"] = json!(ask_summary["total_wait_ms"].as_i64().unwrap() + ms);
    }

    let trace_resources = pool
        .as_ref()
        .map_or_else(Vec::new, |pool| pool.snapshot(cutoff));
    let mut leased_holders: BTreeSet<String> = BTreeSet::new();
    let mut active_leases_by_holder: BTreeMap<String, usize> = BTreeMap::new();
    let mut open_claim_nodes: BTreeSet<String> = BTreeSet::new();
    let mut stats: BTreeMap<_, _> = trace_resources
        .iter()
        .map(|item| {
            let key = resource_key(item).expect("resource snapshot has an identity");
            (
                key,
                ResourceCounts {
                    capacity: item["capacity"].as_u64(),
                    ..ResourceCounts::default()
                },
            )
        })
        .collect();
    let mut open_cooldowns: BTreeMap<(String, String), (String, i64, String)> = BTreeMap::new();
    let mut cooldown_intervals: Vec<Value> = Vec::new();

    for e in &events {
        match e.kind.as_str() {
            "node_resumed" => {
                if let Some(nid) = &e.node {
                    open_claim_nodes.insert(nid.clone());
                    if active_leases_by_holder.get(nid).copied().unwrap_or(0) > 0 {
                        leased_holders.insert(nid.clone());
                    }
                }
            }
            "node_reported" => {
                if let Some(nid) = &e.node {
                    open_claim_nodes.remove(nid);
                }
            }
            "node_failed" => {
                if let Some(nid) = &e.node {
                    open_claim_nodes.remove(nid);
                }
                if let Some(desc) = e
                    .data
                    .get("changes")
                    .and_then(|c| c.get("cancelled_descendants"))
                    .and_then(Value::as_array)
                {
                    for nid in desc.iter().filter_map(Value::as_str) {
                        open_claim_nodes.remove(nid);
                    }
                }
            }
            "node_cancelled" => {
                if let Some(nid) = &e.node {
                    open_claim_nodes.remove(nid);
                }
                if let Some(nodes) = e
                    .data
                    .get("changes")
                    .and_then(|c| c.get("cancelled_nodes"))
                    .and_then(Value::as_array)
                {
                    for nid in nodes.iter().filter_map(Value::as_str) {
                        open_claim_nodes.remove(nid);
                    }
                }
            }
            "resource_acquired" => {
                let top_holder = e.data.get("holder_node_id").and_then(Value::as_str);
                if let Some(leases) = e.data.get("leases").and_then(Value::as_array) {
                    for l in leases {
                        if let Some(holder) = l
                            .get("holder_node_id")
                            .and_then(Value::as_str)
                            .or(top_holder)
                        {
                            *active_leases_by_holder
                                .entry(holder.to_owned())
                                .or_default() += 1;
                            if open_claim_nodes.contains(holder) {
                                leased_holders.insert(holder.to_owned());
                            }
                        }
                        if let Some(key) = resource_key(l) {
                            let count = stats.entry(key).or_default();
                            count.active += 1;
                            count.peak = count.peak.max(count.active);
                            count.acquisitions += 1;
                        }
                    }
                }
            }
            "resource_released" => {
                if let Some(leases) = e.data.get("leases").and_then(Value::as_array) {
                    for l in leases {
                        if let Some(holder) = l.get("holder_node_id").and_then(Value::as_str) {
                            let cur = active_leases_by_holder
                                .entry(holder.to_owned())
                                .or_default();
                            *cur = cur.saturating_sub(1);
                        }
                        if let Some(key) = resource_key(l) {
                            let count = stats.entry(key).or_default();
                            count.active = count.active.saturating_sub(1);
                        }
                    }
                }
            }
            "resource_cooldown" => {
                if let (Some(st), Some(sid)) = (
                    e.data.get("scope_type").and_then(Value::as_str),
                    e.data.get("scope_id").and_then(Value::as_str),
                ) {
                    let key = (st.to_owned(), sid.to_owned());
                    let reason = e
                        .data
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if let Some((prev_at, prev_off, prev_reason)) =
                        open_cooldowns.insert(key.clone(), (e.at.clone(), e.offset, reason))
                    {
                        cooldown_intervals.push(json!({
                            "scope_type": key.0,
                            "scope_id": key.1,
                            "started_at": prev_at,
                            "start_offset_ms": prev_off,
                            "ended_at": e.at,
                            "end_offset_ms": e.offset,
                            "duration_ms": (e.offset - prev_off).max(0),
                            "reason": prev_reason,
                        }));
                    }
                }
                if let Some(affected) = e.data.get("affected_resources").and_then(Value::as_array) {
                    for rid in affected.iter().filter_map(Value::as_str) {
                        let kind = (schema_version >= 5).then_some("route");
                        stats.entry((kind, rid)).or_default().cooldowns += 1;
                    }
                }
            }
            "resource_recovered" => {
                if let (Some(st), Some(sid)) = (
                    e.data.get("scope_type").and_then(Value::as_str),
                    e.data.get("scope_id").and_then(Value::as_str),
                ) {
                    if let Some((start_at, start_off, reason)) =
                        open_cooldowns.remove(&(st.to_owned(), sid.to_owned()))
                    {
                        cooldown_intervals.push(json!({
                            "scope_type": st,
                            "scope_id": sid,
                            "started_at": start_at,
                            "start_offset_ms": start_off,
                            "ended_at": e.at,
                            "end_offset_ms": e.offset,
                            "duration_ms": (e.offset - start_off).max(0),
                            "reason": reason,
                        }));
                    }
                }
            }
            _ => {}
        }
    }
    for ((st, sid), (start_at, start_off, reason)) in open_cooldowns {
        cooldown_intervals.push(json!({
            "scope_type": st,
            "scope_id": sid,
            "started_at": start_at,
            "start_offset_ms": start_off,
            "ended_at": Value::Null,
            "end_offset_ms": wall,
            "duration_ms": (wall - start_off).max(0),
            "reason": reason,
        }));
    }
    let per_resource: Vec<Value> = stats
        .into_iter()
        .map(|((kind, id), count)| {
            let mut data = json!({
                "capacity": count.capacity,
                "peak_leases": count.peak,
                "total_acquisitions": count.acquisitions,
                "cooldown_count": count.cooldowns,
            });
            if let Some(kind) = kind {
                data["target_kind"] = json!(kind);
                data["target_id"] = json!(id);
            } else {
                data["resource_id"] = json!(id);
            }
            data
        })
        .collect();
    let (active_leases, active_cooldowns) = pool.as_ref().map_or((0, 0), |pool| pool.counts());
    let unleased_claimed_leaves = leaves
        .iter()
        .filter(|n| !n.intervals.is_empty() && !leased_holders.contains(&n.record.id))
        .count();
    let resource_summary = json!({
        "configured_resources": trace_resources.len(),
        "active_leases": active_leases,
        "active_cooldowns": active_cooldowns,
        "unleased_claimed_leaves": unleased_claimed_leaves,
        "per_resource": per_resource,
        "cooldown_intervals": cooldown_intervals,
    });
    let summary = json!({
        "leaf_outcomes": outcomes(&leaves),
        "leaf_claim_intervals": interval_summary(&leaves),
        "open_claim_interval_count": items.iter().flat_map(|n|&n.intervals).filter(|i|i["outcome"]=="open").count(),
        "claim_concurrency": {
            "scope": "non_root_leaf_claim_intervals", "peak": peak,
            "peak_at": peak_at, "peak_offset_ms": peak_offset,
        },
        "longest_branch": longest,
        "asks": ask_summary,
        "notes": {
            "total": notes.len(), "active": notes.iter().filter(|(n, _)| !n.superseded).count(),
            "superseded": notes.iter().filter(|(n, _)| n.superseded).count(),
            "ancestor_mounted": trace_notes.iter().filter(|n| n["author_relation"] == "ancestor").count(),
        },
        "amendments": {
            "total": amendments.len(),
            "contract_amended": amendments.iter().filter(|a| a["event_type"] == "contract_amended").count(),
            "deps_amended": amendments.iter().filter(|a| a["event_type"] == "deps_amended").count(),
        },
        "dependencies": {"current_edges": deps.len()},
        "events": {"total": events.len()},
        "retries": {
            "total_node_retries": items.iter().map(|n| n.record.retry_count as usize).sum::<usize>(),
            "nodes_retried": items.iter().filter(|n| n.record.retry_count > 0).count(),
        },
        "resources": resource_summary,
    });
    let trace_nodes: Vec<Value> = items
        .iter()
        .map(|n| -> Result<Value, VlvError> {
            Ok(json!({
                "node_id": n.record.id,
                "run_id": n.record.run_id,
                "parent_id": n.record.parent_id,
                "depth": n.record.depth,
                "branch_id": n.branch,
                "child_ids": n.children,
                "is_root": n.record.parent_id.is_none(),
                "is_leaf": n.children.is_empty(),
                "status": n.record.status,
                "attempt": n.record.attempt,
                "retry_count": n.record.retry_count,
                "contract_version": n.record.contract_version,
                "idempotency_key": n.key,
                "contract": n.record.contract,
                "last_report": n.record.last_report,
                "last_report_attempt": n.record.last_report_attempt,
                "last_report_matches_current_attempt": n.record.last_report_attempt.map(|x| x == n.record.attempt).unwrap_or(false),
                "claimed_at": n.record.claimed_at,
                "created_at": n.record.created_at,
                "updated_at": n.record.updated_at,
                "created_offset_ms": millis(&n.record.created_at)? - start,
                "updated_offset_ms": millis(&n.record.updated_at)? - start,
                "dep_ids": n.deps,
                "claim_count": n.intervals.len(),
                "intervals": n.intervals,
                "contract_revisions": n.contracts,
                "report_revisions": n.reports,
            }))
        })
        .collect::<Result<_, _>>()?;
    let trace_events:Vec<Value>=events.iter().map(|e|json!({"event_seq":e.seq,"run_id":run.id,"node_id":e.node,"event_type":e.kind,"actor_node_id":e.actor,"created_at":e.at,"offset_ms":e.offset,"data":e.data})).collect();
    let root = &items[root_index];
    let path = std::fs::canonicalize(state).unwrap_or_else(|_| state.to_path_buf());
    Ok(json!({
        "source": source(&path, schema_version),
        "observed_at": db::now_rfc3339(),
        "run": {
            "run_id": run.id, "root_node_id": run.root_node_id,
            "root_status": root.record.status, "workspace": run.workspace,
            "max_depth": run.max_depth, "created_at": run.created_at,
        },
        "window": {
            "start_at": run.created_at, "last_event_seq": last_seq, "last_event_at": last_at,
            "cutoff_at": cutoff_at, "wall_ms": wall, "duration_unit": "ms",
        },
        "tree": tree,
        "summary": summary,
        "resources": trace_resources,
        "branches": branches,
        "nodes": trace_nodes,
        "dependencies": deps.iter().map(|(n,d)|json!({"node_id": n,"depends_on_node_id": d})).collect::<Vec<_>>(),
        "amendments": amendments,
        "asks": trace_asks,
        "notes": trace_notes,
        "events": trace_events,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_template_and_escaping() {
        assert_eq!(TRACE_HTML_TEMPLATE.matches("__VLV_TRACE_JSON__").count(), 1);
        assert!(TRACE_HTML_TEMPLATE.contains(
            "<script id=\"vlv-trace-data\" type=\"application/json\">__VLV_TRACE_JSON__</script>"
        ));
        assert!(TRACE_HTML_TEMPLATE.contains("<title>Vill-V Trace</title>"));
        let value = json!([
            "</script>",
            "</ScRiPt >",
            "</SCRIPT>",
            "<!--",
            "-->",
            "&",
            "\u{2028}\u{2029}"
        ]);
        let escaped = escape_html_json(&value);
        assert!(!escaped.contains(['<', '>', '&', '\u{2028}', '\u{2029}']));
        assert_eq!(serde_json::from_str::<Value>(&escaped).unwrap(), value);
    }
    #[cfg(unix)]
    #[test]
    fn source_handles_non_utf8_paths() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/bad-\xff"));
        let value = source(path, db::CURRENT_SCHEMA_VERSION);
        assert_eq!(value["state_dir"], "/tmp/bad-\u{fffd}");
        assert_eq!(
            value["db_path"],
            format!("/tmp/bad-\u{fffd}/{}", db::DB_FILENAME)
        );
    }
    #[test]
    fn timestamps() {
        assert!(millis(&db::now_rfc3339()).is_ok());
        assert_eq!(millis("1970-01-01T00:00:00.001Z").unwrap(), 1);
        assert!(millis("2000-02-29T00:00:00.000Z").is_ok());
        assert!(millis("2024-02-29T00:00:00.000Z").is_ok());
        assert!(millis("2023-02-29T00:00:00.000Z").is_err());
        assert!(millis("2024-01-01T00:00:00Z").is_err());
    }
}
