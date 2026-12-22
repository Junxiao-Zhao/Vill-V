use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Stdio},
};
use tempfile::TempDir;

struct Cli(TempDir);
impl Cli {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn db(&self) -> Connection {
        Connection::open(self.0.path().join("villv.db")).unwrap()
    }
    fn run(&self, args: &[&str], input: Option<&str>) -> (i32, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        cmd.arg("--state")
            .arg(self.0.path())
            .args(args)
            .env_remove("VLV_STATE")
            .env_remove("VLV_NOTIFY")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn().unwrap();
        if let Some(s) = input {
            child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
        }
        let result = child.wait_with_output().unwrap();
        let data: Value = serde_json::from_slice(&result.stdout).unwrap();
        (result.status.code().unwrap(), data)
    }
    fn ok(&self, args: &[&str]) -> Value {
        let (code, v) = self.run(args, None);
        assert_eq!(code, 0, "{args:?}: {v}");
        v["data"].clone()
    }
    fn init(&self) -> Value {
        self.ok(&["init", "--goal", "root"])
    }
    fn spawn(&self, parent: &str, actor: &str, extra: &[&str]) -> String {
        let mut a = vec!["spawn", parent, "--as", actor, "--goal", "child"];
        a.extend(extra);
        self.ok(&a)["node_id"].as_str().unwrap().to_owned()
    }
    fn trace(&self, run: &str) -> Value {
        self.ok(&["trace", "--run", run])
    }
    fn export(&self, run: &str) -> (Value, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.html");
        let (code, envelope) = self.run(
            &["trace", "--run", run, "--html", path.to_str().unwrap()],
            None,
        );
        assert_eq!(code, 0, "{envelope}");
        assert_eq!(envelope["vlv_schema"], "vlv/v0.1.0-beta.1");
        assert_eq!(envelope["command"], "trace");
        assert_eq!(envelope["ok"], true);
        assert_eq!(envelope["warnings"], json!([]));
        let html = std::fs::read_to_string(&path).unwrap();
        let receipt = &envelope["data"];
        assert_eq!(receipt["format"], "html");
        assert_eq!(
            receipt["html_path"],
            path.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(receipt["bytes_written"], html.len());
        let embedded = html
            .split_once("<script id=\"vlv-trace-data\" type=\"application/json\">")
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        assert!(!embedded.contains('<'));
        let mut snapshot: Value = serde_json::from_str(embedded).unwrap();
        for key in ["source", "observed_at", "run", "window"] {
            assert_eq!(receipt[key], snapshot[key]);
        }
        for key in [
            "nodes",
            "events",
            "notes",
            "asks",
            "dependencies",
            "amendments",
        ] {
            assert_eq!(
                receipt["counts"][key],
                snapshot[key].as_array().unwrap().len()
            );
        }
        let mut ordinary = self.trace(run);
        snapshot.as_object_mut().unwrap().remove("observed_at");
        ordinary.as_object_mut().unwrap().remove("observed_at");
        assert_eq!(snapshot, ordinary);
        (snapshot, html)
    }
}
#[test]
fn real_workflow_and_event_history() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let branch = c.spawn(root, root, &[]);
    c.ok(&["resume", &branch, "--as", &branch, "--attempt", "0"]);
    let leaf = c.spawn(&branch, &branch, &["--attempt", "1"]);
    let cancelled = c.spawn(root, root, &[]);
    c.ok(&["note", "add", &leaf, "--as", root, "--content", "ancestor"]);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "0"]);
    let ask = c.ok(&[
        "ask",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "1",
        "--question",
        "question",
        "--option",
        "x",
        "--context-ref",
        "/missing",
    ]);
    c.ok(&[
        "answer",
        ask["ask_id"].as_str().unwrap(),
        "--as",
        root,
        "--text",
        "yes",
        "--artifact",
        "artifact://a path?x=1&y=2",
    ]);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "1"]);
    c.ok(&[
        "report",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "2",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
        "--output",
        "/missing",
    ]);
    c.ok(&["cancel", &cancelled, "--as", root]);
    let (t, _) = c.export(run);
    assert_eq!(t["tree"]["shape"], "mixed_depth");
    assert_eq!(t["summary"]["leaf_outcomes"]["done_after_reclaim"], 1);
    assert_eq!(t["summary"]["leaf_outcomes"]["cancelled_unclaimed"], 1);
    let n = t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node_id"] == leaf)
        .unwrap();
    assert_eq!(n["intervals"].as_array().unwrap().len(), 2);
    assert_eq!(n["intervals"][0]["outcome"], "reclaimed");
    assert_eq!(n["intervals"][1]["outcome"], "reported_done");
    assert_eq!(n["report_revisions"][0]["attempt"], 2);
    assert_eq!(t["notes"][0]["author_relation"], "ancestor");
    assert_eq!(t["notes"][0]["relation_hops"], 2);
    assert_eq!(t["asks"][0]["status"], "answered");
    assert_eq!(t["asks"][0]["options"], json!(["x"]));
    assert_eq!(t["asks"][0]["context_refs"], json!(["/missing"]));
    assert_eq!(
        t["asks"][0]["artifact_refs"],
        json!(["artifact://a path?x=1&y=2"])
    );
    assert!(t["events"].as_array().unwrap().len() > 5);
    assert!(t["window"]["last_event_seq"].is_i64());
    for n in t["nodes"].as_array().unwrap() {
        for rev in n["contract_revisions"].as_array().unwrap() {
            let event = t["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["event_seq"] == rev["event_seq"])
                .unwrap();
            assert!(event["data"]["contract"].is_object());
        }
    }
}
#[test]
fn errors_and_corrupt_history() {
    let c = Cli::new();
    let (code, v) = c.run(&["trace", "--run", "missing"], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (4, "NOT_FOUND")
    );
    assert!(!c.0.path().join("villv.db").exists());
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let (code, v) = c.run(&["trace"], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (2, "USAGE_ERROR")
    );
    let (code, v) = c.run(&["trace", "--run", "missing"], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (4, "NOT_FOUND")
    );
    let db = c.db();
    db.execute("DELETE FROM events WHERE run_id=?1", [run])
        .unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "DATABASE_ERROR")
    );
    db.pragma_update(None, "user_version", 2).unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "UNSUPPORTED_SCHEMA_VERSION")
    );
}
#[test]
fn isolated_runs_and_opaque_values() {
    let c = Cli::new();
    let first = c.init();
    let run = first["run_id"].as_str().unwrap();
    let root = first["node_id"].as_str().unwrap();
    let contract = json!({"goal":"opaque","inputs":[{"id":"x","node":{"type":[1,2]}}]});
    let (code, spawn) = c.run(
        &["spawn", root, "--as", root, "--contract", "-"],
        Some(&contract.to_string()),
    );
    assert_eq!(code, 0, "{spawn}");
    let note = c.ok(&["note", "add", root, "--as", root, "--content", "first note"]);
    let second = c.ok(&["init", "--goal", "other", "--new-run"]);
    let other = second["run_id"].as_str().unwrap();
    let other_root = second["node_id"].as_str().unwrap();
    let dependency = c.spawn(other_root, other_root, &[]);
    let other_leaf = c.spawn(other_root, other_root, &["--after", &dependency]);
    let other_note = c.ok(&[
        "note",
        "add",
        &other_leaf,
        "--as",
        other_root,
        "--content",
        "other note",
    ]);
    c.ok(&["resume", &dependency, "--as", &dependency, "--attempt", "0"]);
    c.ok(&[
        "ask",
        &dependency,
        "--as",
        &dependency,
        "--attempt",
        "1",
        "--question",
        "other ask",
    ]);
    let t = c.trace(run);
    for key in ["asks", "dependencies"] {
        assert_eq!(t[key], json!([]));
    }
    assert!(t["events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["run_id"] == run));
    assert!(t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|n| n["run_id"] == run));
    assert_ne!(run, other);
    assert_eq!(t["nodes"][1]["contract"]["inputs"], contract["inputs"]);
    let db = c.db();
    let seqs: Vec<i64> = db
        .prepare("SELECT seq FROM events WHERE run_id=?1 ORDER BY seq")
        .unwrap()
        .query_map([run], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let trace_seqs: Vec<i64> = t["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event_seq"].as_i64().unwrap())
        .collect();
    assert_eq!(trace_seqs, seqs);
    let data: Value = db
        .query_row(
            "SELECT data_json FROM events WHERE run_id=?1 AND event_type='node_spawned'",
            [run],
            |r| r.get::<_, String>(0),
        )
        .map(|s| serde_json::from_str(&s).unwrap())
        .unwrap();
    assert_eq!(t["events"][1]["data"], data);
    db.execute(
        "UPDATE notes SET supersedes_note_id=?1 WHERE id=?2",
        [
            note["note_id"].as_str().unwrap(),
            other_note["note_id"].as_str().unwrap(),
        ],
    )
    .unwrap();
    let t = c.trace(run);
    assert_eq!(t["notes"].as_array().unwrap().len(), 1);
    assert_eq!(t["notes"][0]["note_id"], note["note_id"]);
    assert_eq!(t["notes"][0]["superseded"], false);
    assert!(t["notes"][0]["superseded_by_note_id"].is_null());
    assert_eq!(t["summary"]["notes"]["superseded"], 0);
    db.execute(
        "INSERT INTO node_deps (node_id, depends_on_node_id) VALUES (?1, ?2)",
        [root, other_root],
    )
    .unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "DATABASE_ERROR")
    );
}

