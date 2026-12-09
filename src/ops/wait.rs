use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use std::{collections::HashSet, path::Path, thread};

use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::{json, Value};

use super::{output, views::answer_action};
use crate::{
    db::{self, get_node, open_db_existing, with_write_tx},
    error::VlvError,
    guardrail::check_bind_or_event,
    model::{AskSummary, NodeRecord, WaitArgs},
    protocol::CommandOutput,
};

const WAIT_MAX_EVENTS: usize = 50;
const WAIT_POLL_MS: u64 = 500;
const WAIT_TICK_MS: u64 = 50;
const WAITER_GRACE_MS: i64 = 5_000;

#[derive(Serialize)]
struct Event {
    seq: i64,
    run_id: String,
    node_id: Option<String>,
    event_type: String,
    actor_node_id: Option<String>,
    data: Value,
    created_at: String,
}

#[derive(Default)]
struct WaitScanPage {
    node_is_terminal: bool,
    inbox: Vec<AskSummary>,
    events: Vec<Event>,
    has_more: bool,
    next_cursor: i64,
}

pub fn cmd_wait(
    state_dir: &Path,
    actor: Option<&str>,
    args: WaitArgs,
) -> Result<CommandOutput, VlvError> {
    if !(1..=WAIT_MAX_EVENTS).contains(&args.limit) {
        return Err(VlvError::usage("--limit must be between 1 and 50"));
    }
    static INTERRUPTED: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    static HANDLER: OnceLock<Result<(), ctrlc::Error>> = OnceLock::new();
    let interrupted = INTERRUPTED.get_or_init(Arc::default);
    HANDLER
        .get_or_init(|| ctrlc::set_handler(move || interrupted.store(true, SeqCst)))
        .as_ref()
        .map_err(|err| VlvError::rule_rejected("SIGNAL_HANDLER_ERROR", err.to_string()))?;
    interrupted.store(false, SeqCst);

    let mut conn = open_db_existing(state_dir)?;
    let node = get_node(&conn, &args.node_id)?;
    check_bind_or_event(&conn, actor, &node.id)?;
    if node.status.is_terminal() {
        let page = scan_page(&mut conn, &node.id, args.since, args.limit)?;
        let reason = page
            .reason(args.since == 0)
            .expect("a terminal node cannot become active");
        return Ok(wait_output(state_dir, &node.id, reason, page));
    }

    let waiter_id = with_write_tx(&mut conn, |tx| {
        let now_ms = db::now_epoch_ms();
        let expires_at: i64 =
            (i128::from(now_ms) + i128::from(args.timeout) * 1000 + i128::from(WAITER_GRACE_MS))
                .try_into()
                .map_err(|_| VlvError::usage("--timeout is too large"))?;
        db::clean_expired_waiters(tx, now_ms)?;
        let id = db::next_id(tx, "waiter", "w")?;
        let sql = "INSERT INTO waiters (node_id, waiter_id, expires_at_ms, created_at) VALUES (?1, ?2, ?3, ?4)";
        tx.execute(sql, params![node.id, id, expires_at, db::now_rfc3339()])?;
        Ok(id)
    })?;
    #[rustfmt::skip]
    let mut waiter = Waiter { conn: &mut conn, node: &node.id, id: &waiter_id, armed: true };
    let result = (|| {
        let started = Instant::now();
        let timeout = Duration::from_secs(args.timeout);
        let mut next_poll = started;
        let tick = Duration::from_millis(WAIT_TICK_MS);
        #[rustfmt::skip]
        let mut page = WaitScanPage { next_cursor: args.since, ..WaitScanPage::default() };
        let reason = loop {
            if interrupted.load(SeqCst) {
                break "interrupted";
            }
            let now = Instant::now();
            if now >= next_poll {
                maintain(waiter.conn, &node.run_id)?;
                page = scan_page(waiter.conn, &node.id, page.next_cursor, args.limit)?;
                if let Some(reason) = page.reason(args.since == 0) {
                    break reason;
                }
                next_poll = now + Duration::from_millis(WAIT_POLL_MS);
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break "timeout";
            }
            let until_poll = next_poll.saturating_duration_since(Instant::now());
            thread::sleep(tick.min(remaining).min(until_poll));
        };
        Ok::<_, VlvError>((reason, page))
    })();
    unregister_waiter(waiter.conn, &node.id, &waiter_id)?;
    waiter.armed = false;
    let (reason, page) = result?;
    Ok(wait_output(state_dir, &node.id, reason, page))
}

fn maintain(conn: &mut Connection, run_id: &str) -> Result<(), VlvError> {
    let now_ms = db::now_epoch_ms();
    if db::has_expired_waiters(conn, now_ms)? {
        with_write_tx(conn, |tx| db::clean_expired_waiters(tx, now_ms))?;
    }
    if db::has_overdue_active_leases(conn, run_id, now_ms)? {
        with_write_tx(conn, |tx| {
            db::expire_overdue_leases(tx, run_id, None, now_ms, &db::now_rfc3339())
        })?;
    }
    Ok(())
}

