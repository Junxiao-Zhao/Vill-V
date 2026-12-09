use std::{
    error::Error,
    path::{Path, PathBuf},
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    params, types::Type, Connection, OpenFlags, OptionalExtension, Row, Transaction,
    TransactionBehavior,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::{
    error::VlvError,
    model::{AskSummary, NodeRecord, NodeStatus, RunRecord},
};

pub const CURRENT_SCHEMA_VERSION: u32 = 1;
pub const DB_FILENAME: &str = "villv.db";
pub const BUSY_TIMEOUT_MS: u64 = 10_000;

const SCHEMA_V1: &str = "
CREATE TABLE runs (
    id TEXT PRIMARY KEY NOT NULL, root_node_id TEXT NOT NULL, workspace TEXT NOT NULL,
    notify_cmd TEXT, roles_json TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE nodes (
    id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL REFERENCES runs(id), parent_id TEXT REFERENCES nodes(id),
    depth INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('thread','worker')), role TEXT, actual_model TEXT,
    status TEXT NOT NULL CHECK(status IN ('pending','running','blocked','failed','done','cancelled')),
    gather TEXT NOT NULL, round_loop TEXT, round_index INTEGER, idempotency_key TEXT,
    spawn_fingerprint TEXT NOT NULL, contract_json TEXT NOT NULL, contract_version INTEGER NOT NULL,
    handle TEXT, workspace TEXT NOT NULL, claimed_at TEXT, picked INTEGER NOT NULL DEFAULT 0,
    last_report_json TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
    UNIQUE(parent_id, idempotency_key)
);
CREATE TABLE node_deps (
    node_id TEXT NOT NULL REFERENCES nodes(id), dep_node_id TEXT NOT NULL REFERENCES nodes(id),
    PRIMARY KEY(node_id, dep_node_id)
);
CREATE TABLE contract_revisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT, node_id TEXT NOT NULL REFERENCES nodes(id),
    version INTEGER NOT NULL, amended_by TEXT NOT NULL, actor_node_id TEXT,
    contract_json TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES runs(id),
    node_id TEXT REFERENCES nodes(id), event_type TEXT NOT NULL, actor_node_id TEXT,
    data_json TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE INDEX events_run_seq ON events(run_id, seq);
CREATE INDEX events_node_seq ON events(node_id, seq);
CREATE TABLE asks (
    id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL REFERENCES runs(id), node_id TEXT NOT NULL REFERENCES nodes(id),
    question TEXT NOT NULL, options_json TEXT NOT NULL DEFAULT '[]', context_refs_json TEXT NOT NULL DEFAULT '[]',
    blocking INTEGER NOT NULL DEFAULT 1, status TEXT NOT NULL CHECK(status IN ('open','answered','cancelled')),
    answer_text TEXT, selected_option TEXT, artifact_refs_json TEXT NOT NULL DEFAULT '[]', decision_id TEXT,
    created_at TEXT NOT NULL, answered_at TEXT
);
CREATE TABLE decisions (
    id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL REFERENCES runs(id), node_id TEXT NOT NULL REFERENCES nodes(id),
    ask_id TEXT REFERENCES asks(id), summary TEXT NOT NULL,
    scope TEXT NOT NULL CHECK(scope IN ('self','parent_contract','global')), rationale TEXT,
    artifact_refs_json TEXT NOT NULL DEFAULT '[]', affected_owner_node_id TEXT REFERENCES nodes(id), created_at TEXT NOT NULL
);
CREATE TABLE notes (
    id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL REFERENCES runs(id), author_node_id TEXT NOT NULL REFERENCES nodes(id),
    scope TEXT NOT NULL, content TEXT NOT NULL, supersedes_note_id TEXT REFERENCES notes(id), created_at TEXT NOT NULL
);
CREATE TABLE leases (
    id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL REFERENCES runs(id), resource TEXT NOT NULL,
    capacity INTEGER NOT NULL DEFAULT 1, holder_node_id TEXT NOT NULL REFERENCES nodes(id),
    status TEXT NOT NULL CHECK(status IN ('active','needs_verify','released')), expires_at_ms INTEGER,
    acquired_at TEXT NOT NULL, released_at TEXT
);
CREATE TABLE waiters (
    node_id TEXT NOT NULL REFERENCES nodes(id), waiter_id TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY(node_id, waiter_id)
);
CREATE TABLE id_counters (kind TEXT PRIMARY KEY NOT NULL, next_val INTEGER NOT NULL);
";

pub fn now_epoch_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(error) => -(error.duration().as_millis() as i64),
    }
}