#[test]
fn retry_failure_cascade_and_cancelled_asks() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let branch = c.spawn(root, root, &["--max-retries", "3"]);
    c.ok(&["resume", &branch, "--as", &branch, "--attempt", "0"]);
    let leaf = c.spawn(&branch, &branch, &["--attempt", "1", "--max-retries", "3"]);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "0"]);
    c.ok(&[
        "report",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "1",
        "--status",
        "failed",
        "--summary",
        "no output",
    ]);
    c.ok(&["retry", &leaf, "--as", &branch, "--attempt", "1"]);
    let t = c.trace(run);
    let n = t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node_id"] == leaf)
        .unwrap();
    assert_eq!(n["attempt"], 2);
    assert_eq!(n["last_report_attempt"], 1);
    assert_eq!(n["last_report_matches_current_attempt"], false);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "2"]);
    c.ok(&[
        "ask",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "3",
        "--question",
        "waiting",
    ]);
    c.ok(&["fail", &branch, "--as", root, "--cascade"]);
    let t = c.trace(run);
    let n = t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node_id"] == leaf)
        .unwrap();
    assert_eq!(
        n["intervals"][0]["outcome"],
        "reported_failed_without_outputs"
    );
    assert_eq!(n["intervals"][1]["outcome"], "cancelled");
    let b = t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node_id"] == branch)
        .unwrap();
    assert_eq!(b["intervals"][0]["outcome"], "failed_by_ancestor");
    assert_eq!(t["asks"][0]["status"], "cancelled");
    assert!(t["asks"][0]["ended_at"].is_string());
    let db = c.db();
    db.execute(
        "UPDATE events SET data_json='{}' WHERE event_type='node_failed'",
        [],
    )
    .unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "DATABASE_ERROR")
    );
}

