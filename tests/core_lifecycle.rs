use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::TempDir;

struct Cli {
    dir: TempDir,
    launcher: Option<&'static str>,
}
impl Cli {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            launcher: None,
        }
    }
    fn db(&self) -> Connection {
        Connection::open(self.dir.path().join("villv.db")).unwrap()
    }
    fn row_counts(&self) -> (i64, i64) {
        self.db()
            .query_row(
                "SELECT (SELECT count(*) FROM nodes), (SELECT count(*) FROM events)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }
    fn run(&self, args: &[&str], input: Option<&str>) -> (i32, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        cmd.arg("--state")
            .arg(self.dir.path())
            .args(args)
            .env_remove("VLV_NOTIFY")
            .env_remove("VLV_STATE")
            .env_remove("VLV_LAUNCHER")
            .env("VLV_ACTOR", "ignored")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(launcher) = self.launcher {
            cmd.env("VLV_LAUNCHER", launcher);
        }
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = input {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let value: Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{args:?}: {e}: {text}"));
        assert_eq!(value["vlv_schema"], "vlv/v0.1.0-beta.1");
        assert!(value.get("next_actions").is_none() && value.get("wake").is_none());
        let code = out.status.code().unwrap();
        if code == 0 {
            assert_eq!(value["ok"], true);
            assert!(value["warnings"].is_array());
        } else {
            assert_eq!(value["ok"], false);
            assert_eq!(value["error"]["exit_code"], code);
            assert!(value["error"]["message"]
                .as_str()
                .is_some_and(|s| !s.is_empty()));
            assert!(value["error"]["details"].is_object());
        }
        (code, value)
    }
    fn ok(&self, args: &[&str]) -> Value {
        let (code, v) = self.run(args, None);
        assert_eq!(code, 0, "{args:?}: {v}");
        assert_eq!(v["warnings"], json!([]));
        v["data"].clone()
    }
    fn err(&self, args: &[&str], exit: i32, code: &str) -> Value {
        let (actual, v) = self.run(args, None);
        assert_eq!(actual, exit, "{args:?}: {v}");
        assert_eq!(v["error"]["code"], code);
        v["error"].clone()
    }
    fn init(&self) -> String {
        self.ok(&["init", "--goal", "root"])["node_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn spawn(&self, parent: &str, actor: &str, extra: &[&str]) -> String {
        let mut args = vec!["spawn", parent, "--as", actor, "--goal", "child"];
        args.extend_from_slice(extra);
        self.ok(&args)["node_id"].as_str().unwrap().to_owned()
    }
    fn resume(&self, id: &str, attempt: &str) {
        self.ok(&["resume", id, "--as", id, "--attempt", attempt]);
    }
}

#[test]
fn schema_admission_and_cli_surface() {
    let c = Cli::new();
    c.init();
    let db = c.db();
    let v: i32 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, 5);
    let mut stmt=db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT GLOB 'sqlite_*' ORDER BY name").unwrap();
    let names: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        names,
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
    let columns: Vec<String> = db
        .prepare("PRAGMA table_info(nodes)")
        .unwrap()
        .query_map([], |row| row.get(1))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!columns.iter().any(|name| name == "spawn_fingerprint"));
    for command in [
        "wait", "lease", "release", "event", "locate", "bind", "decide", "pick", "inbox", "export",
    ] {
        c.err(&[command], 2, "USAGE_ERROR");
    }
    c.err(&["resource", "select"], 2, "USAGE_ERROR");
    let root = c.ok(&["tree"])["runs"][0]["root_node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.err(&["spawn", &root, "--goal", "x"], 2, "USAGE_ERROR");
    for version in [1, 2, 3, 4, -1, 0] {
        let d = Cli::new();
        let db = d.db();
        db.pragma_update(None, "user_version", version).unwrap();
        if version == 0 {
            db.execute_batch("CREATE TABLE sqliteX(id INTEGER)")
                .unwrap();
        }
        drop(db);
        let e = d.err(&["init", "--goal", "x"], 3, "UNSUPPORTED_SCHEMA_VERSION");
        assert_eq!(e["details"]["found_version"], version);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .arg("--state")
        .arg(c.dir.path())
        .args(["--human", "show", &root])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["error"]["code"], "USAGE_ERROR");
}

#[test]
fn init_spawn_contracts_and_idempotency() {
    let c = Cli::new();
    let workspace = c.dir.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let (exit, v) = c.run(
        &[
            "init",
            "--contract",
            "-",
            "--workspace",
            workspace.to_str().unwrap(),
            "--max-depth",
            "4",
            "--max-children",
            "5",
            "--max-retries",
            "2",
            "--notify",
            "true",
        ],
        Some(r#"{"goal":"root"}"#),
    );
    assert_eq!(exit, 0, "{v}");
    let root = v["data"]["node_id"].as_str().unwrap();
    let db = c.db();
    let (depth, notify): (i64, String) = db
        .query_row("SELECT max_depth, notify_cmd FROM runs", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((depth, notify), (4, "true".to_owned()));
    assert_eq!(v["data"]["status"], "active");
    assert_eq!(v["data"]["attempt"], 1);
    assert!(v["data"].get("node").is_none());
    assert!(v["data"].get("root_node_id").is_none());
    let event: String = db
        .query_row(
            "SELECT data_json FROM events WHERE event_type='run_initialized'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let event: Value = serde_json::from_str(&event).unwrap();
    assert_eq!(event["contract_version"], 1);
    assert_eq!(event["contract"]["goal"], "root");
    drop(db);
    let e = c.err(
        &[
            "init",
            "--goal",
            "another",
            "--workspace",
            c.dir.path().to_str().unwrap(),
        ],
        3,
        "ACTIVE_RUN_EXISTS",
    );
    assert!(e["details"]["candidate_roots"].is_array());
    c.ok(&["init", "--goal", "another", "--new-run"]);
    let a = c.spawn(root, root, &[]);
    let b = c.spawn(root, root, &[]);
    let d = c.ok(&[
        "spawn",
        root,
        "--as",
        root,
        "--goal",
        "work",
        "--scope",
        "scope",
        "--acceptance",
        "yes",
        "--after",
        &a,
        "--after",
        &b,
        "--key",
        "k",
    ]);
    assert!(d.get("node").is_none());
    let id = d["node_id"].as_str().unwrap();
    let brief = d["brief"].as_str().unwrap();
    for part in [
        format!("vlv resume {id} --attempt 0"),
        "--status done".into(),
        "--status failed".into(),
        "turn".into(),
    ] {
        assert!(brief.contains(&part), "{brief}");
    }
    assert_eq!(
        c.ok(&[
            "spawn",
            root,
            "--as",
            root,
            "--goal",
            "work",
            "--scope",
            "scope",
            "--acceptance",
            "yes",
            "--after",
            &a,
            "--after",
            &b,
            "--key",
            "k"
        ])["idempotent_reused"],
        true
    );
    let e = c.err(
        &[
            "spawn",
            root,
            "--as",
            root,
            "--goal",
            "different",
            "--key",
            "k",
        ],
        5,
        "CONFLICT",
    );
    assert_eq!(e["details"]["existing_node_id"], id);
    c.err(
        &[
            "spawn",
            root,
            "--as",
            root,
            "--goal",
            "x",
            "--after",
            &format!("{a},{b}"),
        ],
        4,
        "NOT_FOUND",
    );
    let db = c.db();
    let raw: String = db
        .query_row(
            "SELECT data_json FROM events WHERE node_id=? AND event_type='node_spawned'",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    let event: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(event["contract_version"], 1);
    assert_eq!(event["contract"]["goal"], "work");
    drop(db);
    c.ok(&["cancel", id, "--as", root]);
    let fresh = c.ok(&["spawn", root, "--as", root, "--goal", "work", "--key", "k"]);
    assert_ne!(fresh["node_id"], id);
}

#[test]
fn report_retry_and_tree_history() {
    let c = Cli::new();
    let root = c.init();
    let child = c.spawn(&root, &root, &[]);
    c.resume(&child, "0");
    c.err(
        &[
            "report",
            &child,
            "--as",
            &child,
            "--attempt",
            "1",
            "--status",
            "done",
            "--summary",
            "ok",
        ],
        2,
        "USAGE_ERROR",
    );
    let e = c.err(
        &[
            "report",
            &child,
            "--as",
            &child,
            "--attempt",
            "1",
            "--contract-version",
            "9",
            "--status",
            "done",
            "--summary",
            "ok",
        ],
        5,
        "CONFLICT",
    );
    assert_eq!(e["details"]["expected_contract_version"], 9);
    assert_eq!(e["details"]["current_contract_version"], 1);
    assert!(e["message"].as_str().unwrap().contains("show"));
    c.ok(&[
        "ask",
        &child,
        "--as",
        &child,
        "--attempt",
        "1",
        "--question",
        "help",
    ]);
    c.ok(&[
        "report",
        &child,
        "--as",
        &child,
        "--attempt",
        "1",
        "--contract-version",
        "9",
        "--status",
        "failed",
        "--summary",
        "oops",
        "--output",
        "a",
        "--output",
        "b",
    ]);
    let show = c.ok(&["show", &child]);
    assert_eq!(show["status"], "failed");
    assert_eq!(show["last_report_attempt"], 1);
    assert_eq!(show["last_report"]["outputs"], json!(["a", "b"]));
    assert_eq!(show["asks"][0]["status"], "cancelled");
    let retry = c.ok(&["retry", &child, "--as", &root]);
    assert_eq!(retry["attempt"], 2);
    assert_eq!(retry["retry_count"], 1);
    let resumed = c.ok(&["resume", &child, "--as", &child, "--attempt", "2"]);
    assert_eq!(resumed["last_report_attempt"], 1);
    assert_eq!(resumed["attempt"], 3);
    let (code, v) = c.run(
        &[
            "report",
            &child,
            "--as",
            &child,
            "--attempt",
            "3",
            "--contract-version",
            "1",
            "--file",
            "-",
        ],
        Some(r#"{"status":"done","summary":"finished"}"#),
    );
    assert_eq!(code, 0, "{v}");
    c.err(&["cancel", &child, "--as", &root], 3, "INVALID_STATUS");
    let file = c.dir.path().join("report.json");
    std::fs::write(&file, r#"{"status":"done","summary":"root complete"}"#).unwrap();
    c.ok(&[
        "report",
        &root,
        "--as",
        &root,
        "--file",
        file.to_str().unwrap(),
    ]);
    let tree = c.run(&["tree"], None).1;
    assert_eq!(tree["data"]["runs"], json!([]));
    assert_eq!(tree["warnings"][0]["code"], "NO_ACTIVE_RUNS");
    assert_eq!(
        c.ok(&["tree", "--all"])["runs"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn mixed_cycles_amend_and_retry_rollback() {
    let c = Cli::new();
    let r = c.init();
    let p = c.spawn(&r, &r, &[]);
    c.resume(&p, "0");
    let e = c.err(
        &[
            "spawn",
            &p,
            "--as",
            &p,
            "--attempt",
            "1",
            "--goal",
            "cycle",
            "--after",
            &p,
        ],
        3,
        "DEPENDENCY_CYCLE",
    );
    assert!(e["details"]["cycle_nodes"].as_array().unwrap().len() >= 2);
    let child = c.spawn(&p, &p, &["--attempt", "1"]);
    let x = c.spawn(&r, &r, &["--after", &child]);
    c.ok(&["fail", &child, "--as", &p, "--attempt", "1"]);
    c.ok(&["fail", &p, "--as", &r]);
    let e = c.err(
        &["amend", &child, "--as", &r, "--add-after", &p],
        3,
        "DEPENDENCY_CYCLE",
    );
    assert!(e["details"]["cycle_nodes"].is_array());
    let e = c.err(
        &["amend", &p, "--as", &r, "--add-after", &x],
        3,
        "DEPENDENCY_CYCLE",
    );
    assert!(e["details"]["cycle_nodes"].is_array());
    let db = c.db();
    let count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM node_deps WHERE node_id=?1 AND depends_on_node_id=?2",
            params![p, x],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    db.execute("INSERT INTO node_deps VALUES (?1,?2)", params![p, x])
        .unwrap();
    drop(db);
    let e = c.err(&["retry", &p, "--as", &r], 3, "DEPENDENCY_CYCLE");
    assert!(!e["details"]["dependency_edges"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!e["details"]["hierarchy_edges"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(e["message"].as_str().unwrap().contains("--drop-after"));
    let show = c.ok(&["show", &p]);
    assert_eq!(show["status"], "failed");
    assert_eq!(show["retry_count"], 0);
    assert_eq!(show["attempt"], 1);
    let db = c.db();
    db.execute("UPDATE nodes SET status='cancelled' WHERE id=?1", [&x])
        .unwrap();
    drop(db);
    c.ok(&["retry", &p, "--as", &r]);
}

#[test]
fn amend_contract_and_dependency_changes_preserve_versions_and_ceiling() {
    let c = Cli::new();
    let root = c.ok(&["init", "--goal", "root", "--max-depth", "2"])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a = c.spawn(&root, &root, &[]);
    let b = c.spawn(&root, &root, &[]);
    c.err(&["amend", &a, "--as", &root], 2, "USAGE_ERROR");
    c.ok(&[
        "amend",
        &a,
        "--as",
        &root,
        "--add-after",
        &b,
        "--add-after",
        &b,
    ]);
    c.ok(&[
        "amend",
        &a,
        "--as",
        &root,
        "--drop-after",
        &b,
        "--drop-after",
        &b,
    ]);
    let show = c.ok(&["show", &a, "--full"]);
    assert_eq!(show["contract_version"], 1);
    assert!(show["deps"].as_array().unwrap().is_empty());
    assert_eq!(show["recent_events"][0]["event_type"], "deps_amended");
    assert!(show["recent_events"][0]["event_seq"].is_number());
    let file = c.dir.path().join("contract.json");
    std::fs::write(&file, r#"{"goal":"revised","budget":{"max_depth":1}}"#).unwrap();
    c.ok(&[
        "amend",
        &a,
        "--as",
        &root,
        "--contract",
        file.to_str().unwrap(),
    ]);
    let show = c.ok(&["show", &a, "--full"]);
    assert_eq!(show["contract_version"], 2);
    assert_eq!(show["recent_events"][0]["event_type"], "contract_amended");
    assert_eq!(
        show["recent_events"][0]["data"]["contract"]["goal"],
        "revised"
    );
    std::fs::write(&file, r#"{"goal":"unbounded"}"#).unwrap();
    c.err(
        &[
            "amend",
            &root,
            "--as",
            &root,
            "--contract",
            file.to_str().unwrap(),
        ],
        3,
        "BUDGET_EXCEEDED",
    );
    std::fs::write(&file, r#"{"goal":"too deep","budget":{"max_depth":2}}"#).unwrap();
    c.err(
        &[
            "amend",
            &a,
            "--as",
            &root,
            "--contract",
            file.to_str().unwrap(),
        ],
        3,
        "BUDGET_EXCEEDED",
    );
    c.resume(&a, "0");
    c.err(
        &["amend", &a, "--as", &root, "--add-after", &b],
        3,
        "INVALID_STATUS",
    );
}

#[test]
fn fail_and_cancel_report_cross_subtree_dependents() {
    let c = Cli::new();
    let r = c.init();
    let p = c.spawn(&r, &r, &[]);
    c.resume(&p, "0");
    let child = c.spawn(&p, &p, &["--attempt", "1"]);
    c.resume(&child, "0");
    c.ok(&[
        "ask",
        &child,
        "--as",
        &child,
        "--attempt",
        "1",
        "--question",
        "help",
    ]);
    let dependent = c.spawn(&r, &r, &["--after", &child]);
    let parent_dep = c.spawn(&r, &r, &["--after", &p]);
    let result = c.ok(&["fail", &p, "--as", &r, "--cascade"]);
    assert!(result["cancelled_descendants"]
        .as_array()
        .unwrap()
        .contains(&json!(child)));
    assert!(result["affected_dependents"]
        .as_array()
        .unwrap()
        .contains(&json!(dependent)));
    assert!(!result["affected_dependents"]
        .as_array()
        .unwrap()
        .contains(&json!(parent_dep)));
    assert_eq!(c.ok(&["show", &child])["asks"][0]["status"], "cancelled");
    let result = c.ok(&["cancel", &p, "--as", &r]);
    assert!(result["cancelled_nodes"]
        .as_array()
        .unwrap()
        .contains(&json!(p)));
    assert!(result["affected_dependents"]
        .as_array()
        .unwrap()
        .contains(&json!(parent_dep)));
    c.err(&["cancel", &p, "--as", &r], 3, "INVALID_STATUS");
}

#[test]
fn inherited_budgets_and_root_rescue() {
    let c = Cli::new();
    let r = c.ok(&[
        "init",
        "--goal",
        "root",
        "--max-depth",
        "2",
        "--max-children",
        "1",
        "--max-retries",
        "1",
    ])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let p = c.spawn(&r, &r, &["--max-depth", "1"]);
    let e = c.err(
        &["spawn", &r, "--as", &r, "--goal", "extra"],
        3,
        "BUDGET_EXCEEDED",
    );
    let message = e["message"].as_str().unwrap();
    assert!(message.contains("non-cancelled") && message.contains("done"));
    assert!(!message.contains("ask root"));
    c.resume(&p, "0");
    let child = c.spawn(&p, &p, &["--attempt", "1"]);
    c.err(
        &["spawn", &p, "--as", &p, "--attempt", "1", "--goal", "extra"],
        3,
        "BUDGET_EXCEEDED",
    );
    c.resume(&child, "0");
    let e = c.err(
        &[
            "spawn",
            &child,
            "--as",
            &child,
            "--attempt",
            "1",
            "--goal",
            "deep",
        ],
        3,
        "BUDGET_EXCEEDED",
    );
    assert!(e["message"]
        .as_str()
        .unwrap()
        .contains("run max_depth ceiling is immutable"));
    let amendable = Cli::new();
    let ar = amendable.ok(&["init", "--goal", "root", "--max-depth", "3"])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ap = amendable.spawn(&ar, &ar, &["--max-depth", "1"]);
    amendable.resume(&ap, "0");
    let ac = amendable.spawn(&ap, &ap, &["--attempt", "1"]);
    amendable.resume(&ac, "0");
    let ae = amendable.err(
        &[
            "spawn",
            &ac,
            "--as",
            &ac,
            "--attempt",
            "1",
            "--goal",
            "too deep for parent",
        ],
        3,
        "BUDGET_EXCEEDED",
    );
    assert_eq!(ae["details"]["limit_source_node_id"], ap);
    let amend_msg = ae["message"].as_str().unwrap();
    assert!(amend_msg.contains("amend") && !amend_msg.contains("immutable"));
    c.ok(&[
        "report",
        &child,
        "--as",
        &child,
        "--attempt",
        "1",
        "--status",
        "failed",
        "--summary",
        "bad",
    ]);
    c.ok(&["retry", &child, "--as", &p, "--attempt", "1"]);
    c.resume(&child, "2");
    c.ok(&[
        "report",
        &child,
        "--as",
        &child,
        "--attempt",
        "3",
        "--status",
        "failed",
        "--summary",
        "bad",
    ]);
    let e = c.err(
        &["retry", &child, "--as", &p, "--attempt", "1"],
        3,
        "BUDGET_EXCEEDED",
    );
    assert_eq!(e["details"]["limit_source_node_id"], r);
    c.ok(&["cancel", &p, "--as", &r]);
    c.ok(&[
        "report",
        &r,
        "--as",
        &r,
        "--status",
        "failed",
        "--summary",
        "bad",
    ]);
    let out = c.ok(&["retry", &r, "--as", &r]);
    assert_eq!(out["status"], "active");
    assert_eq!(out["attempt"], 2);
}

#[test]
fn show_recovery_context_and_tree_inbox() {
    let c = Cli::new();
    let r = c.init();
    let p = c.spawn(&r, &r, &[]);
    c.resume(&p, "0");
    let dep = c.spawn(&r, &r, &[]);
    let child = c.spawn(&p, &p, &["--attempt", "1", "--after", &dep]);
    c.ok(&["note", "add", &r, "--as", &r, "--content", "shared"]);
    for i in 0..12 {
        c.ok(&[
            "ask",
            &p,
            "--as",
            &p,
            "--attempt",
            "1",
            "--question",
            &format!("question {i}"),
        ]);
    }
    let show = c.ok(&["show", &p, "--full"]);
    assert!(show.get("node").is_none());
    for key in [
        "status",
        "attempt",
        "retry_count",
        "contract_version",
        "contract",
        "last_report",
        "last_report_attempt",
    ] {
        assert!(show.get(key).is_some(), "{key}");
    }
    assert_eq!(show["asks"].as_array().unwrap().len(), 12);
    assert_eq!(show["notes"].as_array().unwrap().len(), 1);
    assert_eq!(show["direct_children"][0]["node_id"], child);
    assert!(show["recent_events"].is_array());
    assert!(show["subtree_asks_summary"]["open"].is_array());
    let child_show = c.ok(&["show", &child]);
    assert_eq!(child_show["deps"][0]["node_id"], dep);
    let tree = c.ok(&["tree"]);
    assert_eq!(tree["runs"].as_array().unwrap().len(), 1);
    assert_eq!(tree["open_asks"].as_array().unwrap().len(), 12);
    c.ok(&["cancel", &p, "--as", &r]);
    let tree = c.ok(&["tree"]);
    assert!(tree["open_asks"].as_array().unwrap().is_empty());
}

#[test]
fn three_node_cycle_and_spawn_contract_files() {
    let c = Cli::new();
    let r = c.init();
    let file = c.dir.path().join("contract.json");
    std::fs::write(&file, r#"{"goal":"from file"}"#).unwrap();
    let a = c.ok(&[
        "spawn",
        &r,
        "--as",
        &r,
        "--contract",
        file.to_str().unwrap(),
    ])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (code, v) = c.run(
        &["spawn", &r, "--as", &r, "--contract", "-"],
        Some(r#"{"goal":"from stdin"}"#),
    );
    assert_eq!(code, 0, "{v}");
    let b = v["data"]["node_id"].as_str().unwrap();
    let d = c.spawn(&r, &r, &[]);
    c.ok(&["amend", &a, "--as", &r, "--add-after", b]);
    c.ok(&["amend", b, "--as", &r, "--add-after", &d]);
    let e = c.err(
        &["amend", &d, "--as", &r, "--add-after", &a],
        3,
        "DEPENDENCY_CYCLE",
    );
    assert!(e["details"]["cycle_nodes"].as_array().unwrap().len() >= 3);
    c.ok(&["fail", &a, "--as", &r]);
    c.err(
        &[
            "spawn",
            &a,
            "--as",
            &a,
            "--attempt",
            "0",
            "--goal",
            "from file",
            "--key",
            "unused",
        ],
        3,
        "INVALID_STATUS",
    );
}

#[test]
fn keyed_spawn_checks_actor_status_and_attempt_before_reuse() {
    let c = Cli::new();
    let r = c.init();
    let p = c.spawn(&r, &r, &[]);
    c.resume(&p, "0");
    c.spawn(&p, &p, &["--attempt", "1", "--key", "key"]);
    c.err(
        &[
            "spawn",
            &p,
            "--as",
            &p,
            "--attempt",
            "0",
            "--goal",
            "child",
            "--key",
            "key",
        ],
        5,
        "CONFLICT",
    );
    c.ok(&["fail", &p, "--as", &r, "--cascade"]);
    c.err(
        &[
            "spawn",
            &p,
            "--as",
            &p,
            "--attempt",
            "1",
            "--goal",
            "child",
            "--key",
            "key",
        ],
        3,
        "INVALID_STATUS",
    );
}

#[test]
fn show_subtree_summary_excludes_cancelled_descendants() {
    let c = Cli::new();
    let r = c.init();
    let a = c.spawn(&r, &r, &[]);
    let b = c.spawn(&r, &r, &[]);
    c.resume(&a, "0");
    c.resume(&b, "0");
    let ask_a = c.ok(&["ask", &a, "--as", &a, "--attempt", "1", "--question", "a"])["ask_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.ok(&["ask", &b, "--as", &b, "--attempt", "1", "--question", "b"]);
    c.ok(&["cancel", &b, "--as", &r]);
    let show = c.ok(&["show", &r, "--full"]);
    let open = show["subtree_asks_summary"]["open"].as_array().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["ask_id"], ask_a);
    c.ok(&["answer", &ask_a, "--as", &r, "--text", "yes"]);
    let show = c.ok(&["show", &r, "--full"]);
    assert_eq!(show["subtree_asks_summary"]["answered"][0]["ask_id"], ask_a);
}

#[test]
fn retry_requires_active_ancestors_and_tree_hides_cancelled_roots() {
    let c = Cli::new();
    let r = c.init();
    let p = c.spawn(&r, &r, &[]);
    c.resume(&p, "0");
    let child = c.spawn(&p, &p, &["--attempt", "1"]);
    c.ok(&["fail", &child, "--as", &p, "--attempt", "1"]);
    c.ok(&["fail", &p, "--as", &r]);
    let e = c.err(&["retry", &child, "--as", &r], 3, "NOT_READY");
    assert_eq!(e["details"]["ancestor_id"], p);
    c.ok(&["cancel", &r, "--as", &r]);
    let tree = c.run(&["tree"], None).1;
    assert_eq!(tree["data"]["runs"], json!([]));
    assert_eq!(tree["warnings"][0]["code"], "NO_ACTIVE_RUNS");
    assert_eq!(
        c.ok(&["tree", "--all"])["runs"].as_array().unwrap().len(),
        1
    );
}

fn expected_state_arg(dir: &Path) -> String {
    let dir = dir.canonicalize().unwrap();
    let path = dir.to_str().unwrap();
    if cfg!(windows) {
        let path = path
            .strip_prefix(r"\\?\")
            .filter(|p| p.as_bytes().get(1) == Some(&b':'))
            .unwrap_or(path);
        format!("'{}'", path.replace('\'', "''"))
    } else if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./:-".contains(c))
    {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

#[test]
fn brief_honors_vlv_launcher_and_root_fail_and_cancelled_ask_diagnostics() {
    let c = Cli::new();
    let r = c.init();

    let spawn_with_launcher = |launcher: Option<&str>, goal: &str| -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        cmd.arg("--state")
            .arg(c.dir.path())
            .args(["spawn", &r, "--as", &r, "--goal", goal])
            .env_remove("VLV_STATE")
            .env_remove("VLV_LAUNCHER")
            .env_remove("VLV_NOTIFY");
        if let Some(value) = launcher {
            cmd.env("VLV_LAUNCHER", value);
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let unset = spawn_with_launcher(None, "unset")["data"]["brief"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(unset.contains("vlv resume "));
    assert!(unset.contains("vlv report "));
    assert!(unset.contains("vlv ask"));

    let blank = spawn_with_launcher(Some("   "), "blank")["data"]["brief"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(blank.contains("vlv resume "));

    let plain = spawn_with_launcher(Some("/opt/villv/bin/vlv"), "plain")["data"]["brief"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(plain.contains("/opt/villv/bin/vlv resume "));
    assert!(plain.contains("/opt/villv/bin/vlv report "));
    assert!(plain.contains("/opt/villv/bin/vlv ask"));

    let spaced = spawn_with_launcher(Some("/tmp/my skill/bin/vlv"), "spaced")["data"]["brief"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(spaced.contains("'/tmp/my skill/bin/vlv' resume "));
    assert!(spaced.contains("'/tmp/my skill/bin/vlv' report "));
    assert!(spaced.contains("'/tmp/my skill/bin/vlv' ask"));
    assert!(spaced.contains("'/tmp/my skill/bin/vlv' show "));
    assert!(spaced.contains(&format!("--state {}", expected_state_arg(c.dir.path()))));
    let spaced_state = c.dir.path().join("state dir");
    std::fs::create_dir(&spaced_state).unwrap();
    let init_spaced = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .arg("--state")
        .arg(&spaced_state)
        .args(["init", "--goal", "spaced-state"])
        .env_remove("VLV_STATE")
        .env_remove("VLV_LAUNCHER")
        .env_remove("VLV_NOTIFY")
        .output()
        .unwrap();
    assert_eq!(init_spaced.status.code(), Some(0));
    let spaced_root = serde_json::from_slice::<Value>(&init_spaced.stdout).unwrap()["data"]
        ["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let spawn_spaced = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .arg("--state")
        .arg(&spaced_state)
        .args(["spawn", &spaced_root, "--as", &spaced_root, "--goal", "s"])
        .env_remove("VLV_STATE")
        .env("VLV_LAUNCHER", "/tmp/my skill/bin/vlv")
        .env_remove("VLV_NOTIFY")
        .output()
        .unwrap();
    assert_eq!(spawn_spaced.status.code(), Some(0));
    let spawn_spaced_json: Value = serde_json::from_slice(&spawn_spaced.stdout).unwrap();
    let spaced_id = spawn_spaced_json["data"]["node_id"].as_str().unwrap();
    let spaced_brief = spawn_spaced_json["data"]["brief"].as_str().unwrap();
    assert!(spaced_brief.contains(&format!(
        "'/tmp/my skill/bin/vlv' show {spaced_id} --state {}",
        expected_state_arg(&spaced_state)
    )));

    // CR1-02: failing root gives actionable report/cancel guidance.
    let err = c.err(&["fail", &r, "--as", &r], 3, "GUARDRAIL_VIOLATION");
    assert_eq!(err["details"]["reason"], "root_cannot_be_failed");
    assert!(err["message"].as_str().unwrap().contains("--status failed"));

    // CR1-03: cancelled asks keep answered_at = null.
    let child = c.spawn(&r, &r, &[]);
    c.resume(&child, "0");
    let ask_id = c.ok(&[
        "ask",
        &child,
        "--as",
        &child,
        "--attempt",
        "1",
        "--question",
        "cancel me?",
    ])["ask_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.ok(&["cancel", &child, "--as", &r]);
    let show = c.ok(&["show", &child]);
    let ask = show["asks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["ask_id"] == ask_id)
        .unwrap();
    assert_eq!(ask["status"], "cancelled");
    assert!(ask["answered_at"].is_null());
}

#[test]
fn hardening_amend_fences_fingerprints_and_unknown_fields() {
    let c = Cli::new();
    let root = c.init();
    let dep = c.spawn(&root, &root, &[]);
    let file = c.dir.path().join("contract.json");
    std::fs::write(
        &file,
        r#"{"goal":"precise","inputs":[924.034438411129235]}"#,
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let spawn = [
        "spawn",
        &root,
        "--as",
        &root,
        "--contract",
        path,
        "--key",
        "precise",
    ];
    let id = c.ok(&spawn)["node_id"].as_str().unwrap().to_owned();
    assert_eq!(c.ok(&spawn)["node_id"], id);
    c.ok(&[
        "amend",
        &id,
        "--as",
        &root,
        "--add-after",
        &dep,
        "--expected-contract-version",
        "1",
    ]);
    let replay = [
        "spawn",
        &root,
        "--as",
        &root,
        "--contract",
        path,
        "--key",
        "precise",
        "--after",
        &dep,
    ];
    assert_eq!(c.ok(&replay)["node_id"], id);
    c.err(&spawn, 5, "CONFLICT");
    std::fs::write(&file, r#"{"goal":"changed"}"#).unwrap();
    c.ok(&[
        "amend",
        &id,
        "--as",
        &root,
        "--contract",
        path,
        "--expected-contract-version",
        "1",
    ]);
    assert_eq!(c.ok(&replay)["node_id"], id);
    let old_file = c.dir.path().join("old.json");
    std::fs::write(
        &old_file,
        r#"{"goal":"precise","inputs":[924.034438411129235]}"#,
    )
    .unwrap();
    c.err(
        &[
            "spawn",
            &root,
            "--as",
            &root,
            "--contract",
            old_file.to_str().unwrap(),
            "--key",
            "precise",
            "--after",
            &dep,
        ],
        5,
        "CONFLICT",
    );
    let e = c.err(
        &[
            "amend",
            &id,
            "--as",
            &root,
            "--drop-after",
            &dep,
            "--expected-contract-version",
            "1",
        ],
        5,
        "CONFLICT",
    );
    assert_eq!(e["details"]["node_id"], id);
    assert_eq!(e["details"]["expected_contract_version"], 1);
    assert_eq!(e["details"]["current_contract_version"], 2);
    let (code, result) = c.run(
        &["amend", &id, "--as", &root, "--drop-after", "absent"],
        None,
    );
    assert_eq!(code, 0);
    assert_eq!(result["warnings"][0]["code"], "DEPENDENCY_NOT_FOUND");
    for body in [
        r#"{"goal":"x","budgets":{}}"#,
        r#"{"goal":"x","budget":{"max_chidren":1}}"#,
    ] {
        std::fs::write(&file, body).unwrap();
        c.err(
            &["spawn", &root, "--as", &root, "--contract", path],
            2,
            "USAGE_ERROR",
        );
    }
    std::fs::write(&file, r#"{"status":"failed","summary":"x","output":[]}"#).unwrap();
    c.err(
        &["report", &root, "--as", &root, "--file", path],
        2,
        "USAGE_ERROR",
    );
}

#[test]
fn hardening_reuse_fence_guidance_and_ordered_tree() {
    let c = Cli::new();
    let root = c.init();
    let spawn = [
        "spawn", &root, "--as", &root, "--goal", "keyed", "--key", "k",
    ];
    let id = c.ok(&spawn)["node_id"].as_str().unwrap().to_owned();
    let missing = c.err(&["resume", &id, "--as", &id], 2, "USAGE_ERROR");
    assert!(missing["message"]
        .as_str()
        .unwrap()
        .contains("dispatch brief"));
    assert!(missing["details"].get("current_attempt").is_none());
    c.resume(&id, "0");
    let (_, reused) = c.run(&spawn, None);
    assert_eq!(reused["data"]["brief"], Value::Null);
    assert_eq!(
        reused["warnings"][0]["code"],
        "IDEMPOTENT_REUSE_NON_PENDING"
    );
    let reuse_msg = reused["warnings"][0]["message"].as_str().unwrap();
    assert!(
        reuse_msg.contains(&format!("vlv next {root} --state "))
            && reuse_msg.contains(&format!("vlv show {id} --state ")),
        "{reuse_msg}"
    );
    let missing = c.err(
        &["ask", &id, "--as", &id, "--question", "x"],
        2,
        "USAGE_ERROR",
    );
    assert!(missing["message"].as_str().unwrap().contains("do not copy"));
    assert!(missing["details"].get("current_attempt").is_none());
    let missing = c.err(
        &[
            "report",
            &id,
            "--as",
            &id,
            "--attempt",
            "1",
            "--status",
            "done",
            "--summary",
            "ok",
        ],
        2,
        "USAGE_ERROR",
    );
    assert!(missing["details"].get("current_contract_version").is_none());
    c.ok(&[
        "report",
        &id,
        "--as",
        &id,
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "ok",
    ]);
    let (_, reused) = c.run(&spawn, None);
    assert_eq!(reused["data"]["brief"], Value::Null);
    assert_eq!(
        reused["warnings"][0]["code"],
        "IDEMPOTENT_REUSE_NON_PENDING"
    );
    for _ in 0..9 {
        c.spawn(&root, &root, &[]);
    }
    let keyed = [
        "spawn", &root, "--as", &root, "--goal", "ordered", "--key", "ordered", "--after", "n10",
        "--after", "n2",
    ];
    let ordered_id = c.ok(&keyed)["node_id"].as_str().unwrap().to_owned();
    let replay = [
        "spawn", &root, "--as", &root, "--goal", "ordered", "--key", "ordered", "--after", "n2",
        "--after", "n10", "--after", "n2",
    ];
    let reused = c.ok(&replay);
    assert_eq!(reused["node_id"], ordered_id);
    assert_eq!(reused["idempotent_reused"], true);
    let tree = c.ok(&["tree"]);
    let children = tree["tree"][0]["children"].as_array().unwrap();
    assert_eq!(children[0]["node_id"], "n2");
    assert!(children[0]["dep_ids"].is_array());
    assert!(children[0]["own_open_asks"].is_number());
    assert_eq!(children[8]["node_id"], "n10");
    let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .args(["--state", c.dir.path().to_str().unwrap(), "note"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["error"]["code"],
        "USAGE_ERROR"
    );
}

#[test]
fn hardening_failed_child_contributes_cycle_and_resume_history() {
    let c = Cli::new();
    let root = c.init();
    let p = c.spawn(&root, &root, &[]);
    c.resume(&p, "0");
    let child = c.spawn(&p, &p, &["--attempt", "1"]);
    c.resume(&child, "0");
    c.ok(&["fail", &child, "--as", &root, "--reason", "broken"]);
    let x = c.spawn(&root, &root, &[]);
    c.ok(&[
        "amend",
        &child,
        "--as",
        &p,
        "--attempt",
        "1",
        "--add-after",
        &x,
    ]);
    c.err(
        &["amend", &x, "--as", &root, "--add-after", &p],
        3,
        "DEPENDENCY_CYCLE",
    );
    c.ok(&[
        "amend",
        &child,
        "--as",
        &p,
        "--attempt",
        "1",
        "--drop-after",
        &x,
    ]);
    c.ok(&["retry", &child, "--as", &p, "--attempt", "1"]);
    c.ok(&["resume", &child, "--as", &child, "--attempt", "2"]);
    let show = c.ok(&["show", &child, "--full"]);
    assert!(show["recent_events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["data"]["reason"] == "broken"));
}

#[test]
fn cli_help_and_missing_subcommands_are_concise() {
    let c = Cli::new();
    for args in [
        vec![],
        vec!["--state", c.dir.path().to_str().unwrap()],
        vec!["note"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
            .args(&args)
            .env_remove("VLV_STATE")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().count(), 1);
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["error"]["code"], "USAGE_ERROR");
        assert!(
            v["error"]["details"]["subcommands"]
                .as_array()
                .unwrap()
                .len()
                >= 2
        );
        assert!(!v["error"]["message"].as_str().unwrap().contains("Usage:"));
    }
    let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .args(["show", "missing"])
        .env_remove("VLV_STATE")
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["command"], "cli");
    assert_eq!(v["error"]["code"], "USAGE_ERROR");
    for args in [
        vec!["--help"],
        vec!["init", "--help"],
        vec!["spawn", "--help"],
        vec!["resume", "--help"],
        vec!["report", "--help"],
        vec!["fail", "--help"],
        vec!["retry", "--help"],
        vec!["cancel", "--help"],
        vec!["amend", "--help"],
        vec!["ask", "--help"],
        vec!["answer", "--help"],
        vec!["note", "--help"],
        vec!["note", "add", "--help"],
        vec!["note", "list", "--help"],
        vec!["show", "--help"],
        vec!["tree", "--help"],
        vec!["next", "--help"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("Global Options"), "{args:?}: {text}");
        assert!(!text.contains("delegate_task") && !text.contains("invoke_subagent"));
        if matches!(args[0], "init" | "spawn" | "amend" | "report") {
            assert!(text.contains("reads stdin until EOF"), "{text}");
            assert!(text.contains("required; optional"), "{text}");
        }
        if args == ["--help"] {
            assert!(
                text.contains("Fresh root:")
                    && text.contains("Dispatched worker:")
                    && text.contains("Read-only recovery:")
            );
        }
        if args == ["show", "--help"] {
            assert!(text.contains("--full"));
        }
        if args[0] == "tree" || args == ["note", "list", "--help"] {
            assert!(text.contains("non-terminal"), "{text}");
        }
    }
}

#[test]
fn json_input_errors_classify_io_syntax_and_schema() {
    let c = Cli::new();
    let missing = c.dir.path().join("missing.json");
    let e = c.err(
        &["init", "--contract", missing.to_str().unwrap()],
        2,
        "USAGE_ERROR",
    );
    assert_eq!(e["details"]["error_kind"], "io");
    assert!(!e["message"].as_str().unwrap().contains("supply valid JSON"));
    for (input, kind) in [
        ("{", "syntax"),
        (r#"{"extra":1}"#, "schema"),
        (r#"{"goal":" "}"#, "schema"),
    ] {
        let (code, v) = c.run(&["init", "--contract", "-"], Some(input));
        assert_eq!(code, 2, "{v}");
        assert_eq!(v["error"]["details"]["error_kind"], kind);
        if kind == "syntax" {
            assert!(v["error"]["details"]["line"].is_number());
            assert!(v["error"]["details"]["column"].is_number());
        }
        if kind == "schema" {
            assert_eq!(v["error"]["details"]["required_fields"], json!(["goal"]));
            assert!(v["error"]["details"]["allowed_fields"].is_array());
        }
        if input.contains("goal") {
            assert!(v["error"]["message"].as_str().unwrap().contains("goal"));
        }
    }
    let (code, v) = c.run(
        &["init", "--contract", "-", "--goal", "   "],
        Some(r#"{"goal":"valid"}"#),
    );
    assert_eq!(code, 2);
    assert!(v["error"]["message"].as_str().unwrap().contains("--goal"));
    let (code, v) = c.run(
        &["init", "--contract", "-", "--goal", "cli"],
        Some(r#"["file","scope","acceptance",{},[]]"#),
    );
    assert_eq!(code, 2, "{v}");
    assert_eq!(v["error"]["details"]["error_kind"], "schema");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("JSON object"));
    let root = c.init();
    let (code, v) = c.run(
        &["report", &root, "--as", &root, "--file", "-"],
        Some(r#"["done","summary",[],null,[],[]]"#),
    );
    assert_eq!(code, 2, "{v}");
    assert_eq!(v["error"]["details"]["error_kind"], "schema");
    let (code, v) = c.run(
        &["report", &root, "--as", &root, "--file", "-"],
        Some(r#"{"status":"done","summary":" "}"#),
    );
    assert_eq!(code, 2);
    assert_eq!(v["error"]["details"]["error_kind"], "schema");
    assert!(v["error"]["message"].as_str().unwrap().contains("summary"));
}

#[cfg(unix)]
#[test]
fn non_utf8_paths_return_json_errors() {
    use std::os::unix::ffi::OsStringExt;
    let c = Cli::new();
    let path = std::ffi::OsString::from_vec(vec![b'x', 0xff]);
    for (args, exit, code) in [
        (vec!["--state", "show", "x"], 4, "NOT_FOUND"),
        (vec!["--contract"], 2, "USAGE_ERROR"),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        if args[0] == "--state" {
            cmd.arg("--state").arg(&path).args(&args[1..]);
        } else {
            cmd.arg("--state")
                .arg(c.dir.path())
                .args(["init", "--contract"])
                .arg(&path);
        }
        let out = cmd.env_remove("VLV_STATE").output().unwrap();
        assert_eq!(out.status.code(), Some(exit));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["error"]["code"], code);
        if code == "USAGE_ERROR" {
            assert_eq!(v["error"]["details"]["error_kind"], "io");
        }
    }
}

#[test]
fn tree_warning_only_when_terminal_runs_are_hidden() {
    let c = Cli::new();
    let init = c.ok(&["init", "--goal", "root"]);
    let root = init["node_id"].as_str().unwrap();
    let run = init["run_id"].as_str().unwrap();
    assert_eq!(c.run(&["tree"], None).1["warnings"], json!([]));
    c.ok(&["cancel", root, "--as", root]);
    let tree = c.run(&["tree"], None).1;
    assert_eq!(tree["data"]["runs"], json!([]));
    assert_eq!(tree["warnings"][0]["code"], "NO_ACTIVE_RUNS");
    assert_eq!(c.run(&["tree", "--all"], None).1["warnings"], json!([]));
    assert_eq!(
        c.run(&["tree", "--run", run], None).1["warnings"],
        json!([])
    );
}

#[test]
fn empty_vlv_state_env_allows_explicit_state_and_recovery_hints_pin_state() {
    let a = Cli::new();
    let b = Cli::new();
    let a_dir = a.dir.path().to_str().unwrap();
    let b_dir = b.dir.path().to_str().unwrap();

    for args in [
        vec!["--state", a_dir, "init", "--goal", "run A"],
        vec!["init", "--state", b_dir, "--goal", "run B"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
            .args(&args)
            .env("VLV_STATE", "")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    let missing = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .args(["tree"])
        .env("VLV_STATE", "")
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let v: Value = serde_json::from_slice(&missing.stdout).unwrap();
    assert_eq!(v["command"], "cli");
    assert_eq!(v["error"]["code"], "USAGE_ERROR");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("missing --state"));

    let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
        .args(["--state", a_dir, "resume", "n1", "--as", "n1"])
        .env("VLV_STATE", b_dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let msg = v["error"]["message"].as_str().unwrap();
    let state = expected_state_arg(a.dir.path());
    assert!(
        msg.contains(&format!("vlv show n1 --state {state}")),
        "{msg}"
    );
}

#[test]
fn resume_answers_notes_and_opaque_payloads() {
    let c = Cli::new();
    let (code, init) = c.run(
        &["init", "--contract", "-"],
        Some(r#"{"goal":"root","inputs":[{"id":"user-1"}]}"#),
    );
    assert_eq!(code, 0, "{init}");
    let root = init["data"]["node_id"].as_str().unwrap();
    assert_eq!(init["data"]["contract"]["inputs"][0]["id"], "user-1");
    let child = c.spawn(root, root, &[]);
    c.resume(&child, "0");
    let note_body = r#"{"id":"user-1"}"#;
    let note = c.ok(&["note", "add", root, "--as", root, "--content", note_body]);
    let ask = c.ok(&[
        "ask",
        &child,
        "--as",
        &child,
        "--attempt",
        "1",
        "--question",
        "help",
    ]);
    let ask_id = ask["ask_id"].as_str().unwrap();
    c.ok(&["answer", ask_id, "--as", root, "--text", "yes"]);
    let resumed = c.ok(&["resume", &child, "--as", &child, "--attempt", "1"]);
    assert_eq!(resumed["asks"][0]["ask_id"], ask_id);
    assert_eq!(resumed["asks"][0]["answer_text"], "yes");
    assert!(resumed.get("answered_asks").is_none());
    assert!(resumed.get("recent_events").is_none());
    assert_eq!(resumed["notes"][0]["note_id"], note["note_id"]);
    assert!(resumed["notes"][0].get("content").is_none());
    let list = c.ok(&["note", "list", "--node", &child]);
    assert_eq!(list["notes"][0]["content"], note_body);
    assert_eq!(list["omitted_notes"], 0);
    assert!(list.get("omitted").is_none());
    let (code, report) = c.run(&["report", &child, "--as", &child, "--attempt", "2", "--contract-version", "1", "--file", "-"], Some(r#"{"status":"done","summary":"done","outputs":[{"id":"user-1"}],"score":{"id":"user-1"}}"#));
    assert_eq!(code, 0, "{report}");
    let show = c.ok(&["show", &child, "--full"]);
    assert_eq!(show["last_report"]["outputs"][0]["id"], "user-1");
    assert_eq!(show["last_report"]["score"]["id"], "user-1");
    let event = show["recent_events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_type"] == "node_reported")
        .unwrap();
    assert!(event["event_seq"].is_number());
    assert_eq!(event["data"]["report"]["outputs"][0]["id"], "user-1");
}

#[test]
fn keyed_spawn_replays_critical_float_without_rounding_drift() {
    let c = Cli::new();
    let root = c.init();
    let doc = r#"{"goal":"数值","inputs":[5.281792333857197e-10,9007199254740993,{"z":2,"a":1}]}"#;
    let args = [
        "spawn",
        &root,
        "--as",
        &root,
        "--contract",
        "-",
        "--key",
        "precision",
    ];
    let (code, first) = c.run(&args, Some(doc));
    assert_eq!(code, 0, "{first}");
    let (code, repeated) = c.run(&args, Some(doc));
    assert_eq!(code, 0, "{repeated}");
    assert_eq!(repeated["data"]["node_id"], first["data"]["node_id"]);
    assert_eq!(repeated["data"]["idempotent_reused"], true);
    let (code, changed) = c.run(&args, Some(&doc.replace("0993", "0992")));
    assert_eq!(code, 5, "{changed}");
    assert_eq!(changed["error"]["code"], "CONFLICT");
}

#[test]
fn show_brief_recovers_pending_receipt_and_composes_with_views() {
    let c = Cli {
        dir: tempfile::Builder::new()
            .prefix("o'brien state ")
            .tempdir()
            .unwrap(),
        launcher: Some("/tmp/vlv launcher"),
    };
    let root = c.init();
    let spawned = c.ok(&["spawn", &root, "--as", &root, "--goal", "child"]);
    let child = spawned["node_id"].as_str().unwrap();
    let brief = &spawned["brief"];
    let before = c.row_counts();
    for args in [vec!["show", child], vec!["show", child, "--full"]] {
        assert!(c.ok(&args).get("brief").is_none());
    }
    let show = c.ok(&["show", child, "--brief"]);
    assert_eq!(&show["brief"], brief);
    let text = brief.as_str().unwrap();
    let expected_launcher = if cfg!(windows) {
        "& '/tmp/vlv launcher'"
    } else {
        "'/tmp/vlv launcher'"
    };
    let expected_state = if cfg!(windows) {
        "o''brien state"
    } else {
        "o'\\''brien state"
    };
    assert!(
        text.contains(expected_launcher) && text.contains(expected_state),
        "{text}"
    );
    assert_eq!(c.row_counts(), before);

    let contract = c.dir.path().join("contract.json");
    std::fs::write(&contract, r#"{"goal":"revised"}"#).unwrap();
    c.ok(&[
        "amend",
        child,
        "--as",
        &root,
        "--contract",
        contract.to_str().unwrap(),
    ]);
    let show = c.ok(&["show", child, "--brief"]);
    assert_eq!(show["contract_version"], 2);
    assert_eq!(&show["brief"], brief);
    for content in ["one", "two"] {
        c.ok(&["note", "add", &root, "--as", &root, "--content", content]);
    }
    let full = c.ok(&["show", child, "--brief", "--full"]);
    assert_eq!(&full["brief"], brief);
    assert!(full["recent_events"].is_array());
    assert!(full["subtree_asks_summary"].is_object());
    assert!(full["notes"][0]["content"].is_string());
    let root_full = c.ok(&["show", &root, "--brief", "--full"]);
    assert_eq!(root_full.get("brief"), Some(&Value::Null));
    assert!(root_full["direct_children"][0].get("last_report").is_some());
    let (code, limited) = c.run(&["show", child, "--brief", "--notes-limit", "1"], None);
    assert_eq!(code, 0);
    assert_eq!(&limited["data"]["brief"], brief);
    assert_eq!(limited["data"]["omitted_notes"], 1);
    assert_eq!(limited["warnings"][0]["code"], "NOTES_TRUNCATED");
}

#[test]
fn show_brief_is_independent_of_dispatch_readiness() {
    let c = Cli::new();
    let root = c.init();
    let dep = c.spawn(&root, &root, &[]);
    let waiting = c.spawn(&root, &root, &["--after", &dep]);
    assert!(c.ok(&["show", &waiting, "--brief"])["brief"].is_string());
    let next = c.ok(&["next", &root]);
    assert!(next["waiting_deps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["node_id"] == waiting));
    c.err(
        &["resume", &waiting, "--as", &waiting, "--attempt", "0"],
        3,
        "NOT_READY",
    );
    c.ok(&["ask", &root, "--as", &root, "--question", "question"]);
    assert!(c.ok(&["show", &dep, "--brief"])["brief"].is_string());
    let (code, next) = c.run(&["next", &root], None);
    assert_eq!(code, 0);
    assert_eq!(next["warnings"][0]["code"], "PARENT_OPEN_ASKS_BLOCKING");
    assert!(next["data"]["ready_to_start"]
        .as_array()
        .unwrap()
        .is_empty());
    c.err(
        &["resume", &dep, "--as", &dep, "--attempt", "0"],
        3,
        "NOT_READY",
    );
}

#[test]
fn show_brief_tracks_retry_and_non_pending_statuses_without_writes() {
    let c = Cli::new();
    let root = c.init();
    let active = c.spawn(&root, &root, &[]);
    let done = c.spawn(&root, &root, &[]);
    let failed = c.spawn(&root, &root, &[]);
    let cancelled = c.spawn(&root, &root, &[]);
    for id in [&active, &done, &failed] {
        c.resume(id, "0");
    }
    c.ok(&[
        "report",
        &done,
        "--as",
        &done,
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
    ]);
    c.ok(&["fail", &failed, "--as", &root, "--target-attempt", "1"]);
    c.ok(&["cancel", &cancelled, "--as", &root]);
    let before = c.row_counts();
    for id in [&root, &active, &done, &failed, &cancelled] {
        assert_eq!(
            c.ok(&["show", id, "--brief"]).get("brief"),
            Some(&Value::Null)
        );
    }
    assert_eq!(c.row_counts(), before);
    c.ok(&["retry", &failed, "--as", &root]);
    let show = c.ok(&["show", &failed, "--brief"]);
    assert_eq!(show["attempt"], 2);
    assert!(show["brief"]
        .as_str()
        .unwrap()
        .contains(&format!("resume {failed} --attempt 2")));
    let err = c.err(
        &["resume", &failed, "--as", &failed, "--attempt", "0"],
        5,
        "CONFLICT",
    );
    assert_eq!(err["details"]["expected_attempt"], 0);
    assert_eq!(err["details"]["current_attempt"], 2);
    assert_eq!(
        c.ok(&["resume", &failed, "--as", &failed, "--attempt", "2"])["attempt"],
        3
    );
}