fn unregister_waiter(db: &mut Connection, node: &str, waiter: &str) -> Result<(), VlvError> {
    let sql = "DELETE FROM waiters WHERE node_id = ?1 AND waiter_id = ?2";
    with_write_tx(db, |tx| Ok(tx.execute(sql, params![node, waiter])?))?;
    Ok(())
}

struct Waiter<'a> {
    conn: &'a mut Connection,
    node: &'a str,
    id: &'a str,
    armed: bool,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.armed && thread::panicking() {
            if let Err(err) = unregister_waiter(self.conn, self.node, self.id) {
                eprintln!("vlv wait: waiter cleanup failed: {err}");
            }
        }
    }
}

fn scan_page(
    conn: &mut Connection,
    node_id: &str,
    scan_cursor: i64,
    limit: usize,
) -> Result<WaitScanPage, VlvError> {
    let tx = conn.transaction()?;
    let node = get_node(&tx, node_id)?;
    let inbox = db::open_asks_in_subtree(&tx, &node.id)?;
    let sql = "SELECT COALESCE(MAX(seq), 0) FROM events";
    let max_seq: i64 = tx.query_row(sql, [], |r| r.get(0))?;
    let mut events = Vec::new();
    if max_seq > scan_cursor {
        let subtree_set = db::subtree_node_ids(&tx, &node.id)?.into_iter().collect();
        let sql = "SELECT * FROM events WHERE seq > ?1 AND seq <= ?2 ORDER BY seq ASC";
        let mut stmt = tx.prepare(sql)?;
        let mut rows = stmt.query(params![scan_cursor, max_seq])?;
        while let Some(row) = rows.next()? {
            let event = Event {
                seq: row.get("seq")?,
                run_id: row.get("run_id")?,
                node_id: row.get("node_id")?,
                event_type: row.get("event_type")?,
                actor_node_id: row.get("actor_node_id")?,
                data: db::json_column(row, "data_json")?,
                created_at: row.get("created_at")?,
            };
            if is_event_relevant(&node, &subtree_set, &event) {
                events.push(event);
                if events.len() > limit {
                    break;
                }
            }
        }
    }
    let has_more = events.len() > limit;
    events.truncate(limit);
    let next_cursor = if has_more {
        events.last().unwrap().seq
    } else {
        max_seq.max(scan_cursor)
    };
    let node_is_terminal = node.status.is_terminal();
    #[rustfmt::skip]
    let page = WaitScanPage { node_is_terminal, inbox, events, has_more, next_cursor };
    Ok(page)
}

#[rustfmt::skip]
const SELF_EVENTS: &[&str] = &[
    "contract_amended", "ask_answered", "ask_created", "decision_recorded", "lease_needs_verify",
];

#[rustfmt::skip]
const DESCENDANT_EVENTS: &[&str] = &[
    "node_reported", "node_cancelled", "node_retried", "ask_created", "ask_answered",
    "contract_amended", "lease_needs_verify", "child_picked",
];

fn is_event_relevant(node: &NodeRecord, subtree_set: &HashSet<String>, ev: &Event) -> bool {
    if ev.run_id != node.run_id {
        return false;
    }
    let id = Some(node.id.as_str());
    let kind = ev.event_type.as_str();
    let local = match ev.node_id.as_deref() {
        event_id if event_id == id => SELF_EVENTS.contains(&kind),
        Some(descendant) if subtree_set.contains(descendant) => {
            DESCENDANT_EVENTS.contains(&kind)
                || (kind == "node_spawned"
                    && ev.data["ready"] == true
                    && ev.data["dispatch_owner_thread"].as_str() == id
                    && ev.data["parent_id"].as_str() != id)
        }
        _ => false,
    };
    let affected_owner = ev.data["affected_owner_node_id"].as_str();
    local
        || match kind {
            "node_cancelled" => {
                array_ids(&ev.data["cancelled_nodes"]).any(|id| subtree_set.contains(id))
            }
            "ask_answered" | "decision_recorded" => affected_owner == id,
            "node_reported" => {
                array_ids(&ev.data["unblocked_dispatch_targets"]).any(|id| id == node.id)
            }
            _ => false,
        }
}

fn array_ids(value: &Value) -> impl Iterator<Item = &str> {
    let items = value.as_array().into_iter().flatten();
    items.filter_map(Value::as_str)
}

fn wait_output(state_dir: &Path, node_id: &str, reason: &str, page: WaitScanPage) -> CommandOutput {
    let data = json!({
        "node_id": node_id, "timed_out": reason == "timeout", "interrupted": reason == "interrupted",
        "reason": reason, "events": page.events, "has_more": page.has_more,
        "next_cursor": page.next_cursor, "inbox": page.inbox,
    });
    let mut out = output("wait", data);
    let actions = page
        .inbox
        .iter()
        .map(|ask| answer_action(state_dir, &ask.id, &ask.node_id));
    out.next_actions = actions.collect();
    out
}

impl WaitScanPage {
    fn reason(&self, wake_on_existing_asks: bool) -> Option<&'static str> {
        match (self.inbox.is_empty(), self.events.is_empty()) {
            (false, false) => Some("open_asks_and_events"),
            (true, false) => Some("events"),
            (false, true) if wake_on_existing_asks => Some("open_asks"),
            _ => self.node_is_terminal.then_some("terminal"),
        }
    }
}