pub fn now_rfc3339() -> String {
    let millis = now_epoch_ms();
    let seconds = millis.div_euclid(1000);
    let seconds_in_day = seconds.rem_euclid(86_400);
    // Convert Unix days using a March-based Gregorian year and 400-year cycles.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12 + 1;
    let year = 400 * era + year_of_era + i64::from(month < 3);
    let (hour, minute, second) = (
        seconds_in_day / 3600,
        seconds_in_day / 60 % 60,
        seconds_in_day % 60,
    );
    let fraction = millis.rem_euclid(1000);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{fraction:03}Z")
}

pub fn open_db_for_init(state_dir: &Path) -> Result<Connection, VlvError> {
    std::fs::create_dir_all(state_dir)?;
    configure(Connection::open(state_dir.join(DB_FILENAME))?)
}

pub fn open_db_existing(state_dir: &Path) -> Result<Connection, VlvError> {
    let path = state_dir.join(DB_FILENAME);
    if !path.try_exists()? {
        return Err(VlvError::not_found(format!(
            "state database {} does not exist",
            path.display()
        )));
    }
    configure(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?)
}

fn configure(mut conn: Connection) -> Result<Connection, VlvError> {
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    let version = supported_schema_version(&conn)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
    )?;
    if version < CURRENT_SCHEMA_VERSION {
        with_write_tx(&mut conn, migrate_in_tx)?;
    }
    Ok(conn)
}

fn supported_schema_version(conn: &Connection) -> Result<u32, VlvError> {
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(VlvError::rule_rejected(
            "UNSUPPORTED_SCHEMA_VERSION",
            format!(
                "database schema {version} is newer than supported schema {CURRENT_SCHEMA_VERSION}"
            ),
        ));
    }
    Ok(version)
}

pub fn with_write_tx<T, F>(conn: &mut Connection, f: F) -> Result<T, VlvError>
where
    F: FnOnce(&Transaction<'_>) -> Result<T, VlvError>,
{
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = f(&tx)?;
    tx.commit()?;
    Ok(value)
}

pub fn migrate_in_tx(tx: &Transaction<'_>) -> Result<(), VlvError> {
    if supported_schema_version(tx)? < CURRENT_SCHEMA_VERSION {
        tx.execute_batch(SCHEMA_V1)?;
        tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
    }
    Ok(())
}

pub fn next_id(tx: &Transaction<'_>, kind: &str, prefix: &str) -> Result<String, VlvError> {
    let value: i64 = tx.query_row(
        "INSERT INTO id_counters (kind, next_val) VALUES (?1, 2)
         ON CONFLICT(kind) DO UPDATE SET next_val = next_val + 1
         RETURNING next_val - 1",
        [kind],
        |row| row.get(0),
    )?;
    Ok(format!("{prefix}{value}"))
}

fn parse_column<T, E: Error + Send + Sync + 'static>(
    row: &Row<'_>,
    name: &str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> rusqlite::Result<T> {
    let index = row.as_ref().column_index(name)?;
    let value = row.get_ref(index)?.as_str().map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
    })?;
    parse(value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
    })
}

pub fn json_column<T: DeserializeOwned>(row: &Row<'_>, name: &str) -> rusqlite::Result<T> {
    parse_column(row, name, |text| serde_json::from_str(text))
}

