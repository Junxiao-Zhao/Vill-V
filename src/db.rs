use std::{
    collections::{HashMap, VecDeque},
    error::Error,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    params, types::Type, Connection, OpenFlags, OptionalExtension, Params, Row, Transaction,
    TransactionBehavior,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    error::{RuleCode, VlvError},
    model::{AskRecord, NodeRecord, NodeStatus, NoteIndex, NoteRecord, NoteScope, RunRecord},
};

pub const CURRENT_SCHEMA_VERSION: i32 = 5;
pub const MIN_READONLY_SCHEMA_VERSION: i32 = 3;
pub const DB_FILENAME: &str = "villv.db";
pub const BUSY_TIMEOUT_MS: u64 = 10_000;
/// Maximum timestamp representable with a 4-digit RFC3339 year (`9999-12-31T23:59:59.999Z`).
pub const MAX_RFC3339_EPOCH_MS: i64 = 253_402_300_799_999;

const SCHEMA_V5: &str = "
CREATE TABLE runs (
    id TEXT PRIMARY KEY NOT NULL,
    root_node_id TEXT NOT NULL,
    workspace TEXT NOT NULL,
    max_depth INTEGER NULL,
    notify_cmd TEXT,
    tier_order_json TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE nodes (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs(id),
    parent_id TEXT REFERENCES nodes(id),
    depth INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','active','done','failed','cancelled')),
    attempt INTEGER NOT NULL DEFAULT 0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    contract_version INTEGER NOT NULL DEFAULT 1,
    contract_json TEXT NOT NULL,
    idempotency_key TEXT,
    last_report_json TEXT,
    last_report_attempt INTEGER,
    claimed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX nodes_parent_key ON nodes(parent_id, idempotency_key)
    WHERE idempotency_key IS NOT NULL AND status <> 'cancelled';
CREATE INDEX nodes_run_parent_status ON nodes(run_id, parent_id, status);
CREATE TABLE node_deps (
    node_id TEXT NOT NULL REFERENCES nodes(id),
    depends_on_node_id TEXT NOT NULL REFERENCES nodes(id),
    PRIMARY KEY(node_id, depends_on_node_id)
);
CREATE INDEX node_deps_reverse ON node_deps(depends_on_node_id);
CREATE TABLE asks (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs(id),
    node_id TEXT NOT NULL REFERENCES nodes(id),
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('open','answered','cancelled')),
    question TEXT NOT NULL,
    options_json TEXT NOT NULL DEFAULT '[]',
    context_refs_json TEXT NOT NULL DEFAULT '[]',
    answer_text TEXT,
    selected_option TEXT,
    artifact_refs_json TEXT NOT NULL DEFAULT '[]',
    rationale TEXT,
    created_at TEXT NOT NULL,
    answered_at TEXT
);
CREATE INDEX asks_run_status ON asks(run_id, status);
CREATE INDEX asks_node_status ON asks(node_id, status);
CREATE INDEX asks_node_attempt_status ON asks(node_id, attempt, status);
CREATE TABLE notes (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs(id),
    node_id TEXT NOT NULL REFERENCES nodes(id),
    author_node_id TEXT NOT NULL REFERENCES nodes(id),
    scope TEXT NOT NULL CHECK(scope IN ('run','subtree')),
    topic TEXT,
    content TEXT NOT NULL,
    supersedes_note_id TEXT REFERENCES notes(id),
    created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX notes_supersedes ON notes(supersedes_note_id)
    WHERE supersedes_note_id IS NOT NULL;
CREATE INDEX notes_run_scope_node ON notes(run_id, scope, node_id);
CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL REFERENCES runs(id),
    node_id TEXT REFERENCES nodes(id),
    event_type TEXT NOT NULL,
    actor_node_id TEXT,
    data_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX events_run_seq ON events(run_id, seq);
CREATE INDEX events_node_seq ON events(node_id, seq);
CREATE TABLE id_counters (
    prefix TEXT PRIMARY KEY NOT NULL,
    next_val INTEGER NOT NULL
);
CREATE TABLE resource_quota_groups (
    run_id TEXT NOT NULL REFERENCES runs(id),
    quota_group TEXT NOT NULL,
    provider_id TEXT,
    weight REAL NOT NULL CHECK(weight > 0),
    disabled INTEGER NOT NULL CHECK(disabled IN (0,1)),
    effort_key TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, quota_group)
);
CREATE TABLE resource_routes (
    run_id TEXT NOT NULL REFERENCES runs(id),
    route_id TEXT NOT NULL,
    quota_group TEXT NOT NULL,
    model_id TEXT NOT NULL,
    dispatch_model TEXT NOT NULL,
    tier TEXT,
    cost_factor REAL NOT NULL CHECK(cost_factor > 0),
    scarce INTEGER NOT NULL CHECK(scarce IN (0,1)),
    capacity INTEGER NOT NULL CHECK(capacity >= 1),
    role_filter_mode TEXT NOT NULL CHECK(role_filter_mode IN ('none','allowlist','denylist')),
    role_patterns_json TEXT NOT NULL,
    options_json TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, route_id),
    FOREIGN KEY (run_id, quota_group) REFERENCES resource_quota_groups(run_id, quota_group)
);
CREATE TABLE resource_slots (
    run_id TEXT NOT NULL REFERENCES runs(id),
    slot_id TEXT NOT NULL,
    capacity INTEGER NOT NULL CHECK(capacity >= 1),
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, slot_id)
);
CREATE TABLE resource_cooldowns (
    run_id TEXT NOT NULL REFERENCES runs(id),
    scope_type TEXT NOT NULL CHECK(scope_type IN ('route','quota_group','provider')),
    scope_id TEXT NOT NULL,
    health_state TEXT NOT NULL CHECK(health_state IN ('cooldown','probing')),
    cooldown_until TEXT NOT NULL,
    reason TEXT NOT NULL,
    evidence TEXT,
    actor_node_id TEXT NOT NULL REFERENCES nodes(id),
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, scope_type, scope_id)
);
CREATE TABLE resource_roles (
    run_id TEXT NOT NULL REFERENCES runs(id),
    role_name TEXT NOT NULL,
    min_tier TEXT,
    prefer_json TEXT NOT NULL DEFAULT '[]',
    recommended_effort TEXT,
    allow_scarce INTEGER NOT NULL DEFAULT 0 CHECK(allow_scarce IN (0,1)),
    overrides_json TEXT NOT NULL DEFAULT '{}',
    on_exhausted TEXT NOT NULL DEFAULT 'pause_wait'
        CHECK(on_exhausted IN ('pause_wait','escalate')),
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, role_name)
);
CREATE TABLE resource_route_leases (
    lease_id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs(id),
    route_id TEXT NOT NULL,
    holder_node_id TEXT NOT NULL REFERENCES nodes(id),
    holder_attempt INTEGER NOT NULL,
    acquired_by_node_id TEXT NOT NULL REFERENCES nodes(id),
    acquired_at TEXT NOT NULL,
    FOREIGN KEY (run_id, route_id) REFERENCES resource_routes(run_id, route_id),
    UNIQUE (run_id, holder_node_id)
);
CREATE TABLE resource_slot_leases (
    lease_id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES runs(id),
    slot_id TEXT NOT NULL,
    holder_node_id TEXT NOT NULL REFERENCES nodes(id),
    holder_attempt INTEGER NOT NULL,
    acquired_by_node_id TEXT NOT NULL REFERENCES nodes(id),
    acquired_at TEXT NOT NULL,
    FOREIGN KEY (run_id, slot_id) REFERENCES resource_slots(run_id, slot_id),
    UNIQUE (run_id, slot_id, holder_node_id)
);
";

fn user_version(conn: &Connection) -> rusqlite::Result<i32> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

pub fn db_schema_version(conn: &Connection) -> Result<i32, VlvError> {
    Ok(user_version(conn)?)
}

fn unsupported_schema(found_version: i32, reason: &str) -> VlvError {
    VlvError::rule_rejected(
        RuleCode::UnsupportedSchemaVersion,
        format!("{reason}; use an existing schema v{CURRENT_SCHEMA_VERSION} state directory or run vlv init in a fresh directory"),
        json!({"found_version": found_version, "supported_version": CURRENT_SCHEMA_VERSION}),
    )
}