#[test]
fn notes_amendments_open_and_missing_cancel_history() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let leaf = c.spawn(root, root, &[]);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "0"]);
    let note = c.ok(&[
        "note",
        "add",
        &leaf,
        "--as",
        root,
        "--scope",
        "subtree",
        "--content",
        "old",
    ]);
    c.ok(&[
        "note",
        "add",
        &leaf,
        "--as",
        root,
        "--scope",
        "subtree",
        "--content",
        "new",
        "--supersedes",
        note["note_id"].as_str().unwrap(),
    ]);
    let contract = json!({"goal":"revised","inputs":[{"id":"deep","node":{"type":"opaque"}}]});
    let (code, v) = c.run(
        &[
            "amend",
            &leaf,
            "--as",
            root,
            "--expected-contract-version",
            "1",
            "--contract",
            "-",
        ],
        Some(&contract.to_string()),
    );
    assert_eq!(code, 0, "{v}");
    c.ok(&[
        "ask",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "1",
        "--question",
        "waiting",
    ]);
    let (open, _) = c.export(run);
    assert_eq!(open["tree"]["shape"], "flat");
    assert_eq!(open["summary"]["open_claim_interval_count"], 1);
    assert_eq!(
        open["branches"][0]["span_end_offset_ms"],
        open["window"]["wall_ms"]
    );
    assert_eq!(open["notes"][0]["superseded"], true);
    assert_eq!(
        open["notes"][0]["superseded_by_note_id"],
        open["notes"][1]["note_id"]
    );
    assert_eq!(open["notes"][0]["author_relation"], "ancestor");
    assert_eq!(open["amendments"][0]["event_type"], "contract_amended");
    c.ok(&["cancel", &leaf, "--as", root]);
    let t = c.trace(run);
    assert_eq!(t["summary"]["leaf_outcomes"]["cancelled_after_claim"], 1);
    assert_eq!(t["asks"][0]["status"], "cancelled");
    let db = c.db();
    db.execute("UPDATE events SET data_json=json_set(data_json,'$.changes.cancelled_asks',json('[]')) WHERE event_type='node_cancelled'",[]).unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "DATABASE_ERROR")
    );
}

