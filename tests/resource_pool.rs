use std::{
    io::Write,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use tempfile::TempDir;

struct Cli {
    dir: TempDir,
}

impl Cli {
    fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
        }
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> (i32, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        cmd.arg("--state")
            .arg(self.dir.path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = stdin {
            child
                .stdin
                .as_mut()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        let output = child.wait_with_output().unwrap();
        let code = output.status.code().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "invalid json (exit {code}) for {args:?}: {e}\nstdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (code, value)
    }

    fn spawn_async(&self, args: &[&str]) -> Child {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        cmd.arg("--state")
            .arg(self.dir.path())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.spawn().unwrap()
    }

    fn finish_async(&self, mut child: Child) -> (i32, Value) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("resource subprocess did not finish within five seconds");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let code = output.status.code().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "invalid json (exit {code}): {e}\nstdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (code, value)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, value) = self.run(args, None);
        assert_eq!(code, 0, "expected ok for {args:?}, got {value}");
        assert_eq!(value["ok"], true);
        value["data"].clone()
    }

    fn ok_stdin(&self, args: &[&str], input: &str) -> Value {
        let (code, value) = self.run(args, Some(input));
        assert_eq!(code, 0, "expected ok for {args:?}, got {value}");
        assert_eq!(value["ok"], true);
        value["data"].clone()
    }

    fn err(&self, args: &[&str], expected_exit: i32, expected_code: &str) -> Value {
        let (code, value) = self.run(args, None);
        assert_eq!(
            code, expected_exit,
            "expected exit {expected_exit} ({expected_code}) for {args:?}, got exit {code}: {value}"
        );
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], expected_code, "got {value}");
        value["error"].clone()
    }

    fn err_stdin(
        &self,
        args: &[&str],
        input: &str,
        expected_exit: i32,
        expected_code: &str,
    ) -> Value {
        let (code, value) = self.run(args, Some(input));
        assert_eq!(
            code, expected_exit,
            "expected exit {expected_exit} ({expected_code}) for {args:?}, got exit {code}: {value}"
        );
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], expected_code, "got {value}");
        value["error"].clone()
    }

    fn init(&self) -> (String, String) {
        let data = self.ok(&["init", "--goal", "resource pool test"]);
        (
            data["run_id"].as_str().unwrap().to_owned(),
            data["node_id"].as_str().unwrap().to_owned(),
        )
    }

    fn set(&self, root: &str, policy: &Value) -> Value {
        self.ok_stdin(
            &["resource", "set", "--file", "-", "--as", root],
            &policy.to_string(),
        )
    }

    fn child(&self, parent: &str, goal: &str) -> String {
        self.ok(&["spawn", parent, "--goal", goal, "--as", parent])["node_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn claim(&self, node: &str) -> String {
        self.ok(&["resume", node, "--attempt", "0", "--as", node])["attempt"]
            .as_u64()
            .unwrap()
            .to_string()
    }

    fn report_done(&self, node: &str, attempt: &str) {
        self.ok(&[
            "report",
            node,
            "--status",
            "done",
            "--summary",
            "done",
            "--attempt",
            attempt,
            "--contract-version",
            "1",
            "--as",
            node,
        ]);
    }

    fn db(&self) -> Connection {
        Connection::open(self.dir.path().join("villv.db")).unwrap()
    }
}