fn require_write_schema(found: i32) -> Result<(), VlvError> {
    if found != CURRENT_SCHEMA_VERSION {
        return Err(unsupported_schema(
            found,
            &format!("database schema version is {found}"),
        ));
    }
    Ok(())
}

fn require_readonly_schema(found: i32) -> Result<(), VlvError> {
    if !(MIN_READONLY_SCHEMA_VERSION..=CURRENT_SCHEMA_VERSION).contains(&found) {
        return Err(unsupported_schema(
            found,
            &format!("database schema version is {found}"),
        ));
    }
    Ok(())
}

pub fn open_db_for_init(state_dir: &Path) -> Result<Connection, VlvError> {
    std::fs::create_dir_all(state_dir)?;
    let mut conn = Connection::open(state_dir.join(DB_FILENAME))?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    let version = user_version(&conn)?;
    if version == 0 {
        with_write_tx(&mut conn, |tx| {
            let found = user_version(tx)?;
            if found != 0 {
                return require_write_schema(found);
            }
            let tables: u64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*'",
                [],
                |row| row.get(0),
            )?;
            if tables != 0 {
                return Err(unsupported_schema(
                    0,
                    "unversioned database already contains user tables",
                ));
            }
            tx.execute_batch(SCHEMA_V5)?;
            tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
            Ok(())
        })?;
    } else {
        require_write_schema(version)?;
    }
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
    )?;
    Ok(conn)
}

fn existing_db_path(state_dir: &Path) -> Result<PathBuf, VlvError> {
    let path = state_dir.join(DB_FILENAME);
    if !path.try_exists()? {
        return Err(VlvError::not_found(
            format!(
                "state database {} does not exist; verify --state or VLV_STATE first, then run vlv init only to start a new run",
                path.display()
            ),
            json!({"path": path.to_string_lossy()}),
        ));
    }
    Ok(path)
}

fn open_write_db(state_dir: &Path, flags: OpenFlags) -> Result<Connection, VlvError> {
    let path = existing_db_path(state_dir)?;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    require_write_schema(user_version(&conn)?)?;
    Ok(conn)
}

pub fn open_db_existing(state_dir: &Path) -> Result<Connection, VlvError> {
    let conn = open_write_db(state_dir, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
    Ok(conn)
}

fn sqlite_immutable_uri_from_str(path: &str, windows: bool) -> Option<String> {
    let (path, prefix) = if windows {
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\").or_else(|| {
            if path.starts_with(r"\\?\") {
                None
            } else {
                path.strip_prefix(r"\\")
            }
        }) {
            (unc.replace('\\', "/"), "file:////")
        } else {
            let drive = path.strip_prefix(r"\\?\").unwrap_or(path);
            let bytes = drive.as_bytes();
            if bytes.len() < 3
                || !bytes[0].is_ascii_alphabetic()
                || bytes[1] != b':'
                || !matches!(bytes[2], b'\\' | b'/')
            {
                return None;
            }
            (drive.replace('\\', "/"), "file:///")
        }
    } else {
        if !path.starts_with('/') {
            return None;
        }
        (path.trim_start_matches('/').to_owned(), "file:///")
    };
    let encoded = path
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    Some(format!("{prefix}{encoded}?immutable=1"))
}

fn wal_is_absent_or_empty(path: &Path) -> bool {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    match std::fs::metadata(wal) {
        Ok(meta) => meta.is_file() && meta.len() == 0,
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    }
}

pub fn open_db_readonly(state_dir: &Path) -> Result<Connection, VlvError> {
    open_db_readonly_with(state_dir, |path| {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
        let version = user_version(&conn)?;
        Ok((conn, version))
    })
}

fn open_db_readonly_with(
    state_dir: &Path,
    open: impl FnOnce(&Path) -> rusqlite::Result<(Connection, i32)>,
) -> Result<Connection, VlvError> {
    let path = existing_db_path(state_dir)?;
    match open(&path) {
        Ok((conn, version)) => {
            require_readonly_schema(version)?;
            Ok(conn)
        }
        Err(err) => {
            if matches!(&err, rusqlite::Error::SqliteFailure(e, _) if e.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
            {
                return Err(err.into());
            }
            if !matches!(
                err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen)
            ) {
                return Err(err.into());
            }
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                return Err(err.into());
            };
            if !wal_is_absent_or_empty(&canonical)
                || (canonical != path && !wal_is_absent_or_empty(&path))
            {
                return Err(err.into());
            }
            let Some(uri) = canonical
                .to_str()
                .and_then(|path| sqlite_immutable_uri_from_str(path, cfg!(windows)))
            else {
                return Err(err.into());
            };
            let conn = Connection::open_with_flags(
                uri,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            )?;
            conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
            require_readonly_schema(user_version(&conn)?)?;
            Ok(conn)
        }
    }
}

pub fn now_epoch_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(error) => -(error.duration().as_millis() as i64),
    }
}

pub fn format_epoch_ms_rfc3339(millis: i64) -> String {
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

pub fn now_rfc3339() -> String {
    format_epoch_ms_rfc3339(now_epoch_ms())
}

pub fn parse_rfc3339_epoch_ms(s: &str) -> Result<i64, String> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
        || ![0..4, 5..7, 8..10, 11..13, 14..16, 17..19]
            .iter()
            .all(|r| b[r.clone()].iter().all(u8::is_ascii_digit))
    {
        return Err(format!("invalid RFC3339 timestamp {s:?}"));
    }
    let number = |r: std::ops::Range<usize>| -> i64 { s[r].parse().unwrap() };
    let (year, month, day, hour, minute, second) = (
        number(0..4),
        number(5..7),
        number(8..10),
        number(11..13),
        number(14..16),
        number(17..19),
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
        return Err(format!("invalid RFC3339 date/time in {s:?}"));
    }

    let mut pos = 19;
    let mut ms: i64 = 0;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if frac_len == 0 || frac_len > 9 {
            return Err(format!("invalid fractional seconds in {s:?}"));
        }
        let frac = &s[frac_start..pos];
        let mut digits = [b'0'; 3];
        for (i, ch) in frac.bytes().take(3).enumerate() {
            digits[i] = ch;
        }
        ms = std::str::from_utf8(&digits).unwrap().parse().unwrap();
    }

    let offset_ms: i64 = if pos + 1 == b.len() && matches!(b[pos], b'Z' | b'z') {
        0
    } else if pos + 6 == b.len()
        && matches!(b[pos], b'+' | b'-')
        && b[pos + 3] == b':'
        && b[pos + 1..pos + 3].iter().all(u8::is_ascii_digit)
        && b[pos + 4..pos + 6].iter().all(u8::is_ascii_digit)
    {
        let sign: i64 = if b[pos] == b'+' { 1 } else { -1 };
        let tz_h: i64 = s[pos + 1..pos + 3].parse().unwrap();
        let tz_m: i64 = s[pos + 4..pos + 6].parse().unwrap();
        if tz_h > 23 || tz_m > 59 {
            return Err(format!("invalid timezone offset in {s:?}"));
        }
        sign * (tz_h * 60 + tz_m) * 60 * 1000
    } else {
        return Err(format!(
            "missing or invalid RFC3339 timezone designator in {s:?}"
        ));
    };

    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let utc_ms = (((era * 146_097 + doe - 719_468) * 24 + hour) * 60 * 60 + minute * 60 + second)
        * 1000
        + ms;
    Ok(utc_ms - offset_ms)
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

pub(crate) fn recent_events(
    conn: &Connection,
    node_id: &str,
    limit: usize,
) -> Result<Vec<Value>, VlvError> {
    query(conn, "SELECT json_object('event_seq', seq, 'run_id', run_id, 'node_id', node_id, 'event_type', event_type, 'actor_node_id', actor_node_id, 'data', json(data_json), 'created_at', created_at) AS entry FROM events WHERE node_id = ?1 ORDER BY seq DESC LIMIT ?2", params![node_id, limit], |row| json_column(row, "entry"))
}

pub fn next_id(tx: &Transaction<'_>, prefix: &str) -> Result<String, VlvError> {
    let value: i64 = tx.query_row(
        "INSERT INTO id_counters (prefix, next_val) VALUES (?1, 2)
         ON CONFLICT(prefix) DO UPDATE SET next_val = next_val + 1
         RETURNING next_val - 1",
        [prefix],
        |row| row.get(0),
    )?;
    Ok(format!("{prefix}{value}"))
}