#[test]
fn trace_does_not_run_notification_or_read_references() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let sentinel = c.0.path().join("sentinel");
    let db = c.db();
    db.execute(
        "UPDATE runs SET notify_cmd=?1",
        [format!("touch {}", sentinel.display())],
    )
    .unwrap();
    let contract = json!({"goal":"references","inputs":["/not/a/real/file"]});
    let (code, v) = c.run(
        &["spawn", root, "--as", root, "--contract", "-"],
        Some(&contract.to_string()),
    );
    assert_eq!(code, 0, "{v}");
    let t = c.trace(run);
    assert!(!sentinel.exists());
    assert!(t["run"].get("notify_cmd").is_none());
    assert!(!t.to_string().contains("touch "));
    assert_eq!(t["nodes"][1]["contract"]["inputs"], contract["inputs"]);
}

#[test]
fn invalid_timestamp_and_cancelled_event_are_database_errors() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let leaf = c.spawn(root, root, &[]);
    c.ok(&["cancel", &leaf, "--as", root]);
    let db = c.db();
    db.execute(
        "UPDATE events SET data_json='{}' WHERE event_type='node_cancelled'",
        [],
    )
    .unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "DATABASE_ERROR")
    );
    db.execute("DELETE FROM events WHERE event_type='node_cancelled'", [])
        .unwrap();
    db.execute("UPDATE runs SET created_at='2023-02-29T00:00:00.000Z'", [])
        .unwrap();
    let (code, v) = c.run(&["trace", "--run", run], None);
    assert_eq!(
        (code, v["error"]["code"].as_str().unwrap()),
        (3, "DATABASE_ERROR")
    );
}

