#[rustfmt::skip]
mod cli_tests {
    use std::{fs, process::{Command, Output, Stdio}};

    use rusqlite::{params, Connection, TransactionBehavior};
    use serde_json::{json, Value};
    use tempfile::{tempdir, TempDir};

    struct Fixture(TempDir);

    impl Fixture {
        fn new() -> Self {
            let f = Self(tempdir().unwrap());
            f.write("contract", json!({"goal":"task", "scope":"Auth", "acceptance":"done"}));
            for status in ["done", "failed", "blocked"] {
                f.write(status, report_payload(status));
            }
            f
        }

        fn write(&self, name: &str, value: Value) {
            fs::write(self.0.path().join(name), value.to_string()).unwrap();
        }

        fn command(&self, args: &[&str]) -> Command {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_vlv"));
            cmd.current_dir(self.0.path()).env_remove("VLV_STATE").env_remove("VLV_ACTOR")
                .arg("--state").arg(self.0.path().join("state")).args(args);
            cmd
        }

        fn run(&self, code: i32, args: &[&str]) -> Value {
            decode(code, self.command(args).output().unwrap())
        }

        fn db(&self) -> Connection {
            Connection::open(self.0.path().join("state/villv.db")).unwrap()
        }

        fn root(&self, extra: &[&str]) -> String {
            let args = [&["init", "--goal", "root"][..], extra].concat();
            self.run(0, &args)["data"]["root_node_id"].as_str().unwrap().to_owned()
        }

        fn spawn_args<'a>(parent: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
            [&["spawn", parent, "--kind", "worker", "--contract", "contract"][..], extra].concat()
        }

        fn spawn(&self, parent: &str, extra: &[&str]) -> String {
            self.run(0, &Self::spawn_args(parent, extra))["data"]["node_id"].as_str().unwrap().to_owned()
        }

        fn resume(&self, node: &str) -> Value {
            self.run(0, &["resume", node])["data"].clone()
        }

        fn report(&self, node: &str, status: &str) {
            self.run(0, &["report", node, "--file", status, "--as", node]);
        }