#[test]
fn trace_resources_and_v3_v4_readonly_compatibility() {
    let c5 = Cli::new();
    let (run5, root) = c5.init();
    c5.set(
        &root,
        &json!({
            "quota_groups": {"g": {}},
            "models": {"m": {"routes": {"g": {"capacity": 2}}}},
            "roles": {"worker": {"prefer": [["m"]]}},
            "slots": {"aux": {"capacity": 1}}
        }),
    );
    let leased = c5.child(&root, "leased");
    let other = c5.child(&root, "other");
    let unleased = c5.child(&root, "unleased");
    c5.ok(&[
        "resource", "acquire", "--role", "worker", "--slot", "aux", "--for", &leased, "--as", &root,
    ]);
    c5.ok(&[
        "resource", "acquire", "--role", "worker", "--for", &other, "--as", &root,
    ]);
    let attempt = c5.claim(&leased);
    c5.report_done(&leased, &attempt);
    c5.ok(&[
        "resource", "release", "--model", "--for", &other, "--as", &root,
    ]);
    c5.ok(&[
        "resource", "acquire", "--role", "worker", "--for", &other, "--as", &root,
    ]);
    c5.ok(&[
        "resource", "release", "--all", "--for", &other, "--as", &root,
    ]);
    let attempt = c5.claim(&unleased);
    c5.report_done(&unleased, &attempt);
    c5.ok(&[
        "resource",
        "cooldown",
        "g/m",
        "--for",
        "10m",
        "--reason",
        "test cooldown",
        "--as",
        &root,
    ]);
    c5.ok(&["resource", "recover", "g/m", "--as", &root]);

    // Historical route and subsequent slot reuse the same textual ID.
    c5.set(&root, &json!({"slots": {"g/m": {"capacity": 1}}}));
    c5.ok(&["resource", "acquire", "--slot", "g/m", "--as", &root]);

    let (code5, env5) = c5.run(&["trace", "--run", &run5], None);
    assert_eq!(code5, 0, "{env5}");
    let tr5 = &env5["data"];
    assert_eq!(tr5["source"]["schema_version"], 5);
    let summary = &tr5["summary"]["resources"];
    assert_eq!(summary["unleased_claimed_leaves"], 1);
    assert_eq!(summary["active_leases"], 1);
    assert_eq!(summary["cooldown_intervals"].as_array().unwrap().len(), 1);
    assert_eq!(
        summary["per_resource"],
        json!([
            {"target_kind": "route", "target_id": "g/m", "capacity": null, "peak_leases": 2, "total_acquisitions": 3, "cooldown_count": 1},
            {"target_kind": "slot", "target_id": "aux", "capacity": null, "peak_leases": 1, "total_acquisitions": 1, "cooldown_count": 0},
            {"target_kind": "slot", "target_id": "g/m", "capacity": 1, "peak_leases": 1, "total_acquisitions": 1, "cooldown_count": 0},
        ])
    );
    assert_eq!(tr5["resources"][0]["target_kind"], "slot");
    assert_eq!(tr5["resources"][0]["target_id"], "g/m");
    assert!(tr5["resources"][0].get("resource_id").is_none());
    let release_events: Vec<_> = tr5["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event_type"] == "resource_released")
        .collect();
    assert_eq!(
        release_events[0]["data"]["leases"][0]["target_kind"],
        "route"
    );
    assert_eq!(
        release_events[0]["data"]["leases"][1]["target_kind"],
        "slot"
    );

    let html_path = c5.dir.path().join("trace.html");
    c5.ok(&[
        "trace",
        "--run",
        &run5,
        "--html",
        html_path.to_str().unwrap(),
    ]);
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("Resource Pools"));
    let trace_data: Value = serde_json::from_str(
        html.split_once(r#"id="vlv-trace-data" type="application/json">"#)
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(trace_data["summary"]["resources"], *summary);
    assert_eq!(trace_data["resources"], tr5["resources"]);

    // 2. Construct a genuine v3 database (without resource tables or tier_order_json) and verify read-only compatibility
    let c3 = Cli::new();
    let db3 = c3.db();
    db3.execute_batch(
        "CREATE TABLE runs (id TEXT PRIMARY KEY NOT NULL, root_node_id TEXT NOT NULL, workspace TEXT NOT NULL, max_depth INTEGER NULL, notify_cmd TEXT, created_at TEXT NOT NULL);
         CREATE TABLE nodes (id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL, parent_id TEXT, depth INTEGER NOT NULL, status TEXT NOT NULL, attempt INTEGER NOT NULL DEFAULT 0, retry_count INTEGER NOT NULL DEFAULT 0, contract_version INTEGER NOT NULL DEFAULT 1, contract_json TEXT NOT NULL, idempotency_key TEXT, last_report_json TEXT, last_report_attempt INTEGER, claimed_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
         CREATE TABLE node_deps (node_id TEXT NOT NULL, depends_on_node_id TEXT NOT NULL, PRIMARY KEY(node_id, depends_on_node_id));
         CREATE TABLE asks (id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL, node_id TEXT NOT NULL, attempt INTEGER NOT NULL, status TEXT NOT NULL, question TEXT NOT NULL, options_json TEXT NOT NULL DEFAULT '[]', context_refs_json TEXT NOT NULL DEFAULT '[]', answer_text TEXT, selected_option TEXT, artifact_refs_json TEXT NOT NULL DEFAULT '[]', rationale TEXT, created_at TEXT NOT NULL, answered_at TEXT);
         CREATE TABLE notes (id TEXT PRIMARY KEY NOT NULL, run_id TEXT NOT NULL, node_id TEXT NOT NULL, author_node_id TEXT NOT NULL, scope TEXT NOT NULL, topic TEXT, content TEXT NOT NULL, supersedes_note_id TEXT, created_at TEXT NOT NULL);
         CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL, node_id TEXT, event_type TEXT NOT NULL, actor_node_id TEXT, data_json TEXT NOT NULL, created_at TEXT NOT NULL);
         CREATE TABLE id_counters (prefix TEXT PRIMARY KEY NOT NULL, next_val INTEGER NOT NULL);
         PRAGMA user_version = 3;
         INSERT INTO runs VALUES ('run1', 'n1', '/tmp', NULL, NULL, '2026-12-23T00:00:00.000Z');
         INSERT INTO nodes VALUES ('n1', 'run1', NULL, 0, 'active', 1, 0, 1, '{\"goal\":\"v3 run\"}', NULL, NULL, NULL, '2026-12-23T00:00:00.000Z', '2026-12-23T00:00:00.000Z', '2026-12-23T00:00:00.000Z');
         INSERT INTO events(run_id, node_id, event_type, actor_node_id, data_json, created_at) VALUES ('run1', 'n1', 'run_initialized', NULL, '{\"workspace\":\"/tmp\",\"contract_version\":1,\"contract\":{\"goal\":\"v3 run\"}}', '2026-12-23T00:00:00.000Z');",
    )
    .unwrap();
    drop(db3);

    c3.ok(&["show", "n1"]);
    c3.ok(&["tree"]);
    c3.ok(&["next"]);
    c3.ok(&["note", "list", "--node", "n1"]);
    let st3 = c3.ok(&["resource", "status"]);
    assert_eq!(st3["resources"], json!([]));
    assert_eq!(st3["quota_groups"], json!({}));
    c3.err(
        &["resource", "status", "--route", "missing"],
        3,
        "UNSUPPORTED_SCHEMA_VERSION",
    );
    c3.err(
        &["resource", "acquire", "--slot", "legacy", "--dry-run"],
        3,
        "UNSUPPORTED_SCHEMA_VERSION",
    );
    let (code3, env3) = c3.run(&["trace", "--run", "run1"], None);
    assert_eq!(code3, 0);
    assert_eq!(env3["data"]["source"]["schema_version"], 3);
    assert_eq!(env3["data"]["resources"].as_array().unwrap().len(), 0);
    // Writes against v3 are still rejected
    c3.err(
        &["spawn", "n1", "--goal", "nope", "--as", "n1"],
        3,
        "UNSUPPORTED_SCHEMA_VERSION",
    );

    // 3. Extend the legacy fixture with the actual v4 resource columns and flat policy.
    let c4 = Cli::new();
    let db_name = "villv.db";
    std::fs::copy(c3.dir.path().join(db_name), c4.dir.path().join(db_name)).unwrap();
    let db4 = c4.db();
    db4.execute_batch(
        r#"
        ALTER TABLE runs ADD COLUMN tier_order_json TEXT;
        CREATE TABLE resource_providers (
            run_id TEXT, provider_id TEXT, disabled INTEGER, priority INTEGER,
            filter_mode TEXT, patterns_json TEXT, updated_at TEXT
        );
        CREATE TABLE resources (
            run_id TEXT, resource_id TEXT, provider_id TEXT, model TEXT, quota_group TEXT,
            tier TEXT, quota_class TEXT, capacity INTEGER, role_filter_mode TEXT,
            role_patterns_json TEXT, options_json TEXT, updated_at TEXT
        );
        CREATE TABLE resource_cooldowns (
            run_id TEXT, scope_type TEXT, scope_id TEXT, health_state TEXT, cooldown_until TEXT,
            reason TEXT, evidence TEXT, actor_node_id TEXT, updated_at TEXT
        );
        CREATE TABLE resource_roles (
            run_id TEXT, role_name TEXT, min_tier TEXT, prefer_json TEXT, recommended_effort TEXT,
            allow_scarce INTEGER, heterogeneous INTEGER, on_exhausted TEXT, updated_at TEXT
        );
        CREATE TABLE resource_leases (
            lease_id TEXT, run_id TEXT, resource_id TEXT, holder_node_id TEXT, holder_attempt INTEGER,
            acquired_by_node_id TEXT, acquired_at TEXT
        );
        INSERT INTO resource_providers VALUES
            ('run1', 'legacy-provider', 0, 30, 'none', '[]', '2026-12-23T00:00:00.000Z');
        INSERT INTO resources VALUES
            ('run1', 'legacy-slot', 'legacy-provider', 'legacy-model', NULL, NULL, NULL, 1,
             'none', '[]', '{}', '2026-12-23T00:00:00.000Z');
        INSERT INTO resource_roles VALUES
            ('run1', 'legacy-role', NULL, '["legacy-slot","legacy-model","legacy-slot"]', 'high', 0, 1,
             'pause_wait', '2026-12-23T00:00:00.000Z');
        INSERT INTO events(run_id, node_id, event_type, actor_node_id, data_json, created_at)
            VALUES ('run1', 'n1', 'resource_policy_set', 'n1', '{}', '2026-12-23T00:00:01.000Z');
        INSERT INTO events(run_id, node_id, event_type, actor_node_id, data_json, created_at) VALUES
            ('run1', 'n1', 'resource_acquired', 'n1', '{"leases":[{"resource_id":"legacy-slot","holder_node_id":"n1"}]}', '2026-12-23T00:00:02.000Z'),
            ('run1', 'n1', 'resource_released', 'n1', '{"leases":[{"resource_id":"legacy-slot","holder_node_id":"n1"}]}', '2026-12-23T00:00:03.000Z'),
            ('run1', 'n1', 'resource_acquired', 'n1', '{"leases":[{"resource_id":"legacy-slot","holder_node_id":"n1"}]}', '2026-12-23T00:00:04.000Z');
        INSERT INTO resource_leases VALUES
            ('lease2', 'run1', 'legacy-slot', 'n1', 1, 'n1', '2026-12-23T00:00:04.000Z');
        PRAGMA user_version = 4;
        "#,
    )
    .unwrap();
    drop(db4);

    let original_bytes = std::fs::read(c4.dir.path().join(db_name)).unwrap();
    c4.ok(&["show", "n1"]);
    c4.ok(&["tree"]);
    c4.ok(&["note", "list", "--node", "n1"]);
    let st4 = c4.ok(&["resource", "status"]);
    assert_eq!(st4["quota_groups"], json!({}));
    assert_eq!(st4["resources"][0]["model_id"], "legacy-model");
    assert_eq!(st4["resources"][0]["cost_factor"], 1.0);
    assert_eq!(
        st4["roles"][0]["prefer"],
        json!([["legacy-slot"], ["legacy-model"], ["legacy-slot"]])
    );
    assert_eq!(st4["roles"][0]["effort_overrides"], json!({}));
    assert!(st4["roles"][0].get("heterogeneous").is_none());
    assert!(st4["providers"][0].get("priority").is_none());
    c4.err(
        &["resource", "acquire", "--role", "legacy-role", "--dry-run"],
        3,
        "UNSUPPORTED_SCHEMA_VERSION",
    );
    c4.err(
        &["resource", "status", "--slot", "legacy-slot"],
        3,
        "UNSUPPORTED_SCHEMA_VERSION",
    );
    let (code4, env4) = c4.run(&["trace", "--run", "run1"], None);
    assert_eq!(code4, 0, "{env4}");
    assert_eq!(env4["data"]["source"]["schema_version"], 4);
    assert_eq!(env4["data"]["resources"][0]["resource_id"], "legacy-slot");
    assert!(env4["data"]["resources"][0].get("target_id").is_none());
    assert_eq!(
        env4["data"]["summary"]["resources"]["per_resource"],
        json!([
            {"resource_id": "legacy-slot", "capacity": 1, "peak_leases": 1, "total_acquisitions": 2, "cooldown_count": 0}
        ])
    );
    c4.err(
        &["spawn", "n1", "--goal", "nope", "--as", "n1"],
        3,
        "UNSUPPORTED_SCHEMA_VERSION",
    );
    assert_eq!(
        std::fs::read(c4.dir.path().join(db_name)).unwrap(),
        original_bytes
    );

    // 4. Feed trace JSON from all three schemas to both analysis scripts.
    let trace3_path = c5.dir.path().join("trace_v3.json");
    let trace4_path = c5.dir.path().join("trace_v4.json");
    let trace5_path = c5.dir.path().join("trace_v5.json");
    std::fs::write(&trace3_path, serde_json::to_vec(&env3).unwrap()).unwrap();
    std::fs::write(&trace4_path, serde_json::to_vec(&env4).unwrap()).unwrap();
    std::fs::write(&trace5_path, serde_json::to_vec(&env5).unwrap()).unwrap();
    let compare_script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/reflexivity/scripts/compare.py");
    let py = Command::new("python3")
        .arg(&compare_script)
        .arg(&trace3_path)
        .arg(&trace4_path)
        .arg(&trace5_path)
        .output()
        .unwrap();
    assert!(
        py.status.success(),
        "compare.py failed: {}",
        String::from_utf8_lossy(&py.stderr)
    );
    let compared: Value = serde_json::from_slice(&py.stdout).unwrap();
    assert_eq!(compared.as_array().unwrap().len(), 3);

    let dfg_script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/reflexivity/scripts/dfg.py");
    let dfg_json = Command::new("python3")
        .arg(&dfg_script)
        .arg(&trace3_path)
        .arg(&trace4_path)
        .arg(&trace5_path)
        .output()
        .unwrap();
    assert!(
        dfg_json.status.success(),
        "dfg.py JSON failed: {}",
        String::from_utf8_lossy(&dfg_json.stderr)
    );
    let dfg_val: Value = serde_json::from_slice(&dfg_json.stdout).unwrap();
    assert_eq!(dfg_val["meta"]["source_count"], 3);
    assert_eq!(dfg_val["meta"]["v3_sources"], 1);
    assert_eq!(dfg_val["meta"]["v4_sources"], 1);
    assert_eq!(dfg_val["meta"]["v5_sources"], 1);
    assert!(dfg_val["cohorts"]["v3"]["node"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|node| !node["id"].as_str().unwrap().starts_with("resource_")));
    assert!(dfg_val["cohorts"]["v5"]["actor"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|node| node["id"] == "resource_acquired" && node["count"] == 4));
    assert!(
        dfg_val["cohorts"]["all"]["node"]["event_count"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        dfg_val["cohorts"]["v4"]["actor"]["event_count"]
            .as_u64()
            .unwrap()
            > 0
    );

    let dfg_html = c5.dir.path().join("dfg.html");
    let html_out = Command::new("python3")
        .arg(&dfg_script)
        .arg(&trace3_path)
        .arg(&trace4_path)
        .arg(&trace5_path)
        .arg("--html")
        .arg(&dfg_html)
        .output()
        .unwrap();
    assert!(
        html_out.status.success(),
        "dfg.py --html failed: {}",
        String::from_utf8_lossy(&html_out.stderr)
    );
    let html_body = std::fs::read_to_string(&dfg_html).unwrap();
    assert!(html_body.contains("Directly-Follows Graph (DFG)"));
    assert!(!html_body.contains("__VLV_DFG_JSON__"));
    let html_dup = Command::new("python3")
        .arg(&dfg_script)
        .arg(&trace5_path)
        .arg("--html")
        .arg(&dfg_html)
        .output()
        .unwrap();
    assert!(
        !html_dup.status.success(),
        "dfg.py --html must refuse to overwrite existing files"
    );

    // Nearest-rank P90 on 2-sample [1s, 31s] + malformed event/ID boundary validation
    let p90_trace = c5.dir.path().join("p90_trace.json");
    std::fs::write(
        &p90_trace,
        r#"{"command":"trace","ok":true,"data":{"source":{"schema_version":8},"run":{"run_id":"run1"},"nodes":[],"events":[
            {"event_seq":1,"run_id":"run1","node_id":"n1","event_type":"node_spawned","actor_node_id":"n1","created_at":"2026-12-23T00:00:00Z","data":{}},
            {"event_seq":2,"run_id":"run1","node_id":"n1","event_type":"node_resumed","actor_node_id":"n1","created_at":"2026-12-23T00:00:01Z","data":{}},
            {"event_seq":3,"run_id":"run1","node_id":"n2","event_type":"node_spawned","actor_node_id":"n2","created_at":"2026-12-23T00:00:00Z","data":{}},
            {"event_seq":4,"run_id":"run1","node_id":"n2","event_type":"node_resumed","actor_node_id":"n2","created_at":"2026-12-23T00:00:31Z","data":{}}
        ]}}"#,
    )
    .unwrap();
    let p90_out = Command::new("python3")
        .arg(&dfg_script)
        .arg(&p90_trace)
        .output()
        .unwrap();
    assert!(
        p90_out.status.success(),
        "dfg.py p90 failed: {}",
        String::from_utf8_lossy(&p90_out.stderr)
    );
    let p90_val: Value = serde_json::from_slice(&p90_out.stdout).unwrap();
    let e = &p90_val["cohorts"]["all"]["node"]["edges"][0];
    assert_eq!(e["median_s"], 16.0);
    assert_eq!(e["p90_s"], 31.0);

    let bad_trace = c5.dir.path().join("bad_trace.json");
    std::fs::write(&bad_trace, r#"{"command":"trace","ok":true,"data":{"source":{"schema_version":4},"events":[{"event_seq":1,"node_id":["bad"],"event_type":"node_spawned","created_at":"2026-12-23T00:00:00Z"}]}}"#).unwrap();
    let bad_out = Command::new("python3")
        .arg(&dfg_script)
        .arg(&bad_trace)
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    let bad_err = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        bad_err.contains("malformed event at index 0"),
        "unexpected stderr: {bad_err}"
    );
}