#[test]
fn same_millisecond_claims_and_completion_denominators() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let a = c.spawn(root, root, &[]);
    let b = c.spawn(root, root, &[]);
    let d = c.spawn(root, root, &["--max-retries", "3"]);
    let reclaimed = c.spawn(root, root, &[]);
    for id in [&a, &b] {
        c.ok(&["resume", id, "--as", id, "--attempt", "0"]);
        c.ok(&[
            "report",
            id,
            "--as",
            id,
            "--attempt",
            "1",
            "--contract-version",
            "1",
            "--status",
            "done",
            "--summary",
            "ok",
        ]);
    }
    c.ok(&["resume", &d, "--as", &d, "--attempt", "0"]);
    c.ok(&[
        "report",
        &d,
        "--as",
        &d,
        "--attempt",
        "1",
        "--status",
        "failed",
        "--summary",
        "partial",
        "--output",
        "/missing",
    ]);
    c.ok(&["retry", &d, "--as", root]);
    c.ok(&["resume", &d, "--as", &d, "--attempt", "2"]);
    c.ok(&[
        "report",
        &d,
        "--as",
        &d,
        "--attempt",
        "3",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
    ]);
    c.ok(&["resume", &reclaimed, "--as", &reclaimed, "--attempt", "0"]);
    c.ok(&["resume", &reclaimed, "--as", &reclaimed, "--attempt", "1"]);
    c.ok(&[
        "report",
        &reclaimed,
        "--as",
        &reclaimed,
        "--attempt",
        "2",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
    ]);
    let db = c.db();
    db.execute("UPDATE runs SET created_at='2024-01-01T00:00:00.000Z'", [])
        .unwrap();
    db.execute("UPDATE nodes SET created_at='2024-01-01T00:00:00.000Z',updated_at='2024-01-01T00:00:00.009Z'",[]).unwrap();
    db.execute(
        "UPDATE events SET created_at='2024-01-01T00:00:00.000Z'",
        [],
    )
    .unwrap();
    db.execute("UPDATE events SET created_at='2024-01-01T00:00:00.005Z' WHERE node_id=?1 AND event_type='node_reported'",[&a]).unwrap();
    db.execute("UPDATE events SET created_at='2024-01-01T00:00:00.005Z' WHERE node_id=?1 AND event_type IN ('node_resumed','node_reported')",[&b]).unwrap();
    db.execute("UPDATE events SET created_at=CASE WHEN event_type='node_resumed' THEN '2024-01-01T00:00:00.005Z' ELSE '2024-01-01T00:00:00.009Z' END WHERE node_id=?1 AND event_type IN ('node_resumed','node_reported')",[&reclaimed]).unwrap();
    let t = c.trace(run);
    assert_eq!(t["summary"]["claim_concurrency"]["peak"], 1);
    let o = &t["summary"]["leaf_outcomes"];
    assert_eq!(
        (
            o["done_first_pass"].as_i64().unwrap(),
            o["done_after_retry"].as_i64().unwrap(),
            o["done_total"].as_i64().unwrap(),
            o["total_leaves"].as_i64().unwrap()
        ),
        (2, 1, 4, 4)
    );
    assert_eq!(o["done_after_reclaim"], 1);
    let node = t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node_id"] == reclaimed)
        .unwrap();
    assert_eq!(node["intervals"].as_array().unwrap().len(), 2);
    assert_eq!(node["intervals"][0]["outcome"], "reclaimed");
    assert_eq!(node["intervals"][0]["start_offset_ms"], 5);
    assert_eq!(node["intervals"][0]["end_offset_ms"], 5);
    assert_eq!(node["intervals"][0]["duration_ms"], 0);
    assert_eq!(node["intervals"][1]["outcome"], "reported_done");
    assert_eq!(node["intervals"][1]["start_offset_ms"], 5);
    assert_eq!(node["intervals"][1]["end_offset_ms"], 9);
    assert_eq!(node["intervals"][1]["duration_ms"], 4);
    let intervals = &t["summary"]["leaf_claim_intervals"];
    assert_eq!(intervals["total_intervals"], 6);
    assert_eq!(
        intervals["by_outcome"]["reported_failed_with_outputs"]["count"],
        1
    );
    assert_eq!(intervals["total_duration_ms"], 9);
}