        fn race(&self, commands: impl IntoIterator<Item = Command>, rejected: Option<&str>) -> usize {
            let mut conn = self.db();
            // Hold the write slot until all subprocesses have started.
            let gate = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            let children: Vec<_> = commands.into_iter().map(|mut cmd| {
                cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
            }).collect();
            gate.commit().unwrap();
            children.into_iter().map(|child| {
                let output = child.wait_with_output().unwrap();
                let code = output.status.code().unwrap();
                match code {
                    0 => { decode(0, output); 1 }
                    3 => { assert_eq!(decode(3, output)["error"]["code"].as_str(), rejected); 0 }
                    _ => panic!("unexpected exit {code}: {output:?}"),
                }
            }).sum()
        }
    }

    fn decode(code: i32, output: Output) -> Value {
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"));
        assert_eq!(value["vlv_schema"], "vlv/v0.1");
        assert_eq!(value["ok"], code == 0, "{value}");
        value
    }

    fn report_payload(status: &str) -> Value {
        json!({"status":status, "summary":format!("{status} attempt"), "outputs":[status],
            "score":7, "escalations":["issue"], "followups":["next"]})
    }

    fn row<'a>(items: &'a Value, node: &str) -> &'a Value {
        items.as_array().unwrap().iter().find(|item| item["node_id"] == node)
            .unwrap_or_else(|| panic!("{node} missing from {items}"))
    }

    #[test]
    fn concurrent_spawns_respect_child_budget() {
        let f = Fixture::new();
        f.write("budget", json!({"goal":"root", "scope":"Auth", "acceptance":"done", "budget":{"max_children":5}}));
        let root = f.root(&["--contract", "budget"]);
        let args = Fixture::spawn_args(&root, &[]);
        assert_eq!(f.race((0..10).map(|_| f.command(&args)), Some("BUDGET_EXCEEDED")), 5);
        let count: i64 = f.db().query_row("SELECT COUNT(*) FROM nodes WHERE parent_id = ?1",
            [&root], |r| r.get(0)).unwrap();
        assert_eq!(count, 5);
    }

    #[test]
    fn concurrent_resumes_claim_all_ready_siblings() {
        let f = Fixture::new();
        let root = f.root(&[]);
        let nodes: Vec<_> = (0..8).map(|_| f.spawn(&root, &[])).collect();
        assert_eq!(f.race(nodes.iter().map(|node| f.command(&["resume", node])), None), 8);
        let conn = f.db();
        for node in nodes {
            let status: String = conn.query_row("SELECT status FROM nodes WHERE id = ?1",
                [&node], |r| r.get(0)).unwrap();
            assert_eq!(status, "running", "{node}");
        }
    }

    #[test]
    fn concurrent_leases_respect_resource_capacity() {
        let f = Fixture::new();
        let root = f.root(&[]);
        let nodes: Vec<_> = (0..8).map(|_| {
            let node = f.spawn(&root, &[]);
            f.resume(&node);
            node
        }).collect();
        let commands = nodes.iter().map(|node| f.command(&["lease", node, "gpu", "--capacity", "2"]));
        assert_eq!(f.race(commands, Some("RESOURCE_EXHAUSTED")), 2);
        let count: i64 = f.db().query_row("SELECT COUNT(*) FROM leases WHERE resource = 'gpu' AND status = 'active'",
            [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn abandoned_spawn_remains_unconfirmed_and_cancel_frees_round_budget() {
        let f = Fixture::new();
        f.write("budget", json!({"goal":"root", "scope":"Auth", "acceptance":"done", "budget":{"max_rounds":{"loop":1}}}));
        let root = f.root(&["--contract", "budget"]);
        let round = ["--round", "loop"];
        let abandoned = f.spawn(&root, &round);
        let parent = f.resume(&root);
        let child = row(&parent["direct_children"], &abandoned);
        assert_eq!(child["unconfirmed"], true);
        assert_eq!(child["status"], "pending");
        let next = f.run(0, &["next", &root]);
        let ready = row(&next["data"]["ready"], &abandoned);
        assert_eq!(ready["pending_confirmation"], true);
        assert_eq!(ready["has_handle"], false);
        assert_eq!(f.run(3, &Fixture::spawn_args(&root, &round))["error"]["code"], "BUDGET_EXCEEDED");
        f.run(0, &["cancel", &abandoned, "--as", &root]);
        let replacement = f.spawn(&root, &round);
        assert_ne!(replacement, abandoned);
        let resumed = f.resume(&replacement);
        assert_eq!(resumed["node"]["status"], "running");
        assert_eq!(resumed["node"]["round_index"], 1);
    }

    #[test]
    fn locate_recovers_deepest_recent_node_and_resume_restores_bounded_context() {
        let f = Fixture::new();
        let cwd = f.0.path().join("deep/nested");
        fs::create_dir_all(&cwd).unwrap();
        let shallow = f.root(&[]);
        let deep = f.root(&["--workspace", "deep"]);
        let child = f.spawn(&deep, &[]);
        f.run(0, &["resume", &child, "--handle", "recover-me"]);
        for n in 0..3 {
            f.run(0, &["note", "add", &child, "--content", &format!("memory {n}")]);
        }
        for n in 0..6 {
            f.run(0, &["event", &child, "progress", "--data", &n.to_string()]);
        }
        f.run(0, &["event", &shallow, "progress"]);
        let result = decode(0, f.command(&["locate", "--limit", "3"]).current_dir(&cwd).output().unwrap());
        let ids: Vec<_> = result["data"]["candidates"].as_array().unwrap().iter()
            .map(|candidate| candidate["node_id"].as_str().unwrap()).collect();
        assert_eq!(ids, [child.as_str(), deep.as_str(), shallow.as_str()]);
        let recovered = f.run(0, &["resume", ids[0], "--notes-limit", "2"]);
        let data = &recovered["data"];
        assert_eq!(data["node"]["id"], child);
        assert_eq!(data["node"]["handle"], "recover-me");
        assert_eq!(data["node"]["contract"]["goal"], "task");
        let events: Vec<_> = data["recent_events"].as_array().unwrap().iter().map(|event| event["data"].clone()).collect();
        assert_eq!(events, [json!(5), json!(4), json!(3), json!(2), json!(1)]);
        assert_eq!(data["notes"].as_array().unwrap().len(), 2);
        assert_eq!(data["notes"][0]["content"], "memory 2");
        assert_eq!(data["notes"][1]["content"], "memory 1");
        assert_eq!(data["omitted_notes"], 1);
    }

    #[test]
    fn answer_resumes_blocked_worker_without_rewriting_dependencies() {
        let f = Fixture::new();
        let root = f.root(&[]);
        let worker = f.spawn(&root, &[]);
        f.resume(&worker);
        let downstream = f.spawn(&root, &["--after", &worker]);
        let ask = f.run(0, &["ask", &worker, "--question", "Proceed?", "--as", &worker]);
        f.report(&worker, "blocked");
        let next = f.run(0, &["next", &root, "--explain"]);
        let blocked = row(&next["data"]["blocked_nodes"], &downstream);
        assert_eq!(blocked["reasons"], json!(["dep_not_done"]));
        assert_eq!(row(&blocked["blocking_chain"], &worker)["status"], "blocked");
        let answer = f.run(0, &["answer", ask["data"]["ask_id"].as_str().unwrap(), "--text", "Proceed"]);
        assert_eq!(row(&answer["next_actions"], &worker)["kind"], "resume_unblocked");
        let next = f.run(0, &["next", &root, "--explain"]);
        assert_eq!(row(&next["data"]["ready"], &worker)["ready_reason"], "unblocked_resume");
        assert_eq!(row(&next["data"]["blocked_nodes"], &downstream)["reasons"], json!(["dep_not_done"]));
        let resumed = f.resume(&worker);
        assert_eq!(resumed["node"]["id"], worker);
        assert_eq!(resumed["node"]["status"], "running");
        f.report(&worker, "done");
        assert_eq!(f.resume(&downstream)["node"]["status"], "running");
    }

    #[test]
    fn retry_keeps_worker_id_dependencies_and_report_history() {
        let f = Fixture::new();
        let root = f.root(&[]);
        let worker = f.spawn(&root, &[]);
        let downstream = f.spawn(&root, &["--after", &worker]);
        f.resume(&worker);
        f.report(&worker, "failed");
        let retry = f.run(0, &["retry", &worker, "--reason", "transient failure", "--as", &root]);
        assert_eq!(retry["data"]["node_id"], worker);
        assert_eq!(retry["data"]["status"], "pending");
        let resumed = f.resume(&worker);
        assert_eq!(resumed["node"]["id"], worker);
        assert_eq!(resumed["node"]["status"], "running");
        f.run(3, &["resume", &downstream]);
        f.report(&worker, "done");
        assert_eq!(f.resume(&downstream)["node"]["status"], "running");
        let conn = f.db();
        let mut query = conn.prepare("SELECT data_json FROM events WHERE node_id = ?1 AND event_type = 'node_reported' ORDER BY seq").unwrap();
        let reports: Vec<Value> = query.query_map(params![worker], |r| r.get::<_, String>(0)).unwrap()
            .map(|entry| serde_json::from_str(&entry.unwrap()).unwrap()).collect();
        let mut done = report_payload("done");
        done["unblocked_dispatch_targets"] = json!([root]);
        assert_eq!(reports, [report_payload("failed"), done]);
    }
}