fn optional_json_column<T: DeserializeOwned>(
    row: &Row<'_>,
    name: &str,
) -> rusqlite::Result<Option<T>> {
    let index = row.as_ref().column_index(name)?;
    row.get::<_, Option<String>>(index)?
        .map(|text| {
            serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
            })
        })
        .transpose()
}

pub(crate) fn query<T>(
    db: &Connection,
    sql: &str,
    params: impl Params,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, VlvError> {
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map(params, map)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn missing_id(kind: &str, id: &str) -> VlvError {
    let command = match kind {
        "note" => "vlv note list",
        "ask" => "vlv tree or vlv show <node_id>",
        _ => "vlv tree or vlv show",
    };
    VlvError::not_found(
        format!("{kind} {id} does not exist; use {command} to find the correct ID"),
        json!({"entity": kind, format!("{kind}_id"): id}),
    )
}

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<RunRecord> {
    Ok(RunRecord {
        id: row.get("id")?,
        root_node_id: row.get("root_node_id")?,
        workspace: PathBuf::from(row.get::<_, String>("workspace")?),
        max_depth: row.get("max_depth")?,
        notify_cmd: row.get("notify_cmd")?,
        created_at: row.get("created_at")?,
    })
}

pub fn get_run(conn: &Connection, id: &str) -> Result<RunRecord, VlvError> {
    conn.query_row("SELECT * FROM runs WHERE id = ?1", [id], run_from_row)
        .optional()?
        .ok_or_else(|| missing_id("run", id))
}

#[derive(Serialize)]
pub(crate) struct CandidateRoot {
    pub run_id: String,
    pub root_node_id: String,
    pub workspace: PathBuf,
    pub status: NodeStatus,
}

pub(crate) fn list_run_roots(
    conn: &Connection,
    include_terminal: bool,
    run_id: Option<&str>,
) -> Result<Vec<CandidateRoot>, VlvError> {
    query(
        conn,
        "SELECT r.id, r.root_node_id, r.workspace, n.status
         FROM runs r JOIN nodes n ON n.id = r.root_node_id
         WHERE (?1 OR n.status NOT IN ('done','cancelled')) AND (?2 IS NULL OR r.id = ?2)
         ORDER BY r.rowid",
        params![include_terminal, run_id],
        |row| {
            Ok(CandidateRoot {
                run_id: row.get("id")?,
                root_node_id: row.get("root_node_id")?,
                workspace: PathBuf::from(row.get::<_, String>("workspace")?),
                status: parse_column(row, "status", str::parse)?,
            })
        },
    )
}

pub(crate) fn node_from_row(row: &Row<'_>) -> rusqlite::Result<NodeRecord> {
    Ok(NodeRecord {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        parent_id: row.get("parent_id")?,
        depth: row.get("depth")?,
        status: parse_column(row, "status", str::parse)?,
        attempt: row.get("attempt")?,
        retry_count: row.get("retry_count")?,
        contract_version: row.get("contract_version")?,
        contract: json_column(row, "contract_json")?,
        last_report: optional_json_column(row, "last_report_json")?,
        last_report_attempt: row.get("last_report_attempt")?,
        claimed_at: row.get("claimed_at")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

pub fn get_node(conn: &Connection, id: &str) -> Result<NodeRecord, VlvError> {
    conn.query_row("SELECT * FROM nodes WHERE id = ?1", [id], node_from_row)
        .optional()?
        .ok_or_else(|| missing_id("node", id))
}

pub(crate) fn find_keyed_child(
    conn: &Connection,
    parent: &str,
    key: &str,
    expected: &str,
) -> Result<Option<(NodeRecord, bool)>, VlvError> {
    Ok(conn.query_row(
        "SELECT * FROM nodes WHERE parent_id = ?1 AND idempotency_key = ?2 AND status <> 'cancelled'",
        params![parent, key],
        |row| Ok((node_from_row(row)?, row.get_ref("contract_json")? == rusqlite::types::ValueRef::Text(expected.as_bytes()))),
    ).optional()?)
}

const ANCESTORS_CTE: &str = "WITH RECURSIVE ancestors(id, parent_id) AS (
    SELECT id, parent_id FROM nodes WHERE id = ?1
    UNION ALL SELECT n.id, n.parent_id FROM nodes n JOIN ancestors a ON a.parent_id = n.id
)";

pub(crate) const SUBTREE_CTE: &str = "WITH RECURSIVE subtree(id) AS (
    SELECT id FROM nodes WHERE id = ?1
    UNION ALL SELECT n.id FROM nodes n JOIN subtree s ON n.parent_id = s.id
)";

pub(crate) fn ancestors_including_self(
    conn: &Connection,
    id: &str,
) -> Result<Vec<NodeRecord>, VlvError> {
    query(conn,
        &format!("{ANCESTORS_CTE} SELECT n.* FROM ancestors a JOIN nodes n ON n.id = a.id ORDER BY n.depth"),
        [id],
        node_from_row,
    )
}

pub(crate) fn is_ancestor(conn: &Connection, ancestor: &str, node: &str) -> Result<bool, VlvError> {
    Ok(conn.query_row(
        &format!(
            "{ANCESTORS_CTE} SELECT EXISTS(SELECT 1 FROM ancestors WHERE id = ?2 AND id <> ?1)"
        ),
        params![node, ancestor],
        |row| row.get(0),
    )?)
}

#[derive(Serialize)]
pub(crate) struct Dependency {
    pub node_id: String,
    pub status: NodeStatus,
    goal: String,
}

pub(crate) fn dependencies(conn: &Connection, id: &str) -> Result<Vec<Dependency>, VlvError> {
    query(
        conn,
        "SELECT n.id, n.status, json_extract(n.contract_json, '$.goal') AS goal
         FROM node_deps d JOIN nodes n ON n.id = d.depends_on_node_id
         WHERE d.node_id = ?1 ORDER BY n.rowid",
        [id],
        |row| {
            Ok(Dependency {
                node_id: row.get("id")?,
                status: parse_column(row, "status", str::parse)?,
                goal: row.get("goal")?,
            })
        },
    )
}

#[derive(Serialize)]
pub(crate) struct ChildSummary {
    node_id: String,
    goal: String,
    status: NodeStatus,
    attempt: u64,
    contract_version: u64,
}

#[derive(Serialize)]
pub(crate) struct FullChildSummary {
    node_id: String,
    goal: String,
    status: NodeStatus,
    attempt: u64,
    contract_version: u64,
    last_report: Option<crate::model::ReportPayload>,
    last_report_attempt: Option<u64>,
}

fn child_from_row(row: &Row<'_>) -> rusqlite::Result<ChildSummary> {
    Ok(ChildSummary {
        node_id: row.get("id")?,
        goal: row.get("goal")?,
        status: parse_column(row, "status", str::parse)?,
        attempt: row.get("attempt")?,
        contract_version: row.get("contract_version")?,
    })
}

pub(crate) fn direct_children(conn: &Connection, id: &str) -> Result<Vec<ChildSummary>, VlvError> {
    query(conn, "SELECT id, json_extract(contract_json, '$.goal') AS goal, status, attempt, contract_version FROM nodes WHERE parent_id = ?1 ORDER BY rowid", [id], child_from_row)
}

pub(crate) fn direct_children_full(
    conn: &Connection,
    id: &str,
) -> Result<Vec<FullChildSummary>, VlvError> {
    query(conn, "SELECT id, json_extract(contract_json, '$.goal') AS goal, status, attempt, contract_version, last_report_json, last_report_attempt FROM nodes WHERE parent_id = ?1 ORDER BY rowid", [id], |row| Ok(FullChildSummary {
        node_id: row.get("id")?,
        goal: row.get("goal")?,
        status: parse_column(row, "status", str::parse)?,
        attempt: row.get("attempt")?,
        contract_version: row.get("contract_version")?,
        last_report: optional_json_column(row, "last_report_json")?,
        last_report_attempt: row.get("last_report_attempt")?,
    }))
}

pub(crate) fn ask_from_row(row: &Row<'_>) -> rusqlite::Result<AskRecord> {
    Ok(AskRecord {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        node_id: row.get("node_id")?,
        attempt: row.get("attempt")?,
        status: parse_column(row, "status", str::parse)?,
        question: row.get("question")?,
        options: json_column(row, "options_json")?,
        context_refs: json_column(row, "context_refs_json")?,
        answer_text: row.get("answer_text")?,
        selected_option: row.get("selected_option")?,
        artifact_refs: json_column(row, "artifact_refs_json")?,
        rationale: row.get("rationale")?,
        created_at: row.get("created_at")?,
        answered_at: row.get("answered_at")?,
    })
}

pub(crate) fn get_ask(conn: &Connection, id: &str) -> Result<AskRecord, VlvError> {
    conn.query_row("SELECT * FROM asks WHERE id = ?1", [id], ask_from_row)
        .optional()?
        .ok_or_else(|| missing_id("ask", id))
}

pub(crate) fn own_asks(
    conn: &Connection,
    id: &str,
    answered_only: bool,
) -> Result<Vec<AskRecord>, VlvError> {
    query(
        conn,
        "SELECT * FROM asks WHERE node_id = ?1 AND (NOT ?2 OR status = 'answered') ORDER BY rowid",
        params![id, answered_only],
        ask_from_row,
    )
}

pub(crate) fn own_open_asks(conn: &Connection, id: &str) -> Result<Vec<String>, VlvError> {
    query(
        conn,
        "SELECT id FROM asks WHERE node_id = ?1 AND status = 'open' ORDER BY rowid",
        [id],
        |row| row.get(0),
    )
}

pub(crate) fn note_from_row(row: &Row<'_>) -> rusqlite::Result<NoteRecord> {
    Ok(NoteRecord {
        id: row.get("id")?,
        run_id: row.get("run_id")?,
        node_id: row.get("node_id")?,
        author_node_id: row.get("author_node_id")?,
        scope: parse_column(row, "scope", str::parse)?,
        topic: row.get("topic")?,
        content: row.get("content")?,
        supersedes_note_id: row.get("supersedes_note_id")?,
        created_at: row.get("created_at")?,
        superseded: row.get("superseded")?,
    })
}

const VISIBLE_NOTES_PREDICATE_SQL: &str = "n.run_id = ?2 AND (n.scope = 'run' OR (?1 IS NOT NULL AND n.scope = 'subtree' AND n.node_id IN (SELECT id FROM ancestors)))";

const NOTE_SUPERSEDED_SQL: &str = "EXISTS(SELECT 1 FROM notes s WHERE s.supersedes_note_id = n.id)";

pub(crate) fn get_note(conn: &Connection, id: &str) -> Result<NoteRecord, VlvError> {
    conn.query_row(
        &format!("SELECT n.*, {NOTE_SUPERSEDED_SQL} AS superseded FROM notes n WHERE id = ?1"),
        [id],
        note_from_row,
    )
    .optional()?
    .ok_or_else(|| missing_id("note", id))
}

pub(crate) struct NotesPage {
    pub notes: Vec<NoteRecord>,
    pub omitted: usize,
}

pub(crate) fn applicable_notes_for_node(
    conn: &Connection,
    node: &NodeRecord,
    scope: Option<NoteScope>,
    topic: Option<&str>,
    include_superseded: bool,
    limit: usize,
) -> Result<NotesPage, VlvError> {
    list_notes(
        conn,
        Some(&node.id),
        &node.run_id,
        scope,
        topic,
        include_superseded,
        limit,
    )
}

pub(crate) fn list_notes(
    conn: &Connection,
    node_id: Option<&str>,
    run_id: &str,
    scope: Option<NoteScope>,
    topic: Option<&str>,
    include_superseded: bool,
    limit: usize,
) -> Result<NotesPage, VlvError> {
    let mut stmt = conn.prepare(&format!(
        "{ANCESTORS_CTE}, candidates AS (
            SELECT n.*, n.rowid AS position, {NOTE_SUPERSEDED_SQL} AS superseded
            FROM notes n
            WHERE {VISIBLE_NOTES_PREDICATE_SQL}
              AND (?3 IS NULL OR n.scope = ?3) AND (?4 IS NULL OR n.topic = ?4)
         )
         SELECT * FROM candidates WHERE (?5 OR NOT superseded) ORDER BY position DESC"
    ))?;
    let mut rows = stmt.query(params![
        node_id,
        run_id,
        scope.map(NoteScope::as_str),
        topic,
        include_superseded
    ])?;
    let mut page = NotesPage {
        notes: Vec::new(),
        omitted: 0,
    };
    while let Some(row) = rows.next()? {
        if page.notes.len() < limit {
            page.notes.push(note_from_row(row)?);
        } else {
            page.omitted += 1;
        }
    }
    Ok(page)
}

pub(crate) struct NoteIndicesPage {
    pub notes: Vec<NoteIndex>,
    pub omitted: usize,
}

pub(crate) fn applicable_note_indices_for_node(
    conn: &Connection,
    node: &NodeRecord,
    limit: usize,
) -> Result<NoteIndicesPage, VlvError> {
    let notes = query(conn, &format!("{ANCESTORS_CTE} SELECT n.id, n.run_id, n.node_id, n.author_node_id, n.scope, n.topic, n.supersedes_note_id, n.created_at, {NOTE_SUPERSEDED_SQL} AS superseded FROM notes n WHERE {VISIBLE_NOTES_PREDICATE_SQL} AND NOT ({NOTE_SUPERSEDED_SQL}) ORDER BY n.rowid DESC"), params![node.id, node.run_id], |row| Ok(NoteIndex {
        note_id: row.get("id")?, run_id: row.get("run_id")?, node_id: row.get("node_id")?,
        author_node_id: row.get("author_node_id")?, scope: parse_column(row, "scope", str::parse)?,
        topic: row.get("topic")?, supersedes_note_id: row.get("supersedes_note_id")?,
        created_at: row.get("created_at")?, superseded: row.get("superseded")?,
    }))?;
    let omitted = notes.len().saturating_sub(limit);
    Ok(NoteIndicesPage {
        notes: notes.into_iter().take(limit).collect(),
        omitted,
    })
}

pub(crate) fn latest_external_note_id(
    conn: &Connection,
    node: &NodeRecord,
) -> Result<Option<String>, VlvError> {
    Ok(conn.query_row(&format!("{ANCESTORS_CTE} SELECT n.id FROM notes n WHERE {VISIBLE_NOTES_PREDICATE_SQL} AND NOT ({NOTE_SUPERSEDED_SQL}) AND n.author_node_id <> ?1 ORDER BY n.rowid DESC LIMIT 1"), params![node.id, node.run_id], |row| row.get(0)).optional()?)
}

#[derive(Default)]
pub(crate) struct SubtreeCompletionFacts {
    pub open_ask_ids: Vec<String>,
    pub non_terminal_descendants: Vec<String>,
    pub pending_or_active_descendants: Vec<String>,
}

pub(crate) fn subtree_completion_facts(
    conn: &Connection,
    id: &str,
) -> Result<SubtreeCompletionFacts, VlvError> {
    let rows = query(
        conn,
        &format!(
            "{SUBTREE_CTE}
         SELECT n.id, n.status FROM subtree s JOIN nodes n ON n.id = s.id
         WHERE n.id <> ?1 AND n.status NOT IN ('done','cancelled') ORDER BY n.id"
        ),
        [id],
        |row| {
            Ok((
                row.get::<_, String>("id")?,
                parse_column(row, "status", str::parse::<NodeStatus>)?,
            ))
        },
    )?;
    let mut facts = SubtreeCompletionFacts {
        open_ask_ids: query(
            conn,
            &format!(
                "{SUBTREE_CTE} SELECT a.id FROM subtree s JOIN asks a ON a.node_id = s.id
                       WHERE a.status = 'open' ORDER BY a.rowid"
            ),
            [id],
            |row| row.get(0),
        )?,
        ..SubtreeCompletionFacts::default()
    };
    for (id, status) in rows {
        if matches!(status, NodeStatus::Pending | NodeStatus::Active) {
            facts.pending_or_active_descendants.push(id.clone());
        }
        facts.non_terminal_descendants.push(id);
    }
    Ok(facts)
}

pub(crate) fn affected_dependents_of_cancelled(
    conn: &Connection,
    run_id: &str,
    newly_cancelled_ids: &[String],
    excluded_ids: &[String],
) -> Result<Vec<String>, VlvError> {
    query(
        conn,
        "SELECT DISTINCT n.id FROM json_each(?2) changed
         JOIN node_deps d ON d.depends_on_node_id = changed.value
         JOIN nodes n ON n.id = d.node_id
         WHERE n.run_id = ?1 AND n.status NOT IN ('done','cancelled')
           AND n.id NOT IN (SELECT value FROM json_each(?2) UNION SELECT value FROM json_each(?3))
         ORDER BY n.id",
        params![
            run_id,
            json!(newly_cancelled_ids).to_string(),
            json!(excluded_ids).to_string()
        ],
        |row| row.get(0),
    )
}

const MIXED_CYCLE_EDGES_SQL: &str = "
edges(from_id, from_phase, to_id, to_phase) AS (
    SELECT n.id, 'done', n.id, 'start' FROM nodes n
    WHERE n.run_id = ?1 AND (n.status IN ('pending','failed') OR n.id = ?2)
    UNION
    SELECT n.id, 'start', d.depends_on_node_id, 'done'
    FROM node_deps d JOIN nodes n ON n.id = d.node_id
    JOIN nodes dep ON dep.id = d.depends_on_node_id AND dep.run_id = n.run_id
    WHERE n.run_id = ?1 AND n.status NOT IN ('done','cancelled')
    UNION
    SELECT c.id, 'start', p.id, 'start'
    FROM nodes c JOIN nodes p ON p.id = c.parent_id AND p.run_id = c.run_id
    WHERE c.run_id = ?1 AND p.status IN ('pending','failed') AND c.status NOT IN ('done','cancelled')
    UNION
    SELECT p.id, 'done', c.id, 'done'
    FROM nodes c JOIN nodes p ON p.id = c.parent_id AND p.run_id = c.run_id
    WHERE c.run_id = ?1 AND c.status NOT IN ('done','cancelled')
)";

pub(crate) fn check_mixed_cycle(
    conn: &Connection,
    run_id: &str,
    target: &str,
) -> Result<(), VlvError> {
    let cycle: bool = conn.query_row(
        &format!(
            "WITH RECURSIVE {MIXED_CYCLE_EDGES_SQL},
            reach(origin_phase, cur_id, cur_phase) AS (
                SELECT from_phase, to_id, to_phase FROM edges WHERE from_id = ?2
                UNION
                SELECT r.origin_phase, e.to_id, e.to_phase FROM reach r
                JOIN edges e ON e.from_id = r.cur_id AND e.from_phase = r.cur_phase
            )
            SELECT EXISTS(SELECT 1 FROM reach WHERE cur_id = ?2 AND cur_phase = origin_phase)"
        ),
        params![run_id, target],
        |row| row.get(0),
    )?;
    if !cycle {
        return Ok(());
    }

    let edges = query(
        conn,
        &format!(
            "WITH {MIXED_CYCLE_EDGES_SQL}
            SELECT from_id, from_phase = 'done', to_id, to_phase = 'done'
            FROM edges ORDER BY from_id, from_phase, to_id, to_phase"
        ),
        params![run_id, target],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
            ))
        },
    )?;
    let mut graph = HashMap::<PhaseVertex<'_>, Vec<PhaseVertex<'_>>>::new();
    for (from_id, from_done, to_id, to_done) in &edges {
        graph
            .entry((from_id, *from_done))
            .or_default()
            .push((to_id, *to_done));
    }

    let cycle = [false, true]
        .into_iter()
        .filter_map(|done| shortest_cycle(&graph, (target, done)))
        .min_by_key(Vec::len)
        .expect("a cycle detected in SQL must exist in the same edge set");
    let mut dependency_edges = Vec::new();
    let mut hierarchy_edges = Vec::new();
    for pair in cycle.windows(2) {
        let (from, from_done) = pair[0];
        let (to, to_done) = pair[1];
        match (from_done, to_done) {
            (false, true) => dependency_edges.push(json!({"from": from, "to": to})),
            (false, false) | (true, true) if from != to => {
                hierarchy_edges.push(json!({"from": from, "to": to}));
            }
            (true, false) if from == to => {}
            _ => unreachable!("invalid phase edge in the mixed cycle graph"),
        }
    }
    let mut cycle_nodes: Vec<_> = cycle.iter().map(|&(node, _)| node).collect();
    cycle_nodes.dedup();
    Err(VlvError::rule_rejected(
        RuleCode::DependencyCycle,
        format!(
            "task and dependency waits form a cycle ({}); dependency edges come from --after or --add-after, and hierarchy edges come from parent-child relationships; remove a dependency in that cycle",
            cycle_nodes.join(" -> ")
        ),
        json!({"cycle_nodes": cycle_nodes, "dependency_edges": dependency_edges, "hierarchy_edges": hierarchy_edges}),
    ))
}