#[cfg(unix)]
#[test]
fn launcher_accepts_current_version_and_rejects_beta5() {
    use std::os::unix::fs::PermissionsExt;

    let launcher = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/villv/bin/vlv");
    let ok = Command::new(&launcher)
        .env("VLV_BIN", env!("CARGO_BIN_EXE_vlv"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "launcher rejected current binary: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(String::from_utf8_lossy(&ok.stdout).contains(env!("CARGO_PKG_VERSION")));

    let tmp = TempDir::new().unwrap();
    let fake_beta5 = tmp.path().join("vlv-beta5");
    std::fs::write(&fake_beta5, "#!/bin/sh\necho 'vlv 0.1.0-beta.5'\n").unwrap();
    std::fs::set_permissions(&fake_beta5, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bad = Command::new(&launcher)
        .env("VLV_BIN", &fake_beta5)
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains(env!("CARGO_PKG_VERSION")));
}

fn routing_policy() -> Value {
    json!({
        "quota_groups": {
            "a": {"provider": "host", "weight": 3, "effort_key": "effort"},
            "b": {"provider": "host", "effort_key": "reasoning"},
            "c": {},
            "unused": {"provider": "unrouted"},
            "off": {"disabled": true}
        },
        "models": {
            "vendor/main": {
                "tier": "strong",
                "cost_factor": 2,
                "allowed_roles": ["work*", "review", "main"],
                "routes": {
                    "a": {"capacity": 2, "dispatch_model": "alias", "options": {"effort": "default", "flag": true, "max": 2}},
                    "b": {"capacity": 1, "dispatch_model": "different", "cost_factor": 4}
                }
            },
            "alias": {"tier": "strong", "routes": {"c": {"capacity": 1, "dispatch_model": "hidden"}}},
            "hidden": {"tier": "strong", "routes": {"b": {"capacity": 1}}},
            "fallback": {"tier": "strong", "routes": {"c": {"capacity": 2}}},
            "sibling": {"tier": "strong", "routes": {"a": {"capacity": 3}}},
            "low": {"tier": "light", "routes": {"c": {"capacity": 1}}},
            "scarce": {"tier": "strong", "scarce": true, "routes": {"b": {"capacity": 1}, "a": {"capacity": 1, "scarce": false}}},
            "off-only": {"tier": "strong", "routes": {"off": {"capacity": 1, "dispatch_model": "off-token"}}}
        },
        "roles": {
            "worker": {
                "min_tier": "standard",
                "prefer": [["a/vendor/main"], ["b/vendor/main"], ["fallback"]],
                "recommended_effort": "generic",
                "overrides": {
                    "vendor/main": {"effort": "model", "max": 3},
                    "a/vendor/main": {"effort": "exact", "flag": false}
                }
            },
            "review": {"min_tier": "strong", "prefer": [["low", "scarce", "off-only", "vendor/main", "alias", "hidden"], ["fallback"]]},
            "sibling": {"prefer": [["sibling"]]},
            "main": {"prefer": [["a/vendor/main"]]},
            "only": {"prefer": [["fallback"]], "on_exhausted": "escalate"}
        },
        "slots": {"build": {"capacity": 1}, "aux": {"capacity": 2}}
    })
}

#[test]
fn resource_set_rejects_a_non_root_actor() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    let child = cli.child(&root, "policy writer");
    let attempt = cli.claim(&child);
    let policy = json!({"slots": {"build": {"capacity": 1}}});
    cli.err_stdin(
        &[
            "resource",
            "set",
            "--file",
            "-",
            "--as",
            &child,
            "--attempt",
            &attempt,
        ],
        &policy.to_string(),
        3,
        "GUARDRAIL_VIOLATION",
    );
    assert_eq!(cli.ok(&["resource", "status"])["slots"], json!([]));
}

#[test]
fn cooldown_rejects_timestamps_past_year_9999() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(&root, &routing_policy());
    for (flag, value) in [
        ("--for", "9999999d"),
        ("--until", "9999-12-31T23:59:59.999-12:00"),
    ] {
        cli.err(
            &[
                "resource",
                "cooldown",
                "a",
                flag,
                value,
                "--reason",
                "past supported range",
                "--as",
                &root,
            ],
            2,
            "USAGE_ERROR",
        );
    }
    assert_eq!(cli.ok(&["resource", "status"])["cooldowns"], json!([]));
}