#[cfg(unix)]
#[test]
fn readonly_directory_snapshot_does_not_change_files() {
    use std::os::unix::fs::PermissionsExt;
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let db = c.db();
    db.pragma_update(None, "journal_mode", "DELETE").unwrap();
    drop(db);
    let path = c.0.path().join("villv.db");
    let before = std::fs::read(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(c.0.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let (t, _) = c.export(run);
    assert_eq!(t["tree"]["shape"], "single_root");
    assert_eq!(t["tree"]["total_leaves"], 1);
    assert_eq!(t["summary"]["leaf_outcomes"]["total_leaves"], 0);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(c.0.path()).unwrap().count(), 1);
    std::fs::set_permissions(c.0.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn overlapping_asks_are_unioned_within_claim_and_summed_per_ask() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let leaf = c.spawn(root, root, &[]);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "0"]);
    let a = c.ok(&[
        "ask",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "1",
        "--question",
        "first",
    ]);
    let b = c.ok(&[
        "ask",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "1",
        "--question",
        "second",
    ]);
    let aid = a["ask_id"].as_str().unwrap();
    let bid = b["ask_id"].as_str().unwrap();
    c.ok(&["answer", aid, "--as", root, "--text", "yes"]);
    c.ok(&["answer", bid, "--as", root, "--text", "yes"]);
    c.ok(&[
        "report",
        &leaf,
        "--as",
        &leaf,
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
    ]);
    let db = c.db();
    db.execute("UPDATE runs SET created_at='2024-01-01T00:00:00.000Z'", [])
        .unwrap();
    db.execute("UPDATE nodes SET created_at='2024-01-01T00:00:00.000Z',updated_at='2024-01-01T00:00:00.010Z'",[]).unwrap();
    db.execute(
        "UPDATE events SET created_at='2024-01-01T00:00:00.000Z'",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE events SET created_at='2024-01-01T00:00:00.010Z' WHERE event_type='node_reported'",
        [],
    )
    .unwrap();
    db.execute("UPDATE asks SET created_at='2024-01-01T00:00:00.002Z',answered_at='2024-01-01T00:00:00.008Z' WHERE id=?1",[aid]).unwrap();
    db.execute("UPDATE asks SET created_at='2024-01-01T00:00:00.004Z',answered_at='2024-01-01T00:00:00.009Z' WHERE id=?1",[bid]).unwrap();
    let t = c.trace(run);
    assert_eq!(t["summary"]["asks"]["total_wait_ms"], 11);
    assert_eq!(t["nodes"][1]["intervals"][0]["ask_wait_ms"], 7);
}

#[test]
fn dependency_amendments_and_opaque_reports_are_preserved() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let dependency = c.spawn(root, root, &[]);
    let leaf = c.spawn(root, root, &[]);
    c.ok(&[
        "amend",
        &leaf,
        "--as",
        root,
        "--expected-contract-version",
        "1",
        "--add-after",
        &dependency,
    ]);
    let (t, _) = c.export(run);
    assert_eq!(
        t["dependencies"],
        json!([{"node_id":leaf,"depends_on_node_id":dependency}])
    );
    assert_eq!(t["amendments"][0]["add_after"], json!([dependency]));
    c.ok(&[
        "amend",
        &leaf,
        "--as",
        root,
        "--expected-contract-version",
        "1",
        "--drop-after",
        &dependency,
    ]);
    c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "0"]);
    let report = json!({"status":"done","summary":"opaque","outputs":[{"id":"o","node":{"type":[1,2]}}],"score":{"id":"s","type":{"node":2}},"escalations":[{"type":"e","node":[1]}],"followups":[{"id":"f","node":{"type":"v"}}]});
    let (code, v) = c.run(
        &[
            "report",
            &leaf,
            "--as",
            &leaf,
            "--attempt",
            "1",
            "--contract-version",
            "1",
            "--file",
            "-",
        ],
        Some(&report.to_string()),
    );
    assert_eq!(code, 0, "{v}");
    let t = c.trace(run);
    assert_eq!(t["summary"]["dependencies"]["current_edges"], 0);
    let n = t["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node_id"] == leaf)
        .unwrap();
    assert_eq!(n["last_report"], report);
    let seq = &n["report_revisions"][0]["event_seq"];
    let event = t["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| &e["event_seq"] == seq)
        .unwrap();
    assert_eq!(event["data"]["report"], report);
}

