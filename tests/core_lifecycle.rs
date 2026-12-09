#[rustfmt::skip]
mod cli_tests {
    use std::{fs, path::Path, process::Command};

    use rusqlite::{params, Connection};
    use serde_json::{json, Value};
    use tempfile::{tempdir, TempDir};

    fn run_vlv(state: Option<&Path>, args: &[&str], cwd: &Path, env: &[(&str, &str)]) -> (i32, Value, String, String) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
        cmd.current_dir(cwd).env_remove("VLV_STATE").env_remove("VLV_ACTOR").envs(env.iter().copied());
        if let Some(state) = state {
            cmd.arg("--state").arg(state);
        }
        let output = cmd.args(args).output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        let json = serde_json::from_str(&stdout).unwrap_or(Value::Null);
        (output.status.code().unwrap(), json, stdout, stderr)
    }

    struct Fixture(TempDir);

    impl Fixture {
        fn new() -> Self {
            let fixture = Self(tempdir().unwrap());
            fixture.write("contract", json!({"goal":"task", "scope":"Auth components", "acceptance":"done"}));
            for status in ["done", "failed", "blocked"] {
                fixture.write(status, report_payload(status));
            }
            fixture
        }

        fn write(&self, file: &str, value: Value) {
            fs::write(self.0.path().join(file), value.to_string()).unwrap();
        }
        fn db(&self) -> Connection {
            Connection::open(self.0.path().join("state/villv.db")).unwrap()
        }

        fn run(&self, code: i32, args: &[&str]) -> Value {
            self.run_at(code, "state", self.0.path(), args)
        }

        fn run_at(&self, code: i32, state: &str, cwd: &Path, args: &[&str]) -> Value {
            let (exit, result, stdout, stderr) = run_vlv(Some(Path::new(state)), args, cwd, &[]);
            assert_eq!(exit, code, "{args:?}\n{stdout}\n{stderr}");
            assert_eq!(result["vlv_schema"], "vlv/v0.1", "{stdout}");
            assert_eq!(result["ok"], code == 0, "{result}");
            result
        }

        fn root(&self, extra: &[&str]) -> String {
            string(&self.run(0, &[["init", "--goal", "root"].as_slice(), extra].concat())["data"]["root_node_id"])
        }

        fn spawn(&self, code: i32, parent: &str, kind: &str, contract: &str, extra: &[&str]) -> Value {
            let args = [["spawn", parent, "--kind", kind, "--contract", contract].as_slice(), extra].concat();
            self.run(code, &args)
        }
        fn worker(&self, parent: &str, extra: &[&str]) -> String {
            string(&self.spawn(0, parent, "worker", "contract", extra)["data"]["node_id"])
        }

        fn report(&self, code: i32, node: &str, status: &str) -> Value {
            self.run(code, &["report", node, "--file", status, "--as", node])
        }

        fn ask(&self, id: &str, node: &str, blocking: bool) {
            self.db().execute("INSERT INTO asks (id, run_id, node_id, question, blocking, status, created_at)
                SELECT ?1, run_id, id, 'Question?', ?3, 'open', created_at FROM nodes WHERE id = ?2", params![id, node, blocking]).unwrap();
        }
        fn lease(&self, node: &str) {
            self.db().execute("INSERT INTO leases (id, run_id, resource, holder_node_id, status, acquired_at)
                SELECT id, run_id, 'gpu', id, 'active', created_at FROM nodes WHERE id = ?1", [node]).unwrap();
        }
        fn status(&self, table: &str, id: &str) -> String {
            self.db().query_row(&format!("SELECT status FROM {table} WHERE id = ?1"), [id], |row| row.get(0)).unwrap()
        }
    }

    fn report_payload(status: &str) -> Value {
        json!({
            "status":status, "summary":status, "outputs":[status], "score":7,
            "escalations":["issue"], "followups":["next"]
        })
    }

    fn string(value: &Value) -> String {
        value.as_str().unwrap_or_else(|| panic!("expected string, got {value}")).to_owned()
    }

    fn row<'a>(rows: &'a Value, node: &str) -> &'a Value {
        rows.as_array().unwrap().iter().find(|item| item["node_id"] == node)
            .unwrap_or_else(|| panic!("{node} missing from {rows}"))
    }

    #[test]
    fn cli_errors_help_and_human_output() {
        let f = Fixture::new();
        let (code, json, _, stderr) = run_vlv(None, &["next"], f.0.path(), &[]);
        assert_eq!(code, 2);
        assert_eq!(json["vlv_schema"], "vlv/v0.1");
        assert!(stderr.contains("missing required --state <dir> or VLV_STATE"));
        f.run(4, &["next"]);
        let root = f.root(&[]);
        f.spawn(2, &root, "worker", "contract", &["--gather", "pick:0"]);
        f.spawn(4, &root, "worker", "contract", &["--after", "missing"]);
        f.run(4, &["resume", "missing"]);
        for (args, want, message) in [
            (vec!["--help"], 0, "Usage: vlv"),
            (vec!["--version"], 0, "vlv "),
            (vec!["next", "--human"], 0, "succeeded"),
            (vec!["resume", "missing", "--human"], 4, "NOT_FOUND"),
            (vec!["spawn", &root, "--human"], 2, "USAGE_ERROR"),
        ] {
            let (code, json, stdout, _) = run_vlv(None, &args, f.0.path(), &[("VLV_STATE", "state")]);
            assert_eq!(code, want, "{stdout}");
            assert!(json.is_null() && stdout.contains(message), "{stdout}");
        }
        let env = [("VLV_STATE", "state"), ("VLV_ACTOR", "missing")];
        assert_eq!(run_vlv(None, &["resume", &root], f.0.path(), &env).0, 4);
    }

    #[test]
    fn active_runs_and_immutable_spawn_keys() {
        let f = Fixture::new();
        f.write("root", json!({"goal":"root", "scope":"root", "acceptance":"done", "budget":{"max_children":1}}));
        f.write("roles", json!({"review":"model-a"}));
        let root = f.root(&["--contract", "root", "--roles", "roles", "--notify", "notify-command"]);
        let rejection = f.run(3, &["init", "--goal", "duplicate"]);
        assert_eq!(rejection["error"]["details"]["active_runs"][0]["root_node_id"], root);
        assert_ne!(root, f.root(&["--new-run"]));
        let options = ["--key", "stable", "--role", "review", "--gather", "all"];
        let child = f.spawn(0, &root, "worker", "contract", &options);
        let node = string(&child["data"]["node_id"]);
        assert_eq!(child["data"]["routing_hint"], "model-a");
        let sql = "SELECT notify_cmd FROM runs WHERE root_node_id = ?1";
        assert_eq!(f.db().query_row(sql, [&root], |r| r.get::<_, String>(0)).unwrap(), "notify-command");
        f.spawn(3, &root, "worker", "contract", &[]);
        let amended = f.run(0, &["amend", &node, "--contract", "root", "--by", "parent", "--as", &root]);
        assert_eq!(amended["data"]["contract_version"], 2);
        assert_eq!(row(&amended["data"]["wake"], &node)["action"], "wake");
        for status in ["pending", "running", "done"] {
            if status == "running" {
                f.run(0, &["resume", &node]);
            }
            if status == "done" {
                f.report(0, &node, "done");
                f.report(0, &root, "done");
            }
            let replay = f.spawn(0, &root, "worker", "contract", &options);
            assert_eq!(replay["data"]["node_id"], node);
            assert_eq!(replay["data"]["idempotent_reused"], true);
            assert_eq!(replay["data"]["node"]["contract_version"], 2);
            assert_eq!(replay.get("next_actions").is_some(), status == "pending");
            f.spawn(5, &root, "worker", "root", &options);
        }
    }

    #[test]
    fn budgets_guardrails_and_subtree_cancellation() {
        let f = Fixture::new();
        f.write("root", json!({"goal":"root", "scope":"root", "acceptance":"done", "budget":{
            "max_depth":3, "max_children":2, "max_rounds.loop":1
        }}));
        let root = f.root(&["--contract", "root"]);
        let round = ["--round", "loop"];
        let worker = f.worker(&root, &round);
        f.spawn(3, &root, "worker", "contract", &round);
        let thread = string(&f.spawn(0, &root, "thread", "contract", &[])["data"]["node_id"]);
        f.spawn(3, &root, "worker", "contract", &[]);
        f.spawn(3, &thread, "worker", "contract", &["--as", &root]);
        f.spawn(3, &worker, "thread", "contract", &["--as", &worker]);
        let child = f.worker(&worker, &["--as", &root]);
        let deeper = f.worker(&child, &[]);
        f.spawn(3, &deeper, "worker", "contract", &[]);
        for cmd in [
            vec!["report", &worker, "--file", "done", "--as", &thread],
            vec!["cancel", &worker, "--as", &thread],
            vec!["retry", &worker, "--as", &thread],
            vec!["amend", &worker, "--contract", "contract", "--by", "parent", "--as", &thread],
            vec!["amend", &root, "--contract", "contract", "--by", "human", "--as", &child],
        ] {
            assert_eq!(f.run(3, &cmd)["error"]["code"], "GUARDRAIL_VIOLATION");
        }
        let amend = f.run(0, &["amend", &child, "--contract", "contract", "--by", "human", "--as", &worker]);
        assert_eq!(amend["data"]["wake"].as_array().unwrap().len(), 1);
        assert_eq!(amend["data"]["wake"][0]["node_id"], child);
        f.ask("cancel-me", &child, true);
        f.lease(&deeper);
        f.run(0, &["cancel", &worker, "--as", &root]);
        for node in [&worker, &child, &deeper] {
            assert_eq!(f.status("nodes", node), "cancelled");
        }
        assert_eq!(f.status("asks", "cancel-me"), "cancelled");
        assert_eq!(f.status("leases", &deeper), "released");
        let before = f.run(0, &["resume", &worker]);
        let repeat = f.run(0, &["cancel", &worker]);
        assert_eq!(repeat["data"], json!({"node_id": worker, "cancelled_nodes": [], "event_seq": null, "wake": []}));
        assert!(repeat.get("next_actions").is_none());
        assert_eq!(f.run(0, &["resume", &worker])["data"]["last_event"], before["data"]["last_event"]);
        f.worker(&root, &round);
    }

    #[test]
    fn path_components_and_routing_warnings() {
        let f = Fixture::new();
        f.write("roles", json!({"source":"same", "review":"same"}));
        let root = f.root(&["--roles", "roles"]);
        for (file, path) in [("auth", "src/auth"), ("auth2", "src/auth2"), ("login", "src/auth/login.rs")] {
            f.write(file, json!({"goal":file, "scope":{"description":file,"paths":[path]}, "acceptance":"done"}));
        }
        let source = string(&f.spawn(0, &root, "worker", "auth", &["--role", "source"])["data"]["node_id"]);
        let other = f.spawn(0, &root, "worker", "auth2", &[]);
        assert!(other["warnings"].is_null());
        let other = string(&other["data"]["node_id"]);
        let next_id: i64 = f.db().query_row("SELECT next_val FROM id_counters WHERE kind = 'node'", [], |row| row.get(0)).unwrap();
        f.write("future", json!({"goal":"future", "scope":"", "acceptance":"done", "differ_from":[format!("n{next_id}")]}));
        assert_eq!(f.spawn(4, &root, "worker", "future", &[])["error"]["code"], "NOT_FOUND");
        f.write("self", json!({"goal":"self", "scope":"", "acceptance":"done", "differ_from":[other]}));
        let init = f.run(3, &["init", "--goal", "new", "--new-run", "--contract", "self"]);
        assert_eq!(init["error"]["code"], "INVALID_DIFFER_FROM");
        let amend_self = f.run(3, &["amend", &other, "--contract", "self", "--by", "parent"]);
        assert_eq!(amend_self["error"]["code"], "INVALID_DIFFER_FROM");
        let amend = |file| f.run(0, &["amend", &other, "--contract", file, "--by", "parent"]);
        assert!(amend("auth2")["warnings"].is_null());
        assert_eq!(amend("login")["warnings"][0]["code"], "PATH_OVERLAP");
        assert_eq!(f.spawn(0, &root, "worker", "login", &[])["warnings"][0]["code"], "PATH_OVERLAP");
        f.write("review", json!({"goal":"review", "scope":"review", "acceptance":"done", "differ_from":[source]}));
        let review = f.spawn(0, &root, "worker", "review", &["--role", "review"]);
        assert_eq!(review["warnings"][0]["code"], "DIFFER_FROM");
        f.run(0, &["resume", &source, "--model", "actual"]);
        let resumed = f.run(0, &["resume", &string(&review["data"]["node_id"]), "--model", "ACTUAL"]);
        assert_eq!(resumed["warnings"][0]["code"], "DIFFER_FROM");
        let amend_root = ["amend", &root, "--contract", "login", "--by", "human", "--as", &root];
        assert!(f.run(0, &amend_root)["warnings"].is_null());
    }

    #[test]
    fn readiness_and_run_scoped_bounded_resume() {
        let f = Fixture::new();
        let a = f.root(&["--contract", "contract"]);
        let b = f.root(&["--new-run"]);
        let one = f.worker(&a, &[]);
        let spawn = f.spawn(0, &a, "worker", "contract", &["--after", &one]);
        assert!(spawn.get("next_actions").is_none());
        let two = string(&spawn["data"]["node_id"]);
        let leaf = f.worker(&one, &["--after", &two, "--after", &a]);
        let next = f.run(0, &["next", &a, "--explain"]);
        assert_eq!(row(&next["data"]["ready"], &one)["pending_confirmation"], true);
        assert_eq!(row(&next["next_actions"], &one)["kind"], "confirm_or_dispatch");
        let blocked = row(&next["data"]["blocked_nodes"], &leaf);
        assert_eq!(blocked["reasons"], json!(["dep_not_done"]));
        assert_eq!(row(&blocked["blocking_chain"], &one)["status"], "pending");
        assert_eq!(row(&blocked["blocking_chain"], &a)["status"], "running");
        f.run(3, &["resume", &two]);
        f.report(0, &a, "blocked");
        f.ask("hard", &a, true);
        f.ask("soft", &a, false);
        let blocked = &f.run(0, &["resume", &a])["data"];
        assert_eq!(blocked["node"]["status"], "blocked");
        assert_eq!(blocked["open_asks"].as_array().unwrap().len(), 2);
        let db = f.db();
        db.execute("UPDATE asks SET status = 'answered' WHERE id = 'hard'", []).unwrap();
        let next = f.run(0, &["next"]);
        let ready = row(&next["data"]["ready"], &a);
        assert_eq!(ready["pending_confirmation"], false);
        assert_eq!(ready["relay_required"], false);
        let action = row(&next["next_actions"], &a);
        assert_eq!(action["kind"], "resume_unblocked");
        assert!(string(&action["command"]).contains(&format!("vlv resume {a}")));
        assert_eq!(f.run(0, &["resume", &a])["data"]["node"]["status"], "running");
        for (node, summary) in [(&a, "local"), (&b, "foreign")] {
            db.execute("INSERT INTO decisions (id, run_id, node_id, summary, scope, created_at)
                SELECT id, run_id, id, ?2, 'global', created_at FROM nodes WHERE id = ?1", params![node, summary]).unwrap();
        }
        for i in 0..14 {
            let (node, scope) = match i { 12 => (&a, "Auth"), 13 => (&b, "global"), _ => (&a, "Auth components") };
            db.execute("INSERT INTO notes (id, run_id, author_node_id, scope, content, created_at)
                SELECT ?1, run_id, id, ?3, ?1, ?4 FROM nodes WHERE id = ?2", params![format!("note-{i:02}"), node, scope, format!("2026-01-01T00:00:{i:02}Z")]).unwrap();
        }
        db.execute("UPDATE notes SET supersedes_note_id = 'note-10' WHERE id = 'note-11'", []).unwrap();
        for n in 0..6 {
            f.run(0, &["event", &a, "progress", "--data", &n.to_string()]);
        }
        let data = &f.run(0, &["resume", &a])["data"];
        assert_eq!(data["recent_decisions"].as_array().unwrap().len(), 1);
        assert_eq!(data["recent_decisions"][0]["summary"], "local");
        assert_eq!(data["notes"].as_array().unwrap().len(), 10);
        assert_eq!(data["notes"][0]["content"], "note-11");
        assert!(data["notes"].as_array().unwrap().iter().all(|note| note["id"] != "note-10"));
        assert_eq!(data["omitted_notes"], 1);
        assert_eq!(data["recent_events"].as_array().unwrap().len(), 5);
        assert_eq!(data["direct_children"].as_array().unwrap().len(), 2);
        assert_eq!(data["descendant_counts"]["pending"], 1);
        assert_eq!(f.run(0, &["resume", &a, "--notes-limit", "1"])["data"]["recent_events"], data["recent_events"]);
        f.report(0, &a, "failed");
        let action = &f.run(0, &["resume", &a])["next_actions"][0];
        assert_eq!(action["kind"], "retry");
        assert_eq!(action["target_thread_id"], a);
        assert!(string(&action["command"]).starts_with(&format!("vlv retry {a} --state ")));
    }

    #[test]
    fn retry_history_and_wake_relay() {
        let f = Fixture::new();
        let root = f.root(&[]);
        let relay = string(&f.spawn(0, &root, "thread", "contract", &[])["data"]["node_id"]);
        let parent = f.worker(&relay, &[]);
        let upstream = f.worker(&root, &[]);
        let downstream = f.worker(&parent, &["--after", &upstream, "--as", &relay]);
        f.worker(&parent, &["--after", &upstream, "--as", &relay]);
        let db = f.db();
        db.execute("INSERT INTO waiters VALUES (?1, 'active', ?2, 'now')", params![root, i64::MAX]).unwrap();
        f.run(0, &["resume", &upstream, "--handle", "h-original", "--model", "model-original"]);
        f.lease(&upstream);
        assert_eq!(row(&f.report(0, &upstream, "failed")["data"]["wake"], &root)["action"], "none");
        assert_eq!(f.status("leases", &upstream), "released");
        let assert_read_only_resume = || {
            let before = &f.run(0, &["resume", &upstream])["data"];
            let after = &f.run(0, &["resume", &upstream, "--handle", "h-dup", "--model", "model-dup"])["data"];
            assert_eq!(after["node"], before["node"]);
            assert_eq!(after["recent_events"], before["recent_events"]);
        };
        assert_read_only_resume();
        f.run(0, &["retry", &upstream, "--reason", "try again"]);
        f.run(3, &["resume", &downstream]);
        f.run(0, &["resume", &upstream]);
        let done = f.report(0, &upstream, "done");
        assert_eq!(row(&done["data"]["wake"], &relay)["action"], "wake");
        assert_eq!(row(&done["next_actions"], &relay)["kind"], "wake");
        assert_read_only_resume();
        f.run(0, &["resume", &downstream]);
        let mut query = db.prepare("SELECT data_json FROM events WHERE node_id=?1 AND event_type='node_reported' ORDER BY seq").unwrap();
        let rows = query.query_map([&upstream], |r| r.get::<_, String>(0)).unwrap();
        let reports: Vec<Value> = rows.map(|row| serde_json::from_str(&row.unwrap()).unwrap()).collect();
        let mut done = report_payload("done");
        done["unblocked_dispatch_targets"] = json!([relay]);
        assert_eq!(reports, [report_payload("failed"), done]);
    }

    #[test]
    fn pick_requires_selection_and_cannot_change_after_completion() {
        let f = Fixture::new();
        let root = f.root(&[]);
        let container = f.worker(&root, &["--gather", "pick:2"]);
        let downstream = f.worker(&root, &["--after", &container]);
        f.run(0, &["resume", &container]);
        f.report(3, &container, "done");
        let cancelled = f.worker(&container, &[]);
        f.run(0, &["cancel", &cancelled]);
        f.report(3, &container, "done");
        f.run(3, &["resume", &downstream]);
        let first = f.worker(&container, &[]);
        let second = f.worker(&container, &[]);
        for child in [&first, &second] {
            f.run(0, &["resume", child]);
            f.report(0, child, "done");
        }
        for _ in 0..2 {
            f.run(0, &["pick", &container, &first]);
        }
        f.report(0, &container, "done");
        f.run(3, &["pick", &container, &second]);
    }

    #[test]
    fn locate_orders_workspace_and_events_and_filters_terminal_nodes() {
        let f = Fixture::new();
        let shallow = f.root(&[]);
        let dir = f.0.path().join("deep/nested");
        fs::create_dir_all(&dir).unwrap();
        let deep = f.root(&["--workspace", "deep"]);
        let child = f.worker(&deep, &[]);
        f.run(0, &["bind", &child, "--handle", "thread-child", "--as", &deep]);
        let locate = |extra: &[&str]| f.run_at(0, "../../state", &dir, &[&["locate"][..], extra].concat());
        assert_eq!(locate(&[])["data"]["candidates"][0]["node_id"], child);
        for node in [&deep, &shallow] {
            f.run(0, &["event", node, "progress"]);
        }
        assert_eq!(locate(&["--limit", "1"])["data"]["candidates"][0]["node_id"], deep);
        f.run(0, &["resume", &child]);
        f.report(0, &child, "done");
        assert_eq!(locate(&["--handle", "thread-child"])["data"]["candidates"], json!([]));
        assert_eq!(locate(&["--handle", "thread-child", "--all"])["data"]["candidates"][0]["node_id"], child);
    }

    #[cfg(unix)]
    #[test]
    fn shell_commands_keep_relative_symlink_and_space_semantics() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let base = f.0.path();
        fs::create_dir_all(base.join("real/inside")).unwrap();
        fs::create_dir(base.join("elsewhere")).unwrap();
        symlink(base.join("real/inside"), base.join("elsewhere/link")).unwrap();
        let init = f.run_at(0, "real/state with spaces", base, &["init", "--goal", "root"]);
        let root = string(&init["data"]["root_node_id"]);
        let cwd = base.join("elsewhere");
        let alias = "link/../state with spaces";
        let spawn = ["spawn", &root, "--kind", "worker", "--contract", "../contract"];
        let brief = string(&f.run_at(0, alias, &cwd, &spawn)["data"]["brief"]);
        let result = f.run_at(0, alias, &cwd, &["next"]);
        let command = string(&result["next_actions"][0]["command"]);
        assert!(brief.contains(&command));
        let command = command.replacen("vlv ", "\"$0\" ", 1);
        let output = Command::new("sh").args(["-c", &command, env!("CARGO_BIN_EXE_vlv")])
            .current_dir(base).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["node"]["status"], "running");
    }

    #[test]
    fn stdin_json_and_inline_report_shortcuts() {
        use std::io::Write;
        use std::process::Stdio;

        let f = Fixture::new();
        let root = f.root(&[]);
        let run_stdin = |args: &[&str], payload: &[u8]| -> Value {
            let mut child = Command::new(env!("CARGO_BIN_EXE_vlv"))
                .current_dir(f.0.path())
                .env_remove("VLV_STATE")
                .env_remove("VLV_ACTOR")
                .arg("--state")
                .arg(f.0.path().join("state"))
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.as_mut().unwrap().write_all(payload).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(value["ok"], true, "{value}");
            value
        };

        let spawned = run_stdin(
            &["spawn", &root, "--kind", "worker", "--contract", "-", "--as", &root],
            br#"{"goal":"from stdin","scope":"src","acceptance":"pass"}"#,
        );
        let worker = string(&spawned["data"]["node_id"]);
        f.run(0, &["resume", &worker]);

        f.run(2, &["report", &worker, "--as", &worker]);
        f.run(2, &["report", &worker, "--status", "blocked", "--as", &worker]);
        f.run(2, &["report", &worker, "--status", "blocked", "--summary", "   ", "--as", &worker]);
        f.run(2, &["report", &worker, "--file", "done", "--status", "done", "--summary", "x", "--as", &worker]);

        let blocked = f.run(0, &[
            "report", &worker, "--status", "blocked", "--summary", "waiting on ask_1", "--as", &worker,
        ]);
        assert_eq!(blocked["data"]["status"], "blocked");
        assert_eq!(f.status("nodes", &worker), "blocked");
        f.run(0, &["resume", &worker]);

        let done = run_stdin(
            &["report", &worker, "--file", "-", "--as", &worker],
            br#"{"status":"done","summary":"completed via stdin","outputs":["a.rs"]}"#,
        );
        assert_eq!(done["data"]["status"], "done");
        assert_eq!(f.status("nodes", &worker), "done");
    }
}