type PhaseVertex<'a> = (&'a str, bool);

fn shortest_cycle<'a>(
    graph: &HashMap<PhaseVertex<'a>, Vec<PhaseVertex<'a>>>,
    start: PhaseVertex<'a>,
) -> Option<Vec<PhaseVertex<'a>>> {
    let mut predecessors = HashMap::from([(start, start)]);
    let mut queue = VecDeque::from([start]);
    while let Some(current) = queue.pop_front() {
        for &next in graph.get(&current).into_iter().flatten() {
            if next == start {
                let mut path = vec![start];
                let mut vertex = current;
                while vertex != start {
                    path.push(vertex);
                    vertex = predecessors[&vertex];
                }
                path.push(start);
                path.reverse();
                return Some(path);
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = predecessors.entry(next) {
                entry.insert(current);
                queue.push_back(next);
            }
        }
    }
    None
}

pub(crate) struct ScheduleNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub goal: String,
    pub status: NodeStatus,
    pub attempt: u64,
    pub contract_version: u64,
    pub open_ask_ids: Vec<String>,
    pub unsatisfied_deps: Vec<String>,
    pub has_cancelled_dep: bool,
    pub children: Vec<String>,
    pub subtree_open_asks: usize,
    pub just_unblocked: bool,
    pub needs_attention: bool,
    has_non_terminal_descendants: bool,
}