#[test]
fn corrupt_tree_and_required_history_fields_are_database_errors() {
    for corruption in [
        "self_parent",
        "missing_parent",
        "spawn_goal",
        "report_summary",
        "claimed_at",
    ] {
        let c = Cli::new();
        let init = c.init();
        let run = init["run_id"].as_str().unwrap();
        let root = init["node_id"].as_str().unwrap();
        let leaf = c.spawn(root, root, &[]);
        c.ok(&["resume", &leaf, "--as", &leaf, "--attempt", "0"]);
        c.ok(&[
            "report",
            &leaf,
            "--as",
            &leaf,
            "--attempt",
            "1",
            "--contract-version",
            "1",
            "--status",
            "done",
            "--summary",
            "done",
        ]);
        let db = c.db();
        match corruption {
            "self_parent" => db.execute("UPDATE nodes SET parent_id=id WHERE id=?1", [&leaf]),
            "missing_parent" => db.execute("UPDATE nodes SET parent_id=NULL WHERE id=?1", [&leaf]),
            "spawn_goal" => db.execute("UPDATE events SET data_json=json_remove(data_json,'$.contract.goal') WHERE node_id=?1 AND event_type='node_spawned'", [&leaf]),
            "report_summary" => db.execute("UPDATE events SET data_json=json_remove(data_json,'$.report.summary') WHERE node_id=?1 AND event_type='node_reported'", [&leaf]),
            "claimed_at" => db.execute("UPDATE nodes SET claimed_at='bad' WHERE id=?1", [&leaf]),
            _ => unreachable!(),
        }.unwrap();
        let (code, v) = c.run(&["trace", "--run", run], None);
        assert_eq!(
            (code, v["error"]["code"].as_str().unwrap()),
            (3, "DATABASE_ERROR"),
            "{corruption}"
        );
    }
}