#[test]
fn resource_set_prunes_cooldowns_for_removed_quota_groups() {
    let cli = Cli::new();
    let (run, root) = cli.init();
    let mut policy = routing_policy();
    cli.set(&root, &policy);
    cli.ok(&[
        "resource", "cooldown", "unused", "--for", "30m", "--reason", "quota", "--as", &root,
    ]);
    policy["quota_groups"]
        .as_object_mut()
        .unwrap()
        .remove("unused")
        .unwrap();
    let set = cli.set(&root, &policy);
    assert_eq!(set["cleared_cooldowns"], 1);
    assert_eq!(cli.ok(&["resource", "status"])["cooldowns"], json!([]));
    let trace = cli.ok(&["trace", "--run", &run]);
    let recovered = trace["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["event_type"] == "resource_recovered")
        .unwrap();
    assert_eq!(recovered["data"]["scope_type"], "quota_group");
    assert_eq!(recovered["data"]["scope_id"], "unused");
    assert_eq!(recovered["data"]["reason"], "policy_removed");
}

#[test]
fn trace_evaluates_route_health_at_the_snapshot_cutoff() {
    let cli = Cli::new();
    let (run, root) = cli.init();
    cli.set(&root, &routing_policy());
    let cooldown = cli.ok(&[
        "resource",
        "cooldown",
        "a/vendor/main",
        "--scope",
        "route",
        "--for",
        "100ms",
        "--reason",
        "short cooldown",
        "--as",
        &root,
    ]);
    thread::sleep(Duration::from_millis(120));
    let status = cli.ok(&["resource", "status", "--route", "a/vendor/main"]);
    assert_eq!(status["routes"][0]["health"], "probing");
    let trace = cli.ok(&["trace", "--run", &run]);
    assert_eq!(
        trace["window"]["cutoff_at"],
        trace["window"]["last_event_at"]
    );
    let route = trace["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["target_id"] == "a/vendor/main")
        .unwrap();
    assert!(route.get("resource_id").is_none());
    assert_eq!(route["health"], "cooldown");
    assert_eq!(route["cooldown_until"], cooldown["cooldown_until"]);
}

#[test]
fn v5_policy_parses_orthogonal_tables_and_validates_all_namespaces() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    let valid = routing_policy();
    let paths = [
        ("/quota_groups/a/provider", json!(null)),
        ("/quota_groups/a/provider", json!(" ")),
        ("/quota_groups/a/effort_key", json!(" ")),
        ("/quota_groups/a/weight", json!(0)),
        ("/quota_groups/a/weight", json!(null)),
        ("/quota_groups/a", json!({"capacity": 2})),
        ("/quota_groups/a", json!(["host", 1, false, "effort"])),
        ("/quota_groups/a", json!({"allowlist": []})),
        ("/quota_groups/a/effort_key", json!(null)),
        ("/models/alias/routes", json!({})),
        ("/models/alias/routes", json!({"missing": {"capacity": 1}})),
        ("/models/alias/routes/c/capacity", json!(0)),
        ("/models/alias/routes/c/dispatch_model", json!(null)),
        ("/models/alias/routes/c/dispatch_model", json!(" ")),
        (
            "/models/alias/routes/c",
            json!({"capacity": 1, "cost_factor": -1}),
        ),
        (
            "/models/alias/routes/c",
            json!({"capacity": 1, "scarce": null}),
        ),
        ("/roles/review/prefer", json!([])),
        ("/roles/review/prefer", json!([[]])),
        ("/roles/review/prefer", json!([["undeclared"]])),
        (
            "/roles/review/prefer",
            json!([["vendor/main"], ["a/vendor/main"]]),
        ),
        ("/roles/review/min_tier", json!("bogus")),
        ("/roles/worker/recommended_effort", json!("   ")),
        ("/roles/worker/overrides", json!({"undeclared": {}})),
        (
            "/roles/worker/overrides",
            json!({"b/vendor/main": {"reasoning": false}}),
        ),
        (
            "/roles/worker/overrides",
            json!({"vendor/main": {"reasoning": " "}}),
        ),
        (
            "/roles/worker/overrides",
            json!({"vendor/main": {"flag": null}}),
        ),
        (
            "/roles/worker/overrides",
            json!({"vendor/main": {"flag": []}}),
        ),
        (
            "/roles/worker/overrides",
            json!({"vendor/main": {"flag": {}}}),
        ),
        (
            "/models/vendor~1main/routes/a/options",
            json!({"effort": 4}),
        ),
        (
            "/models/vendor~1main/routes/a/options",
            json!({"effort": " " }),
        ),
        (
            "/models/vendor~1main/routes/a/options",
            json!({"flag": [1]}),
        ),
        (
            "/models/vendor~1main/routes/a/options",
            json!({"flag": null}),
        ),
        (
            "/models/vendor~1main/routes/a/options",
            json!({"flag": {"nested": true}}),
        ),
        ("/models/vendor~1main/allowed_roles", json!([" "])),
        ("/slots/build/capacity", json!(0)),
    ];
    let reject = |policy: &Value| {
        cli.err_stdin(
            &["resource", "set", "--file", "-", "--as", &root],
            &policy.to_string(),
            2,
            "USAGE_ERROR",
        )
    };
    for (path, invalid) in paths {
        let mut policy = valid.clone();
        *policy.pointer_mut(path).unwrap() = invalid;
        reject(&policy);
    }
    for policy in [
        json!({"resources": {}}),
        json!({"providers": {}}),
        json!({"tier_order": []}),
        json!({"tier_order": ["x","x"]}),
        json!({"tier_order": [" "]}),
        json!({"tier_order": null}),
        json!({"quota_groups": {"two/parts": {}}}),
        json!({"quota_groups": {"a": {"provider": "a"}}}),
        json!({"quota_groups": {"a": {"provider": "a/m"}}, "models": {"m": {"routes": {"a": {"capacity": 1}}}}}),
        json!({"quota_groups": {"a": {"provider": "p"}}, "slots": {"p": {"capacity": 1}}}),
        json!({"quota_groups": {"a": {}}, "slots": {"a": {"capacity": 1}}}),
        json!({"quota_groups": {"a": {}}, "slots": {"a/m": {"capacity": 1}}, "models": {"m": {"routes": {"a": {"capacity": 1}}}}}),
        json!({"quota_groups": {"a": {}}, "models": {"m": {"routes": {"a": {"capacity": 1}}}, "a/m": {"routes": {"a": {"capacity": 1}}}}}),
    ] {
        reject(&policy);
    }
    let mut policy = valid.clone();
    policy["models"]["vendor/main"]["disallowed_roles"] = json!(["worker"]);
    reject(&policy);

    assert_eq!(cli.set(&root, &valid)["quota_group_count"], 5);
    let status = cli.ok(&["resource", "status"]);
    assert_eq!(status["quota_groups"]["unused"]["provider_id"], "unrouted");
    assert_eq!(
        status["roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|role| role["role_name"] == "review")
            .unwrap()["prefer"][0],
        json!([
            "c/low",
            "a/scarce",
            "b/scarce",
            "off/off-only",
            "a/vendor/main",
            "b/vendor/main",
            "c/alias",
            "b/hidden"
        ])
    );
}

#[test]
fn v5_routes_merge_options_and_exclude_both_model_identities() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(&root, &routing_policy());
    let route = cli.ok(&[
        "resource",
        "acquire",
        "--dry-run",
        "--role",
        "worker",
        "--as",
        "ignored",
    ]);
    assert_eq!(route["acquired"], false);
    assert_eq!(route["holder_node_id"], Value::Null);
    assert!(route.get("leases").is_none());
    assert_eq!(route["recommended_effort"], "exact");
    assert_eq!(
        route["route"]["options"],
        json!({"effort":"exact", "flag": false, "max": 3})
    );
    assert_eq!(route["route"]["model"], "alias");
    assert_eq!(route["route"]["model_id"], "vendor/main");

    let route = cli.ok(&[
        "resource",
        "acquire",
        "--dry-run",
        "--role",
        "worker",
        "--exclude",
        "a/vendor/main",
    ]);
    assert_eq!(route["route"]["route_id"], "b/vendor/main");
    assert_eq!(route["route"]["cost_factor"], 4.0);
    assert_eq!(route["recommended_effort"], "generic");
    assert_eq!(
        route["route"]["options"],
        json!({"reasoning":"generic", "effort": "model", "max": 3})
    );

    for token in ["vendor/main", "alias", "different"] {
        let choice = cli.ok(&[
            "resource",
            "acquire",
            "--dry-run",
            "--role",
            "worker",
            "--exclude-model",
            token,
        ]);
        assert_eq!(choice["route"]["route_id"], "c/fallback");
        assert_eq!(choice["recommended_effort"], "generic");
        assert_eq!(choice["route"]["options"], json!({}));
    }
    let (exit, env) = cli.run(
        &[
            "resource",
            "acquire",
            "--dry-run",
            "--role",
            "review",
            "--exclude",
            "a/scarce",
            "--exclude-model",
            "alias",
            "--exclude-model",
            "off-token",
            "--exclude-model",
            "missing",
            "--exclude-model",
            "missing",
        ],
        None,
    );
    assert_eq!(exit, 0, "{env}");
    assert_eq!(env["data"]["route"]["route_id"], "b/hidden");
    let reasons: Vec<_> = env["data"]["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["reason"].as_str().unwrap())
        .collect();
    assert!(reasons.contains(&"below_min_tier"));
    assert!(reasons.contains(&"scarce_disallowed"));
    assert!(reasons.contains(&"quota_group_disabled"));
    assert_eq!(env["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(env["warnings"][0]["code"], "UNMATCHED_EXCLUDE_MODEL");

    let failure = cli.err(
        &[
            "resource",
            "acquire",
            "--dry-run",
            "--role",
            "only",
            "--exclude-model",
            "fallback",
            "--exclude-model",
            "missing",
            "--exclude-model",
            "missing",
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(
        failure["details"]["unmatched_exclude_models"],
        json!(["missing"])
    );
    assert_eq!(failure["details"]["on_exhausted"], "escalate");
    let usage = cli.err(
        &[
            "resource",
            "acquire",
            "--role",
            "only",
            "--exclude-model",
            "missing",
        ],
        2,
        "USAGE_ERROR",
    );
    assert!(usage["message"]
        .as_str()
        .unwrap()
        .contains("--for <child_id>"));
    assert!(usage["details"].get("unmatched_exclude_models").is_none());
}

#[test]
fn v5_acquire_and_release_preserve_atomicity_and_lease_ownership() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    let policy = routing_policy();
    cli.set(&root, &policy);
    let holder = cli.child(&root, "holder");
    let other = cli.child(&root, "other");
    cli.err(
        &[
            "resource", "acquire", "--role", "worker", "--for", &root, "--as", &root,
        ],
        3,
        "GUARDRAIL_VIOLATION",
    );
    let holder_attempt = cli.claim(&holder);
    cli.err(
        &[
            "resource",
            "acquire",
            "--role",
            "worker",
            "--for",
            &holder,
            "--as",
            &holder,
            "--attempt",
            &holder_attempt,
        ],
        3,
        "GUARDRAIL_VIOLATION",
    );
    cli.err(
        &[
            "resource",
            "acquire",
            "--role",
            "worker",
            "--for",
            &other,
            "--as",
            &holder,
            "--attempt",
            &holder_attempt,
        ],
        3,
        "GUARDRAIL_VIOLATION",
    );
    cli.err(
        &[
            "resource",
            "acquire",
            "--route",
            "a/vendor/main",
            "--as",
            &root,
        ],
        2,
        "USAGE_ERROR",
    );
    cli.err(
        &[
            "resource",
            "acquire",
            "--slot",
            "build",
            "--exclude-model",
            "alias",
            "--as",
            &root,
        ],
        2,
        "USAGE_ERROR",
    );
    cli.err(
        &[
            "resource",
            "acquire",
            "--slot",
            "build",
            "--for",
            &other,
            "--dry-run",
        ],
        2,
        "USAGE_ERROR",
    );

    let lease_data = cli.ok(&[
        "resource", "acquire", "--role", "worker", "--for", &holder, "--slot", "build", "--slot",
        "build", "--as", &root,
    ]);
    let leases = lease_data["leases"].as_array().unwrap();
    assert_eq!(leases.len(), 2);
    assert_eq!(leases[0]["target_kind"], "route");
    assert_eq!(leases[1]["target_kind"], "slot");
    assert_eq!(leases[0]["event_seq"], leases[1]["event_seq"]);
    assert_eq!(leases[0]["holder_attempt"], 1);
    let conflict = cli.err(
        &[
            "resource", "acquire", "--role", "sibling", "--for", &holder, "--as", &root, "--wait",
        ],
        5,
        "CONFLICT",
    );
    assert_eq!(conflict["details"]["existing_route_id"], "a/vendor/main");
    assert_eq!(
        conflict["details"]["existing_lease_id"],
        leases[0]["lease_id"]
    );
    cli.err(
        &[
            "resource", "acquire", "--slot", "aux", "--slot", "build", "--for", &holder, "--as",
            &root,
        ],
        5,
        "CONFLICT",
    );
    let full = cli.err(
        &[
            "resource", "acquire", "--slot", "aux", "--slot", "build", "--role", "worker", "--for",
            &other, "--as", &root,
        ],
        3,
        "CAPACITY_EXHAUSTED",
    );
    assert_eq!(full["details"]["blocked_by"], "build");
    assert_eq!(full["details"]["holders"], json!([holder]));
    cli.err(
        &["resource", "acquire", "--slot", "build", "--dry-run"],
        3,
        "CAPACITY_EXHAUSTED",
    );
    cli.err(
        &[
            "resource",
            "acquire",
            "--slot",
            "build",
            "--slot",
            "unknown",
            "--dry-run",
            "--role",
            "worker",
        ],
        4,
        "NOT_FOUND",
    );
    assert_eq!(
        cli.ok(&["resource", "status", "--node", &other])["leases"],
        json!([])
    );
    cli.ok(&[
        "resource",
        "acquire",
        "--slot",
        "aux",
        "--as",
        &holder,
        "--attempt",
        &holder_attempt,
    ]);

    let status = cli.ok(&[
        "resource",
        "status",
        "--route",
        "a/vendor/main",
        "--slot",
        "build",
        "--node",
        &holder,
    ]);
    assert_eq!(status["leases"].as_array().unwrap().len(), 2);
    assert_eq!(status["routes"][0]["available_slots"], 1);
    assert_eq!(status["slots"][0]["available_slots"], 0);

    for (path, new) in [
        ("/quota_groups/a/provider", json!("other-host")),
        (
            "/models/vendor~1main/routes/a/dispatch_model",
            json!("other-dispatch"),
        ),
    ] {
        let mut changed = policy.clone();
        *changed.pointer_mut(path).unwrap() = new;
        cli.err_stdin(
            &["resource", "set", "--file", "-", "--as", &root],
            &changed.to_string(),
            5,
            "CONFLICT",
        );
    }
    let mut changed = policy.clone();
    changed["slots"].as_object_mut().unwrap().remove("build");
    cli.err_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &changed.to_string(),
        5,
        "CONFLICT",
    );
    cli.err_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        "{}",
        5,
        "CONFLICT",
    );

    let released = cli.ok(&[
        "resource", "release", "--model", "--slot", "build", "--for", &holder, "--as", &root,
    ]);
    assert_eq!(released["released_leases"].as_array().unwrap().len(), 2);
    let events_before: u64 = cli
        .db()
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        cli.ok(&[
            "resource", "release", "--model", "--slot", "build", "--for", &holder, "--as", &root
        ])["released_leases"],
        json!([])
    );
    let events_after: u64 = cli
        .db()
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(events_before, events_after);
    assert_eq!(
        cli.ok(&["resource", "status", "--node", &holder])["leases"][0]["target_id"],
        "aux"
    );
    cli.report_done(&holder, &holder_attempt);
    assert_eq!(cli.ok(&["resource", "status"])["leases"], json!([]));
    cli.set(&root, &json!({}));
}

#[test]
fn l1_enforces_target_foreign_keys_and_per_holder_uniqueness() {
    let cli = Cli::new();
    let (run, root) = cli.init();
    cli.set(&root, &routing_policy());
    let child = cli.child(&root, "holder");
    cli.ok(&[
        "resource", "acquire", "--role", "worker", "--slot", "build", "--for", &child, "--as",
        &root,
    ]);
    let db = cli.db();
    db.pragma_update(None, "foreign_keys", "ON").unwrap();

    let cases = [
        (
            "resource_route_leases",
            "route_id",
            "unknown/route",
            &root,
            787,
        ),
        ("resource_slot_leases", "slot_id", "unknown", &root, 787),
        (
            "resource_route_leases",
            "route_id",
            "b/vendor/main",
            &child,
            2067,
        ),
        ("resource_slot_leases", "slot_id", "build", &child, 2067),
    ];
    for (table, field, target, holder, code) in cases {
        let result = db.execute(&format!("INSERT INTO {table}(lease_id, run_id, {field}, holder_node_id,
            holder_attempt, acquired_by_node_id, acquired_at) VALUES ('extra', ?1, ?2, ?3, 0, ?4, '2026-12-23T00:00:00Z')"),
            params![run, target, holder, root]);
        assert!(
            matches!(result, Err(rusqlite::Error::SqliteFailure(err, _)) if err.extended_code == code),
            "{result:?}"
        );
    }
    for sql in [
        "DELETE FROM resource_routes WHERE route_id = 'a/vendor/main'",
        "DELETE FROM resource_slots WHERE slot_id = 'build'",
        "DELETE FROM resource_quota_groups WHERE quota_group = 'a'",
    ] {
        let result = db.execute(sql, []);
        assert!(
            matches!(result, Err(rusqlite::Error::SqliteFailure(err, _)) if err.extended_code == 787),
            "{result:?}"
        );
    }
}

#[test]
fn cooldown_probing_scope_reports_sibling_holders_and_preserves_fallbacks() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    let policy = routing_policy();
    cli.set(&root, &policy);
    let a = cli.child(&root, "first");
    let b = cli.child(&root, "second");

    let cooldown = cli.ok(&[
        "resource",
        "cooldown",
        "a/vendor/main",
        "--as",
        &root,
        "--for",
        "1h",
        "--reason",
        "pool",
    ]);
    assert_eq!(cooldown["scope_type"], "quota_group");
    assert_eq!(cooldown["scope_id"], "a");
    let fallback = cli.ok(&[
        "resource", "acquire", "--role", "worker", "--for", &b, "--wait", "--as", &root,
    ]);
    assert_eq!(fallback["route"]["route_id"], "b/vendor/main");
    cli.ok(&["resource", "release", "--all", "--for", &b, "--as", &root]);
    cli.db()
        .execute(
            "UPDATE resource_cooldowns SET cooldown_until = '2026-12-23T00:00:00Z'",
            [],
        )
        .unwrap();

    let first = cli.ok(&[
        "resource", "acquire", "--role", "worker", "--for", &a, "--as", &root,
    ]);
    assert_eq!(first["route"]["effective_capacity"], 1);
    assert_eq!(first["route"]["health"], "probing");
    let failure = cli.err(
        &[
            "resource", "acquire", "--role", "sibling", "--for", &b, "--as", &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(
        failure["details"]["skipped"][0],
        json!({"route_id":"a/sibling","reason":"probing_busy","holders":[a]})
    );
    assert_eq!(failure["details"]["holders"], json!([a]));
    let status = cli.ok(&["resource", "status", "--route", "a/sibling"]);
    assert_eq!(status["routes"][0]["available_slots"], 0);
    assert_eq!(status["cooldowns"][0]["stored_state"], "probing");

    let provider_cd = cli.ok(&[
        "resource", "cooldown", "host", "--as", &root, "--for", "1h", "--reason", "provider",
    ]);
    assert_eq!(provider_cd["scope_type"], "provider");
    let recovering = cli.ok(&["resource", "recover", "a/vendor/main", "--as", &root]);
    assert_eq!(recovering["scope_type"], "provider");
    assert_eq!(recovering["cleared_from"], "cooldown");
    assert_eq!(
        cli.ok(&["resource", "recover", "a/vendor/main", "--as", &root])["scope_type"],
        "quota_group"
    );
    cli.ok(&[
        "resource",
        "cooldown",
        "unused",
        "--as",
        &root,
        "--for",
        "1h",
        "--reason",
        "unused pool",
    ]);
    cli.ok(&[
        "resource",
        "cooldown",
        "unrouted",
        "--as",
        &root,
        "--for",
        "1h",
        "--reason",
        "unused provider",
    ]);
    cli.ok(&[
        "resource",
        "cooldown",
        "a/vendor/main",
        "--scope",
        "route",
        "--as",
        &root,
        "--for",
        "1h",
        "--reason",
        "exact route",
    ]);
    assert_eq!(cli.set(&root, &policy)["cleared_cooldowns"], 0);
    assert_eq!(
        cli.ok(&["resource", "status"])["cooldowns"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    cli.err(
        &[
            "resource", "cooldown", "build", "--scope", "provider", "--as", &root, "--for", "1h",
            "--reason", "invalid",
        ],
        2,
        "USAGE_ERROR",
    );
    cli.err(
        &["resource", "recover", "build", "--as", &root],
        2,
        "USAGE_ERROR",
    );
    let attempt = cli.claim(&b);
    cli.err(
        &[
            "resource",
            "recover",
            "a/vendor/main",
            "--as",
            &b,
            "--attempt",
            &attempt,
        ],
        3,
        "GUARDRAIL_VIOLATION",
    );
    cli.ok_stdin(
        &[
            "resource",
            "set",
            "--file",
            "-",
            "--reset-health",
            "--as",
            &root,
        ],
        &policy.to_string(),
    );
    assert_eq!(cli.ok(&["resource", "status"])["cooldowns"], json!([]));
}

#[test]
fn wait_uses_current_capacity_for_the_retried_holder() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(
        &root,
        &json!({
            "quota_groups": {"g": {}},
            "models": {"m": {"routes": {"g": {"capacity": 1}}}},
            "roles": {"worker": {"prefer": [["m"]]}},
            "slots": {"build": {"capacity": 1}, "aux": {"capacity": 1}}
        }),
    );
    let occupier = cli.child(&root, "occupier");
    let waiting = cli.child(&root, "waiting");
    cli.ok(&[
        "resource", "acquire", "--role", "worker", "--slot", "build", "--for", &occupier, "--as",
        &root,
    ]);
    cli.err(
        &[
            "resource", "acquire", "--role", "worker", "--slot", "missing", "--wait", "--for",
            &waiting, "--as", &root,
        ],
        4,
        "NOT_FOUND",
    );
    cli.ok(&[
        "resource", "acquire", "--slot", "aux", "--for", &waiting, "--as", &root,
    ]);
    cli.err(
        &[
            "resource", "acquire", "--role", "worker", "--slot", "aux", "--wait", "--for",
            &waiting, "--as", &root,
        ],
        5,
        "CONFLICT",
    );

    cli.ok(&[
        "fail",
        &waiting,
        "--reason",
        "retry before waiting",
        "--as",
        &root,
    ]);
    cli.ok(&["retry", &waiting, "--as", &root]);
    let process = cli.spawn_async(&[
        "resource", "acquire", "--role", "worker", "--slot", "build", "--wait", "--for", &waiting,
        "--as", &root,
    ]);
    thread::sleep(Duration::from_millis(350));
    cli.ok(&[
        "resource", "release", "--all", "--for", &occupier, "--as", &root,
    ]);
    let (exit, result) = cli.finish_async(process);
    assert_eq!(exit, 0, "{result}");
    assert!(result["data"]["waited_ms"].as_u64().unwrap() > 0);
    assert_eq!(result["data"]["leases"].as_array().unwrap().len(), 2);
    assert_eq!(result["data"]["leases"][0]["holder_attempt"], 1);
}

#[test]
fn unknown_role_takes_precedence_over_a_full_slot() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(&root, &routing_policy());
    let child = cli.child(&root, "waiter");
    cli.ok(&["resource", "acquire", "--slot", "build", "--as", &root]);
    let args = [
        "resource", "acquire", "--role", "unknown", "--slot", "build", "--for", &child, "--as",
        &root,
    ];
    for flags in [&[][..], &["--wait"][..]] {
        let error = cli.err(&[&args[..], flags].concat(), 4, "NOT_FOUND");
        assert_eq!(error["details"]["role_name"], "unknown");
    }
    assert_eq!(
        cli.ok(&["resource", "status", "--node", &child])["leases"],
        json!([])
    );
}

#[test]
fn concurrent_acquire_serializes_capacity_and_child_model_conflicts() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(&root, &routing_policy());
    let a = cli.child(&root, "a");
    let b = cli.child(&root, "b");
    let requests = [&a, &b].map(|holder| {
        cli.spawn_async(&[
            "resource", "acquire", "--role", "worker", "--slot", "build", "--for", holder, "--as",
            &root,
        ])
    });
    let mut exits = requests.map(|p| cli.finish_async(p).0);
    exits.sort();
    assert_eq!(exits, [0, 3]);
    let status = cli.ok(&["resource", "status"]);
    let leases = status["leases"].as_array().unwrap();
    assert_eq!(leases.len(), 2);
    assert_eq!(leases[0]["holder_node_id"], leases[1]["holder_node_id"]);
    let holder = leases[0]["holder_node_id"].as_str().unwrap();
    cli.ok(&[
        "resource", "release", "--all", "--for", holder, "--as", &root,
    ]);

    let requests = ["worker", "sibling"].map(|role| {
        cli.spawn_async(&[
            "resource", "acquire", "--role", role, "--for", holder, "--as", &root,
        ])
    });
    let mut exits = requests.map(|p| cli.finish_async(p).0);
    exits.sort();
    assert_eq!(exits, [0, 5]);
    assert_eq!(
        cli.ok(&["resource", "status"])["leases"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn dry_run_needs_explicit_run_in_multi_run_state_and_checks_slots_read_only() {
    let cli = Cli::new();
    let (run, root) = cli.init();
    cli.set(&root, &routing_policy());
    cli.ok(&["init", "--goal", "another run", "--new-run"]);
    cli.err(
        &[
            "resource",
            "acquire",
            "--role",
            "worker",
            "--dry-run",
            "--as",
            &root,
        ],
        3,
        "AMBIGUOUS_ACTIVE_RUN",
    );
    let choice = cli.ok(&[
        "resource",
        "acquire",
        "--slot",
        "build",
        "--dry-run",
        "--run",
        &run,
    ]);
    assert_eq!(
        choice,
        json!({"run_id":run, "acquired":false, "holder_node_id":null, "route":null})
    );
    assert_eq!(
        cli.ok(&["resource", "status", "--run", &run])["leases"],
        json!([])
    );
}

#[test]
fn a_static_or_long_cooldown_blocker_does_not_wait_for_a_busy_slot() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(&root, &routing_policy());
    let child = cli.child(&root, "child");
    cli.ok(&["resource", "acquire", "--slot", "build", "--as", &root]);
    cli.ok(&[
        "resource", "cooldown", "a", "--as", &root, "--for", "1h", "--reason", "long",
    ]);
    let start = Instant::now();
    let failure = cli.err(
        &[
            "resource",
            "acquire",
            "--role",
            "only",
            "--exclude-model",
            "fallback",
            "--slot",
            "build",
            "--for",
            &child,
            "--as",
            &root,
            "--wait",
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(failure["details"]["blocked_by"], "build");
    let long_cd = cli.err(
        &[
            "resource", "acquire", "--role", "main", "--slot", "build", "--for", &child, "--as",
            &root, "--wait",
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(long_cd["details"]["skipped"][0]["reason"], "cooldown");
    assert!(long_cd["details"]["next_cooldown_expiry"].is_string());
    assert!(long_cd["details"].get("wait_timed_out").is_none());
    let status = cli.ok(&["resource", "status", "--node", &child]);
    assert_eq!(status["leases"], json!([]));
}

#[test]
fn v5_enforces_role_denylist_and_first_eligible_representative_per_pool() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    let policy = json!({
        "quota_groups": {"g": {}},
        "models": {
            "bad": {
                "disallowed_roles": ["prot*"],
                "routes": {"g": {"capacity": 1}}
            },
            "z": {
                "routes": {"g": {"capacity": 1, "cost_factor": 1.0}}
            },
            "a": {
                "routes": {"g": {"capacity": 1, "cost_factor": 1e-100}}
            }
        },
        "roles": {
            "protected": {"prefer": [["bad"]]},
            "allowed": {"prefer": [["bad"]]},
            "pick": {"prefer": [["z", "a"]]}
        }
    });
    cli.set(&root, &policy);

    let denied = cli.err(
        &["resource", "acquire", "--dry-run", "--role", "protected"],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(
        denied["details"]["skipped"],
        json!([{"route_id": "g/bad", "reason": "role_denylist"}])
    );
    let allowed = cli.ok(&["resource", "acquire", "--dry-run", "--role", "allowed"]);
    assert_eq!(allowed["route"]["route_id"], "g/bad");

    let first = cli.ok(&["resource", "acquire", "--dry-run", "--role", "pick"]);
    assert_eq!(first["route"]["route_id"], "g/z");
    let second = cli.ok(&[
        "resource",
        "acquire",
        "--dry-run",
        "--role",
        "pick",
        "--exclude",
        "g/z",
    ]);
    assert_eq!(second["route"]["route_id"], "g/a");
    assert_eq!(
        second["skipped"],
        json!([{"route_id": "g/z", "reason": "excluded_route"}])
    );
}

#[test]
fn slot_capacity_spans_subtrees_and_parent_conflict_includes_its_attempt() {
    let cli = Cli::new();
    let (_, root) = cli.init();
    cli.set(&root, &routing_policy());
    let parent_a = cli.child(&root, "lead a");
    let parent_b = cli.child(&root, "lead b");
    let attempt_a = cli.claim(&parent_a);
    let attempt_b = cli.claim(&parent_b);
    let child = |parent: &str, attempt: &str, goal: &str| {
        cli.ok(&[
            "spawn",
            parent,
            "--as",
            parent,
            "--attempt",
            attempt,
            "--goal",
            goal,
        ])["node_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = child(&parent_a, &attempt_a, "a");
    let b = child(&parent_b, &attempt_b, "b");
    let c = child(&parent_b, &attempt_b, "c");
    for (holder, parent, attempt) in [(&a, &parent_a, &attempt_a), (&b, &parent_b, &attempt_b)] {
        cli.ok(&[
            "resource",
            "acquire",
            "--role",
            "worker",
            "--slot",
            "aux",
            "--for",
            holder,
            "--as",
            parent,
            "--attempt",
            attempt,
        ]);
    }
    let err = cli.err(
        &[
            "resource",
            "acquire",
            "--role",
            "worker",
            "--for",
            &a,
            "--as",
            &parent_a,
            "--attempt",
            &attempt_a,
        ],
        5,
        "CONFLICT",
    );
    assert!(err["message"].as_str().unwrap().contains(&format!(
        "release --model --for {a} --as {parent_a} --attempt {attempt_a} --state"
    )));
    let err = cli.err(
        &[
            "resource",
            "acquire",
            "--slot",
            "aux",
            "--for",
            &c,
            "--as",
            &parent_b,
            "--attempt",
            &attempt_b,
        ],
        3,
        "CAPACITY_EXHAUSTED",
    );
    assert_eq!(err["details"]["holders"], json!([a, b]));
    cli.claim(&a);
    cli.claim(&b);
    assert_eq!(cli.ok(&["next", &root])["run_active_nodes"], 4);
    assert_eq!(cli.ok(&["resource", "status"])["run_active_nodes"], 4);
    cli.ok(&["fail", &parent_b, "--cascade", "--as", &root]);
    assert_eq!(
        cli.ok(&["resource", "status", "--node", &b])["leases"],
        json!([])
    );
    cli.ok(&["cancel", &parent_a, "--as", &root]);
    assert_eq!(cli.ok(&["resource", "status"])["leases"], json!([]));
}