impl ScheduleNode {
    pub fn own_blockers_empty(&self) -> bool {
        self.open_ask_ids.is_empty() && self.unsatisfied_deps.is_empty()
    }

    pub fn ready_to_start(&self) -> bool {
        self.status == NodeStatus::Pending && self.own_blockers_empty()
    }

    pub fn broken_dep(&self) -> bool {
        self.status == NodeStatus::Pending && self.has_cancelled_dep
    }

    pub fn can_report_done(&self) -> bool {
        self.status == NodeStatus::Active
            && self.subtree_open_asks == 0
            && !self.has_non_terminal_descendants
    }
}

pub(crate) fn evaluate_subtree_schedule(
    conn: &Connection,
    root_id: &str,
) -> Result<HashMap<String, ScheduleNode>, VlvError> {
    let rows = query(
        conn,
        &format!(
            "{SUBTREE_CTE}
        SELECT n.id, n.parent_id, n.status, n.attempt, n.contract_version,
               json_extract(n.contract_json, '$.goal') AS goal,
               (SELECT json_group_array(a.id ORDER BY a.rowid) FROM asks a
                WHERE a.node_id = n.id AND a.status = 'open') AS open_ask_ids,
               EXISTS(SELECT 1 FROM asks a WHERE a.node_id = n.id AND a.attempt = n.attempt
                      AND a.status = 'answered') AS answered_this_attempt,
               (SELECT json_group_array(d.depends_on_node_id ORDER BY d.depends_on_node_id)
                FROM node_deps d JOIN nodes dep ON dep.id = d.depends_on_node_id
                WHERE d.node_id = n.id AND dep.status <> 'done') AS unsatisfied_deps,
               EXISTS(SELECT 1 FROM node_deps d JOIN nodes dep ON dep.id = d.depends_on_node_id
                      WHERE d.node_id = n.id AND dep.status = 'cancelled') AS has_cancelled_dep
        FROM subtree s JOIN nodes n ON n.id = s.id ORDER BY n.depth DESC, n.rowid"
        ),
        [root_id],
        |r| {
            let mut node = ScheduleNode {
                id: r.get("id")?,
                parent_id: r.get("parent_id")?,
                goal: r.get("goal")?,
                status: parse_column(r, "status", str::parse)?,
                attempt: r.get("attempt")?,
                contract_version: r.get("contract_version")?,
                open_ask_ids: json_column(r, "open_ask_ids")?,
                unsatisfied_deps: json_column(r, "unsatisfied_deps")?,
                has_cancelled_dep: r.get("has_cancelled_dep")?,
                children: Vec::new(),
                subtree_open_asks: 0,
                just_unblocked: false,
                needs_attention: false,
                has_non_terminal_descendants: false,
            };
            node.just_unblocked = node.status == NodeStatus::Active
                && node.own_blockers_empty()
                && r.get::<_, bool>("answered_this_attempt")?;
            Ok(node)
        },
    )?;
    let mut schedule = HashMap::<String, ScheduleNode>::new();
    let mut children = HashMap::<String, Vec<String>>::new();
    for mut node in rows {
        node.children = children.remove(&node.id).unwrap_or_default();
        let descendants = node.children.iter().map(|id| &schedule[id]);
        node.subtree_open_asks = node.open_ask_ids.len()
            + descendants
                .clone()
                .map(|child| child.subtree_open_asks)
                .sum::<usize>();
        node.has_non_terminal_descendants = descendants
            .clone()
            .any(|child| !child.status.is_terminal() || child.has_non_terminal_descendants);
        node.needs_attention = node.own_blockers_empty()
            && (descendants.clone().any(|child| {
                child.ready_to_start()
                    || child.status == NodeStatus::Failed
                    || child.broken_dep()
                    || (child.status == NodeStatus::Active
                        && (child.just_unblocked || child.needs_attention))
            }) || (!node.children.is_empty()
                && descendants.clone().all(|child| child.status.is_terminal())));
        if node.id != root_id {
            let parent_id = node
                .parent_id
                .as_ref()
                .expect("a strict descendant must have a parent");
            children
                .entry(parent_id.clone())
                .or_default()
                .push(node.id.clone());
        }
        schedule.insert(node.id.clone(), node);
    }
    Ok(schedule)
}