#[test]
fn container_cancel_closes_child_and_open_snapshot_progresses_to_done() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let container = c.spawn(root, root, &[]);
    c.ok(&["resume", &container, "--as", &container, "--attempt", "0"]);
    let child = c.spawn(&container, &container, &["--attempt", "1"]);
    c.ok(&["resume", &child, "--as", &child, "--attempt", "0"]);
    let completed = c.spawn(root, root, &[]);
    c.ok(&["resume", &completed, "--as", &completed, "--attempt", "0"]);
    let before = c.trace(run);
    let find = |t: &Value, id: &str| {
        t["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["node_id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(find(&before, &completed)["intervals"][0]["outcome"], "open");
    c.ok(&[
        "report",
        &completed,
        "--as",
        &completed,
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
    ]);
    c.ok(&["cancel", &container, "--as", root]);
    let after = c.trace(run);
    assert_eq!(
        find(&after, &completed)["intervals"][0]["outcome"],
        "reported_done"
    );
    assert_eq!(find(&after, &child)["intervals"][0]["outcome"], "cancelled");
}

#[test]
fn html_escapes_arbitrary_values_and_stays_offline() {
    let c = Cli::new();
    let text = "</script> </ScRiPt > </SCRIPT> <!-- --> <img src=x onerror=1> __VLV_TRACE_JSON__ & \" Unicode 雪 \u{2028}\u{2029}";
    let init = c.ok(&["init", "--goal", text]);
    let run = init["run_id"].as_str().unwrap();
    let root = init["node_id"].as_str().unwrap();
    let contract = json!({"goal":text,"inputs":[{"text":text,"number":9007199254740993_u64}]});
    let (code, spawned) = c.run(
        &["spawn", root, "--as", root, "--contract", "-"],
        Some(&contract.to_string()),
    );
    assert_eq!(code, 0, "{spawned}");
    let leaf = spawned["data"]["node_id"].as_str().unwrap();
    c.ok(&["note", "add", leaf, "--as", root, "--content", text]);
    c.ok(&["resume", leaf, "--as", leaf, "--attempt", "0"]);
    let ask = c.ok(&[
        "ask",
        leaf,
        "--as",
        leaf,
        "--attempt",
        "1",
        "--question",
        text,
    ]);
    c.ok(&[
        "answer",
        ask["ask_id"].as_str().unwrap(),
        "--as",
        root,
        "--text",
        text,
    ]);
    c.ok(&[
        "report",
        leaf,
        "--as",
        leaf,
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        text,
    ]);
    let (snapshot, html) = c.export(run);
    assert_eq!(snapshot["nodes"][0]["contract"]["goal"], text);
    assert_eq!(
        snapshot["nodes"][1]["contract"]["inputs"],
        contract["inputs"]
    );
    assert_eq!(snapshot["notes"][0]["content"], text);
    assert_eq!(snapshot["asks"][0]["question"], text);
    assert_eq!(snapshot["nodes"][1]["last_report"]["summary"], text);
    assert!(!html.contains("http://") && !html.contains("https://"));
}

#[test]
fn html_rejects_existing_or_invalid_paths_without_overwriting() {
    let c = Cli::new();
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("existing");
    std::fs::write(&existing, b"original").unwrap();
    let db = c.0.path().join("villv.db");
    let db_before = std::fs::read(&db).unwrap();
    for path in [&existing, dir.path(), db.as_path()] {
        let (code, result) = c.run(
            &["trace", "--run", run, "--html", path.to_str().unwrap()],
            None,
        );
        assert_eq!(
            (code, result["error"]["code"].as_str().unwrap()),
            (5, "CONFLICT")
        );
    }
    assert_eq!(std::fs::read(existing).unwrap(), b"original");
    assert_eq!(std::fs::read(db).unwrap(), db_before);
    let (code, result) = c.run(&["trace", "--run", run, "--html", ""], None);
    assert_eq!(
        (code, result["error"]["code"].as_str().unwrap()),
        (2, "USAGE_ERROR")
    );
    let missing = dir.path().join("missing/report.html");
    let (code, result) = c.run(
        &["trace", "--run", run, "--html", missing.to_str().unwrap()],
        None,
    );
    assert_eq!(
        (code, result["error"]["code"].as_str().unwrap()),
        (3, "IO_ERROR")
    );
}

#[test]
fn html_database_errors_never_create_output() {
    let c = Cli::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.html");
    let target = path.to_str().unwrap();
    let check = |run: &str, expected: (i32, &str)| {
        let (code, result) = c.run(&["trace", "--run", run, "--html", target], None);
        assert_eq!((code, result["error"]["code"].as_str().unwrap()), expected);
        assert!(!path.exists());
    };
    check("missing", (4, "NOT_FOUND"));
    let init = c.init();
    let run = init["run_id"].as_str().unwrap();
    check("missing", (4, "NOT_FOUND"));
    let db = c.db();
    db.pragma_update(None, "user_version", 2).unwrap();
    check(run, (3, "UNSUPPORTED_SCHEMA_VERSION"));
    db.pragma_update(None, "user_version", 3).unwrap();
    db.execute("DELETE FROM events WHERE run_id=?1", [run])
        .unwrap();
    check(run, (3, "DATABASE_ERROR"));
}