pub fn get_run(conn: &Connection, run_id: &str) -> Result<RunRecord, VlvError> {
    conn.query_row("SELECT * FROM runs WHERE id = ?1", [run_id], |row| {
        Ok(RunRecord {
            id: row.get("id")?,
            root_node_id: row.get("root_node_id")?,
            workspace: PathBuf::from(row.get::<_, String>("workspace")?),
            notify_cmd: row.get("notify_cmd")?,
            roles: json_column(row, "roles_json")?,
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    })
    .optional()?
    .ok_or_else(|| VlvError::not_found(format!("run {run_id} does not exist")))
}

pub fn get_node(conn: &Connection, node_id: &str) -> Result<NodeRecord, VlvError> {
    conn.query_row(
        "SELECT * FROM nodes WHERE id = ?1",
        [node_id],
        node_from_row,
    )
    .optional()?
    .ok_or_else(|| VlvError::not_found(format!("node {node_id} does not exist")))
}

pub fn node_from_row(row: &Row<'_>) -> rusqlite::Result<NodeRecord> {
    use rusqlite::types::ValueRef;
    let last_report = match row.get_ref("last_report_json")? {
        ValueRef::Null => None,
        _ => Some(json_column(row, "last_report_json")?),
    };
    Ok(NodeRecord {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        parent_id: row.get("parent_id")?,
        depth: row.get("depth")?,
        kind: parse_column(row, "kind", FromStr::from_str)?,
        role: row.get("role")?,
        actual_model: row.get("actual_model")?,
        status: parse_column(row, "status", FromStr::from_str)?,
        gather: parse_column(row, "gather", FromStr::from_str)?,
        round_loop: row.get("round_loop")?,
        round_index: row.get("round_index")?,
        idempotency_key: row.get("idempotency_key")?,
        spawn_fingerprint: row.get("spawn_fingerprint")?,
        contract: json_column(row, "contract_json")?,
        contract_version: row.get("contract_version")?,
        handle: row.get("handle")?,
        workspace: PathBuf::from(row.get::<_, String>("workspace")?),
        claimed_at: row.get("claimed_at")?,
        picked: row.get("picked")?,
        last_report,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

pub fn is_ancestor(
    conn: &Connection,
    potential_ancestor: &str,
    node_id: &str,
) -> Result<bool, VlvError> {
    Ok(conn.query_row(
        "WITH RECURSIVE ancestors(id) AS (
            SELECT parent_id FROM nodes WHERE id = ?1
            UNION ALL SELECT nodes.parent_id FROM nodes JOIN ancestors USING (id)
         ) SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = ?2)",
        [node_id, potential_ancestor],
        |row| row.get(0),
    )?)
}

pub fn nearest_ancestor_thread(
    conn: &Connection,
    node_id: &str,
) -> Result<Option<String>, VlvError> {
    Ok(conn.query_row(
        "WITH RECURSIVE ancestors(id, parent_id, kind, depth) AS (
            SELECT p.id, p.parent_id, p.kind, p.depth FROM nodes n JOIN nodes p ON p.id = n.parent_id WHERE n.id = ?1
            UNION ALL SELECT p.id, p.parent_id, p.kind, p.depth FROM ancestors a JOIN nodes p ON p.id = a.parent_id
         ) SELECT id FROM ancestors WHERE kind = 'thread' ORDER BY depth DESC LIMIT 1",
        [node_id], |row| row.get(0),
    ).optional()?)
}

pub use nearest_ancestor_thread as dispatch_owner_thread;

pub fn set_node_status(
    tx: &Transaction<'_>,
    node_id: &str,
    new_status: NodeStatus,
    now: &str,
) -> Result<(), VlvError> {
    tx.execute(
        "UPDATE nodes SET status = ?1, updated_at = ?2 WHERE id = ?3",
        params![new_status.as_str(), now, node_id],
    )?;
    if new_status.is_terminal() || matches!(new_status, NodeStatus::Failed | NodeStatus::Blocked) {
        tx.execute("UPDATE leases SET status = 'released', released_at = ?1 WHERE holder_node_id = ?2 AND status = 'active'",
            params![now, node_id])?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct NodeBlockers {
    pub unsatisfied_deps: Vec<(String, NodeStatus)>,
    pub open_blocking_asks: Vec<AskSummary>,
}

impl NodeBlockers {
    pub fn is_empty(&self) -> bool {
        self.unsatisfied_deps.is_empty() && self.open_blocking_asks.is_empty()
    }
}

pub fn check_node_blockers(conn: &Connection, node_id: &str) -> Result<NodeBlockers, VlvError> {
    let mut deps = conn.prepare(
        "SELECT n.id, n.status FROM node_deps d JOIN nodes n ON n.id = d.dep_node_id
         WHERE d.node_id = ?1 AND n.status <> 'done' ORDER BY n.id",
    )?;
    let unsatisfied_deps = deps
        .query_map([node_id], |row| {
            Ok((row.get(0)?, parse_column(row, "status", FromStr::from_str)?))
        })?
        .collect::<rusqlite::Result<_>>()?;

    let mut asks = conn.prepare(
        "SELECT * FROM asks WHERE node_id = ?1 AND status = 'open' AND blocking = 1 ORDER BY created_at, id",
    )?;
    let open_blocking_asks = asks
        .query_map([node_id], ask_from_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(NodeBlockers {
        unsatisfied_deps,
        open_blocking_asks,
    })
}

pub fn ask_from_row(row: &Row<'_>) -> rusqlite::Result<AskSummary> {
    Ok(AskSummary {
        id: row.get("id")?,
        node_id: row.get("node_id")?,
        question: row.get("question")?,
        options: json_column(row, "options_json")?,
        context_refs: json_column(row, "context_refs_json")?,
        blocking: row.get("blocking")?,
        created_at: row.get("created_at")?,
    })
}

pub fn list_active_children(
    conn: &Connection,
    parent_id: &str,
    exclude_node_id: Option<&str>,
) -> Result<Vec<NodeRecord>, VlvError> {
    let mut query = conn.prepare(
        "SELECT * FROM nodes WHERE parent_id = ?1 AND status NOT IN ('done', 'cancelled')
         AND (?2 IS NULL OR id <> ?2) ORDER BY id",
    )?;
    let children = query
        .query_map(params![parent_id, exclude_node_id], node_from_row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(children)
}

pub fn append_event(
    tx: &Transaction<'_>,
    run_id: &str,
    node_id: Option<&str>,
    event_type: &str,
    actor_node_id: Option<&str>,
    data: &Value,
    now: &str,
) -> Result<i64, VlvError> {
    Ok(tx.query_row(
        "INSERT INTO events (run_id, node_id, event_type, actor_node_id, data_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING seq",
        params![
            run_id,
            node_id,
            event_type,
            actor_node_id,
            data.to_string(),
            now
        ],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn seed_node(conn: &Connection) {
        conn.execute_batch(SCHEMA_V1).unwrap();
        conn.execute_batch(
            "INSERT INTO runs (id, root_node_id, workspace, created_at, updated_at)
             VALUES ('run1', 'n1', '/work', 'now', 'now');
             INSERT INTO nodes (id, run_id, depth, kind, status, gather, spawn_fingerprint,
                                contract_json, contract_version, workspace, created_at, updated_at)
             VALUES ('n1', 'run1', 0, 'thread', 'running', 'all', '',
                     '{\"goal\":\"test\",\"scope\":\"Auth components\",\"acceptance\":\"\"}',
                     1, '/work', 'now', 'now');",
        )
        .unwrap();
    }

    #[test]
    fn locked_migration_preserves_newer_schema() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        let error = with_write_tx(&mut conn, migrate_in_tx).unwrap_err();
        assert_eq!(error.exit_code(), 3);
        assert_eq!(error.code(), "UNSUPPORTED_SCHEMA_VERSION");
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);
    }

    #[test]
    fn leaving_execution_releases_active_leases() {
        let mut conn = Connection::open_in_memory().unwrap();
        seed_node(&conn);
        for status in [
            NodeStatus::Done,
            NodeStatus::Cancelled,
            NodeStatus::Failed,
            NodeStatus::Blocked,
        ] {
            conn.execute(
                "INSERT INTO leases (id, run_id, resource, holder_node_id, status, acquired_at)
                 VALUES (?1, 'run1', 'gpu', 'n1', 'active', 'before')",
                [status.as_str()],
            )
            .unwrap();
            with_write_tx(&mut conn, |tx| set_node_status(tx, "n1", status, "now")).unwrap();
            let lease: (String, String) = conn
                .query_row(
                    "SELECT status, released_at FROM leases WHERE id = ?1",
                    [status.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(lease, ("released".into(), "now".into()));
            assert_eq!(get_node(&conn, "n1").unwrap().status, status);
        }
    }
}