pub(crate) fn update_node_status(
    conn: &Connection,
    id: &str,
    status: NodeStatus,
    now: &str,
) -> Result<(), VlvError> {
    conn.execute(
        "UPDATE nodes SET status = ?1, updated_at = ?2 WHERE id = ?3",
        params![status.as_str(), now, id],
    )?;
    Ok(())
}

pub(crate) fn cancel_open_asks(conn: &Connection, open_ask_ids: &[String]) -> Result<(), VlvError> {
    conn.execute(
        "UPDATE asks SET status = 'cancelled'
         WHERE id IN (SELECT value FROM json_each(?1))",
        params![json!(open_ask_ids).to_string()],
    )?;
    Ok(())
}

pub(crate) fn run_active_non_root_nodes(
    conn: &Connection,
    run_id: &str,
) -> Result<usize, VlvError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM nodes WHERE run_id = ?1 AND parent_id IS NOT NULL AND status = 'active'",
        [run_id],
        |row| row.get::<_, usize>(0),
    )?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeaseKind {
    Route,
    Slot,
}

impl LeaseKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Route => "route",
            Self::Slot => "slot",
        }
    }

    pub(crate) fn table(self) -> &'static str {
        match self {
            Self::Route => "resource_route_leases",
            Self::Slot => "resource_slot_leases",
        }
    }

    pub(crate) fn target_column(self) -> &'static str {
        match self {
            Self::Route => "route_id",
            Self::Slot => "slot_id",
        }
    }
}

pub(crate) struct ResourceLease {
    pub lease_id: String,
    pub kind: LeaseKind,
    pub target_id: String,
    pub holder_node_id: String,
    pub holder_attempt: u64,
    pub acquired_by_node_id: String,
    pub acquired_at: String,
}

impl ResourceLease {
    pub(crate) fn event_json(&self) -> Value {
        json!({
            "lease_id": self.lease_id,
            "target_kind": self.kind.as_str(),
            "target_id": self.target_id,
            "holder_node_id": self.holder_node_id,
            "holder_attempt": self.holder_attempt,
        })
    }

    pub(crate) fn json(&self) -> Value {
        let mut data = self.event_json();
        data["acquired_by_node_id"] = json!(self.acquired_by_node_id);
        data["acquired_at"] = json!(self.acquired_at);
        data
    }
}

pub(crate) fn resource_leases(
    conn: &Connection,
    run_id: &str,
    node_ids: Option<&[String]>,
) -> Result<Vec<ResourceLease>, VlvError> {
    let ids_json = node_ids.map(|ids| json!(ids).to_string());
    let mut leases = Vec::new();
    for kind in [LeaseKind::Route, LeaseKind::Slot] {
        let table = kind.table();
        let column = kind.target_column();
        leases.extend(query(
            conn,
            &format!(
                "SELECT lease_id, {column}, holder_node_id, holder_attempt, acquired_by_node_id, acquired_at
                 FROM {table}
                 WHERE run_id = ?1 AND (?2 IS NULL OR holder_node_id IN (SELECT value FROM json_each(?2)))
                 ORDER BY rowid"
            ),
            params![run_id, ids_json],
            |row| {
                Ok(ResourceLease {
                    lease_id: row.get(0)?,
                    kind,
                    target_id: row.get(1)?,
                    holder_node_id: row.get(2)?,
                    holder_attempt: row.get(3)?,
                    acquired_by_node_id: row.get(4)?,
                    acquired_at: row.get(5)?,
                })
            },
        )?);
    }
    Ok(leases)
}

pub(crate) fn release_leases_for_nodes(
    tx: &Transaction<'_>,
    run_id: &str,
    node_ids: &[String],
    actor_id: &str,
    reason: &str,
    now: &str,
) -> Result<Vec<Value>, VlvError> {
    let leases = resource_leases(tx, run_id, Some(node_ids))?;
    release_resource_leases(
        tx,
        run_id,
        node_ids.first().map(String::as_str),
        actor_id,
        reason,
        now,
        leases,
    )
}

pub(crate) fn release_resource_leases(
    tx: &Transaction<'_>,
    run_id: &str,
    node_id: Option<&str>,
    actor_id: &str,
    reason: &str,
    now: &str,
    leases: Vec<ResourceLease>,
) -> Result<Vec<Value>, VlvError> {
    for lease in &leases {
        tx.execute(
            &format!("DELETE FROM {} WHERE lease_id = ?1", lease.kind.table()),
            [&lease.lease_id],
        )?;
    }
    let leases: Vec<Value> = leases.iter().map(ResourceLease::event_json).collect();
    if !leases.is_empty() {
        append_event(
            tx,
            run_id,
            node_id,
            "resource_released",
            Some(actor_id),
            &json!({"reason": reason, "leases": leases}),
            now,
        )?;
    }
    Ok(leases)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_open_guards_wal_rollback_and_schema() {
        let dir = tempfile::tempdir().unwrap();
        drop(open_db_for_init(dir.path()).unwrap());
        let failure = |code| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        for code in [
            rusqlite::ffi::SQLITE_READONLY,
            rusqlite::ffi::SQLITE_CANTOPEN,
        ] {
            assert!(open_db_readonly_with(dir.path(), |_| Err(failure(code))).is_ok());
            let wal = dir.path().join("villv.db-wal");
            std::fs::write(&wal, b"").unwrap();
            assert!(open_db_readonly_with(dir.path(), |_| Err(failure(code))).is_ok());
            std::fs::write(&wal, b"data").unwrap();
            assert!(open_db_readonly_with(dir.path(), |_| Err(failure(code))).is_err());
            std::fs::remove_file(wal).unwrap();
        }
        assert!(open_db_readonly_with(dir.path(), |_| Err(failure(
            rusqlite::ffi::SQLITE_READONLY_ROLLBACK
        )))
        .is_err());
        let conn = Connection::open(dir.path().join(DB_FILENAME)).unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
        drop(conn);
        assert!(open_db_readonly_with(dir.path(), |_| Err(failure(
            rusqlite::ffi::SQLITE_READONLY
        )))
        .is_err());
    }

    #[test]
    fn immutable_uri_handles_special_and_windows_paths() {
        let dir = tempfile::tempdir().unwrap();
        let special = dir.path().join(if cfg!(windows) { "a%#" } else { "a%?#" });
        std::fs::create_dir(&special).unwrap();
        drop(open_db_for_init(&special).unwrap());
        let path = special.join(DB_FILENAME);
        let uri = sqlite_immutable_uri_from_str(path.to_str().unwrap(), cfg!(windows)).unwrap();
        let conn = Connection::open_with_flags(
            uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        assert_eq!(user_version(&conn).unwrap(), 5);
        assert_eq!(
            sqlite_immutable_uri_from_str("/tmp/a%?#", false).unwrap(),
            "file:///tmp/a%25%3F%23?immutable=1"
        );
        assert_eq!(
            sqlite_immutable_uri_from_str(r"\\server\share\a?#", true).unwrap(),
            "file:////server/share/a%3F%23?immutable=1"
        );
        assert_eq!(
            sqlite_immutable_uri_from_str(r"\\?\UNC\server\share\a", true).unwrap(),
            "file:////server/share/a?immutable=1"
        );
        assert_eq!(
            sqlite_immutable_uri_from_str(r"\\?\C:\data\a", true).unwrap(),
            "file:///C:/data/a?immutable=1"
        );
        assert!(sqlite_immutable_uri_from_str("relative", false).is_none());
        let mem_unc = Connection::open_with_flags(
            "file:////server/share/missing?mode=memory",
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI,
        );
        assert!(mem_unc.is_ok());
        let bad_auth = Connection::open_with_flags(
            "file://server/share/missing?mode=memory",
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap_err();
        assert!(bad_auth.to_string().contains("invalid uri authority"));
    }

    #[cfg(unix)]
    #[test]
    fn immutable_open_follows_symlink_target_and_reads_readonly_directory() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        std::fs::create_dir(&target).unwrap();
        std::fs::create_dir(&link).unwrap();
        drop(open_db_for_init(&target).unwrap());
        symlink(target.join(DB_FILENAME), link.join(DB_FILENAME)).unwrap();
        let wal = target.join("villv.db-wal");
        let alias_wal = link.join("villv.db-wal");
        let fail = |code| {
            move |_: &Path| {
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(code),
                    None,
                ))
            }
        };
        for code in [
            rusqlite::ffi::SQLITE_READONLY,
            rusqlite::ffi::SQLITE_CANTOPEN,
        ] {
            std::fs::write(&wal, b"data").unwrap();
            assert!(open_db_readonly_with(&link, fail(code)).is_err());
            std::fs::write(&wal, b"").unwrap();
            assert!(open_db_readonly_with(&link, fail(code)).is_ok());
            std::fs::remove_file(&wal).unwrap();
            assert!(open_db_readonly_with(&link, fail(code)).is_ok());
            std::fs::write(&alias_wal, b"data").unwrap();
            assert!(open_db_readonly_with(&link, fail(code)).is_err());
            std::fs::remove_file(&alias_wal).unwrap();
            assert!(open_db_readonly_with(&link, fail(code)).is_ok());
        }
        std::fs::set_permissions(
            target.join(DB_FILENAME),
            std::fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o555)).unwrap();
        let mut conn = open_db_readonly(&target).unwrap();
        let tx = conn.transaction().unwrap();
        assert_eq!(
            tx.query_row("SELECT count(*) FROM runs", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            0
        );
        drop(tx);
        drop(conn);
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&wal, b"data").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o555)).unwrap();
        let normal =
            Connection::open_with_flags(target.join(DB_FILENAME), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|conn| user_version(&conn));
        if normal.is_err() {
            assert!(open_db_readonly(&target).is_err());
        }
        assert!(open_db_readonly_with(&target, fail(rusqlite::ffi::SQLITE_READONLY)).is_err());
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    use tempfile::tempdir;

    #[test]
    fn init_creates_v5_and_rejects_nonempty_unversioned_db() {
        let dir = tempdir().unwrap();
        let conn = open_db_for_init(dir.path()).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 5);
        let tables = query(
            &conn,
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB 'sqlite_*' ORDER BY name",
            [],
            |row| row.get::<_, String>(0),
        ).unwrap();
        assert_eq!(
            tables,
            [
                "asks",
                "events",
                "id_counters",
                "node_deps",
                "nodes",
                "notes",
                "resource_cooldowns",
                "resource_quota_groups",
                "resource_roles",
                "resource_route_leases",
                "resource_routes",
                "resource_slot_leases",
                "resource_slots",
                "runs"
            ]
        );
        let journal: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
        let read = open_db_readonly(dir.path()).unwrap();
        assert!(read.is_readonly(rusqlite::DatabaseName::Main).unwrap());
        assert!(open_db_existing(dir.path()).is_ok());

        let dir = tempdir().unwrap();
        let conn = Connection::open(dir.path().join(DB_FILENAME)).unwrap();
        conn.execute_batch("CREATE TABLE sqliteX (id INTEGER)")
            .unwrap();
        drop(conn);
        let error = open_db_for_init(dir.path()).unwrap_err();
        assert_eq!(error.code(), "UNSUPPORTED_SCHEMA_VERSION");
        assert_eq!(error.details().unwrap()["found_version"], 0);
    }

    #[test]
    fn existing_database_admission_enforces_v5_write_and_v3_to_v5_readonly() {
        let dir = tempdir().unwrap();
        for open in [open_db_existing, open_db_readonly] {
            assert_eq!(open(dir.path()).unwrap_err().exit_code(), 4);
        }
        let conn = Connection::open(dir.path().join(DB_FILENAME)).unwrap();
        for version in [0, 1, -1, 2, 3, 4, 5, 6] {
            conn.pragma_update(None, "user_version", version).unwrap();
            if version == 5 {
                assert!(open_db_existing(dir.path()).is_ok());
                assert!(open_db_readonly(dir.path()).is_ok());
                assert!(open_db_for_init(dir.path()).is_ok());
                continue;
            }
            let error = open_db_existing(dir.path()).unwrap_err();
            assert_eq!(error.exit_code(), 3);
            assert_eq!(error.code(), "UNSUPPORTED_SCHEMA_VERSION");
            assert_eq!(
                error.details().unwrap(),
                &json!({"found_version": version, "supported_version": 5})
            );
            if (3..=5).contains(&version) {
                assert!(open_db_readonly(dir.path()).is_ok());
            } else {
                let error = open_db_readonly(dir.path()).unwrap_err();
                assert_eq!(error.exit_code(), 3);
                assert_eq!(error.code(), "UNSUPPORTED_SCHEMA_VERSION");
                assert_eq!(
                    error.details().unwrap(),
                    &json!({"found_version": version, "supported_version": 5})
                );
            }
            if version != 0 {
                let error = open_db_for_init(dir.path()).unwrap_err();
                assert_eq!(error.code(), "UNSUPPORTED_SCHEMA_VERSION");
                assert_eq!(user_version(&conn).unwrap(), version);
            }
        }
    }

    fn graph() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA_V5).unwrap();
        conn.execute_batch(
            "INSERT INTO runs(id, root_node_id, workspace, created_at)
             VALUES ('run1', 'r', '/work', 'now'), ('run2', 'other', '/other', 'now');",
        )
        .unwrap();
        insert_node(&conn, "r", "run1", None, 0, "active");
        insert_node(&conn, "other", "run2", None, 0, "active");
        conn
    }

    fn insert_node(
        conn: &Connection,
        id: &str,
        run: &str,
        parent: Option<&str>,
        depth: u32,
        status: &str,
    ) {
        conn.execute(
            "INSERT INTO nodes(id, run_id, parent_id, depth, status, attempt,
                               contract_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, '{\"goal\":\"test\"}', 'now', 'now')",
            params![id, run, parent, depth, status],
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn missing_database_accepts_non_utf8_path_in_diagnostic() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join(OsStr::from_bytes(b"missing-\xff"));
        let error = existing_db_path(&state).unwrap_err();
        assert_eq!(error.exit_code(), 4);
        assert_eq!(
            error.details().unwrap()["path"],
            state.join(DB_FILENAME).to_string_lossy().as_ref()
        );
    }

    #[test]
    fn mixed_cycle_preserves_phase_and_chooses_shortest_return() {
        let conn = graph();
        insert_node(&conn, "p", "run1", Some("r"), 1, "active");
        insert_node(&conn, "c", "run1", Some("p"), 2, "pending");
        insert_node(&conn, "x", "run1", Some("r"), 1, "pending");
        conn.execute_batch(
            "INSERT INTO node_deps VALUES ('c', 'x');
             INSERT INTO node_deps VALUES ('x', 'p');",
        )
        .unwrap();
        let error = check_mixed_cycle(&conn, "run1", "c").unwrap_err();
        assert_eq!(error.code(), "DEPENDENCY_CYCLE");
        assert_eq!(
            error.details().unwrap()["cycle_nodes"],
            json!(["c", "x", "p", "c"])
        );

        assert_eq!(
            error.details().unwrap()["dependency_edges"],
            json!([{"from": "c", "to": "x"}, {"from": "x", "to": "p"}])
        );
        assert_eq!(
            error.details().unwrap()["hierarchy_edges"],
            json!([{"from": "p", "to": "c"}])
        );

        conn.execute_batch("INSERT INTO node_deps VALUES ('c', 'p')")
            .unwrap();
        let error = check_mixed_cycle(&conn, "run1", "c").unwrap_err();
        assert_eq!(
            error.details().unwrap()["cycle_nodes"],
            json!(["c", "p", "c"])
        );

        conn.execute_batch("UPDATE nodes SET status = 'cancelled' WHERE id = 'c'")
            .unwrap();
        check_mixed_cycle(&conn, "run1", "c").unwrap();
    }

    #[test]
    fn mixed_cycle_checks_failed_start_and_completion_edges() {
        let conn = graph();
        insert_node(&conn, "p", "run1", Some("r"), 1, "failed");
        insert_node(&conn, "c", "run1", Some("p"), 2, "failed");
        insert_node(&conn, "x", "run1", Some("r"), 1, "pending");
        check_mixed_cycle(&conn, "run1", "c").unwrap();

        conn.execute_batch("INSERT INTO node_deps VALUES ('c', 'p')")
            .unwrap();
        assert_eq!(
            check_mixed_cycle(&conn, "run1", "c").unwrap_err().code(),
            "DEPENDENCY_CYCLE"
        );
        conn.execute_batch(
            "DELETE FROM node_deps;
             INSERT INTO node_deps VALUES ('p', 'x'), ('x', 'c');",
        )
        .unwrap();
        let error = check_mixed_cycle(&conn, "run1", "p").unwrap_err();
        assert_eq!(
            error.details().unwrap()["cycle_nodes"],
            json!(["p", "x", "c", "p"])
        );
    }

    #[test]
    fn completion_facts_distinguish_live_and_failed_descendants() {
        let conn = graph();
        insert_node(&conn, "a", "run1", Some("r"), 1, "active");
        insert_node(&conn, "p", "run1", Some("a"), 2, "pending");
        insert_node(&conn, "f", "run1", Some("a"), 2, "failed");
        insert_node(&conn, "d", "run1", Some("a"), 2, "done");
        conn.execute_batch(
            "INSERT INTO asks(id, run_id, node_id, attempt, status, question, created_at) VALUES
             ('own', 'run1', 'a', 1, 'open', '?', 'now'),
             ('deep', 'run1', 'p', 1, 'open', '?', 'now'),
             ('outside', 'run1', 'r', 1, 'open', '?', 'now');",
        )
        .unwrap();
        let facts = subtree_completion_facts(&conn, "a").unwrap();
        assert_eq!(facts.open_ask_ids, ["own", "deep"]);
        assert_eq!(facts.non_terminal_descendants, ["f", "p"]);
        assert_eq!(facts.pending_or_active_descendants, ["p"]);
        assert!(!evaluate_subtree_schedule(&conn, "a").unwrap()["a"].can_report_done());
    }

    #[test]
    fn scheduling_propagates_real_attention_and_clears_it_on_claim() {
        let conn = graph();
        insert_node(&conn, "a", "run1", Some("r"), 1, "active");
        insert_node(&conn, "b", "run1", Some("a"), 2, "active");
        insert_node(&conn, "c", "run1", Some("b"), 3, "active");
        conn.execute_batch(
            "INSERT INTO asks(id, run_id, node_id, attempt, status, question, created_at)
             VALUES ('ask1', 'run1', 'c', 1, 'open', '?', 'now')",
        )
        .unwrap();
        let schedule = evaluate_subtree_schedule(&conn, "r").unwrap();
        assert_eq!(schedule["a"].subtree_open_asks, 1);
        assert!(!schedule["a"].needs_attention);
        assert!(!schedule["c"].own_blockers_empty());

        conn.execute_batch("UPDATE asks SET status = 'answered'")
            .unwrap();
        let schedule = evaluate_subtree_schedule(&conn, "r").unwrap();
        assert!(schedule["c"].just_unblocked);
        assert!(schedule["a"].needs_attention);
        assert!(schedule["c"].can_report_done());

        conn.execute_batch("UPDATE nodes SET attempt = 2 WHERE id = 'c'")
            .unwrap();
        let schedule = evaluate_subtree_schedule(&conn, "r").unwrap();
        assert!(!schedule["c"].just_unblocked);
        assert!(!schedule["a"].needs_attention);

        conn.execute_batch("UPDATE nodes SET status = 'done' WHERE id = 'c'")
            .unwrap();
        let schedule = evaluate_subtree_schedule(&conn, "r").unwrap();
        assert!(schedule["a"].needs_attention);
        assert!(schedule["b"].can_report_done());
        assert!(!schedule["a"].can_report_done());
    }

    #[test]
    fn schedule_reads_dependency_status_outside_the_subtree() {
        let conn = graph();
        insert_node(&conn, "a", "run1", Some("r"), 1, "active");
        insert_node(&conn, "p", "run1", Some("a"), 2, "pending");
        insert_node(&conn, "x", "run1", Some("r"), 1, "active");
        conn.execute_batch("INSERT INTO node_deps VALUES ('p', 'x')")
            .unwrap();
        let schedule = evaluate_subtree_schedule(&conn, "a").unwrap();
        assert_eq!(schedule["p"].unsatisfied_deps, ["x"]);
        assert!(!schedule["p"].broken_dep());
        assert!(!schedule["a"].needs_attention);

        conn.execute_batch("UPDATE nodes SET status = 'cancelled' WHERE id = 'x'")
            .unwrap();
        let schedule = evaluate_subtree_schedule(&conn, "a").unwrap();
        assert!(schedule["p"].broken_dep());
        assert!(schedule["a"].needs_attention);
    }

    #[test]
    fn notes_follow_run_ancestry_scope_topic_and_supersession() {
        let conn = graph();
        insert_node(&conn, "a", "run1", Some("r"), 1, "active");
        insert_node(&conn, "b", "run1", Some("r"), 1, "active");
        insert_node(&conn, "c", "run1", Some("a"), 2, "active");
        conn.execute_batch(
            "INSERT INTO notes(id, run_id, node_id, author_node_id, scope, topic,
                               content, supersedes_note_id, created_at) VALUES
             ('old', 'run1', 'b', 'r', 'run', 'design', 'old', NULL, 'now'),
             ('new', 'run1', 'b', 'r', 'run', 'design', 'new', 'old', 'now'),
             ('sibling', 'run1', 'b', 'r', 'subtree', 'design', 'sibling', NULL, 'now'),
             ('parent', 'run1', 'a', 'a', 'subtree', 'design', 'parent', NULL, 'now'),
             ('self', 'run1', 'c', 'c', 'subtree', 'other', 'self', NULL, 'now'),
             ('outside', 'run2', 'other', 'other', 'run', 'design', 'outside', NULL, 'now');",
        )
        .unwrap();
        let node = get_node(&conn, "c").unwrap();
        let page = applicable_notes_for_node(&conn, &node, None, None, false, 2).unwrap();
        assert_eq!(
            page.notes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["self", "parent"]
        );
        assert_eq!(page.omitted, 1);
        let page =
            applicable_notes_for_node(&conn, &node, Some(NoteScope::Run), Some("design"), true, 10)
                .unwrap();
        assert_eq!(
            page.notes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ["new", "old"]
        );
        assert!(page.notes[1].superseded);
        let page = applicable_notes_for_node(
            &conn,
            &node,
            Some(NoteScope::Subtree),
            Some("design"),
            false,
            10,
        )
        .unwrap();
        assert_eq!(page.notes[0].id, "parent");
        assert_eq!(page.notes.len(), 1);
    }
}
