#[rustfmt::skip]
mod cli_tests {
    use std::{fs, process::{Command, Output}};

    use rusqlite::{params, Connection};
    use serde_json::{json, Value};
    use tempfile::{tempdir, TempDir};

    struct Fixture(TempDir);

    impl Fixture {
        fn new() -> Self {
            let f = Self(tempdir().unwrap());
            f.write("contract", json!({"goal":"task", "scope":"Auth", "acceptance":"done"}));
            f.write("done", json!({"status":"done", "summary":"finished"}));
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
            response(code, self.command(args).output().unwrap())
        }

        fn human(&self, args: &[&str]) -> String {
            let output = self.command(args).arg("--human").output().unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        fn db(&self) -> Connection {
            Connection::open(self.0.path().join("state/villv.db")).unwrap()
        }

        fn init(&self, extra: &[&str]) -> Value {
            self.run(0, &[&["init", "--goal", "root"][..], extra].concat())["data"].clone()
        }

        fn spawn(&self, parent: &str, kind: &str, extra: &[&str]) -> String {
            let args = [&["spawn", parent, "--kind", kind, "--contract", "contract"][..], extra].concat();
            id(&self.run(0, &args)["data"]["node_id"])
        }

        fn running(&self, parent: &str) -> String {
            let node = self.spawn(parent, "worker", &[]);
            self.run(0, &["resume", &node]);
            node
        }

        fn done(&self, node: &str) -> Value {
            self.run(0, &["report", node, "--file", "done", "--as", node])
        }

        fn cursor(&self) -> i64 {
            self.db().query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0)).unwrap()
        }

        fn wait(&self, node: &str, since: i64) -> Value {
            self.run(0, &["wait", node, "--since", &since.to_string(), "--timeout", "1"])["data"].clone()
        }

        fn expire(&self, holder: &str) {
            let changed = self.db().execute("UPDATE leases SET expires_at_ms = 0
                WHERE holder_node_id = ?1 AND status = 'active' AND expires_at_ms IS NOT NULL", [holder]).unwrap();
            assert_eq!(changed, 1);
        }

        fn lease_status(&self, holder: &str, resource: &str) -> String {
            self.db().query_row("SELECT status FROM leases WHERE holder_node_id = ?1 AND resource = ?2",
                params![holder, resource], |r| r.get(0)).unwrap()
        }

        fn assert_needs_verify(&self, holder: &str, resource: &str) {
            assert_eq!(self.lease_status(holder, resource), "needs_verify");
            let count: i64 = self.db().query_row("SELECT COUNT(*) FROM events
                WHERE node_id = ?1 AND event_type = 'lease_needs_verify'", [holder], |r| r.get(0)).unwrap();
            assert_eq!(count, 1);
        }
    }

    fn response(code: i32, output: Output) -> Value {
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"));
        assert_eq!(value["vlv_schema"], "vlv/v0.1");
        assert_eq!(value["ok"], code == 0, "{value}");
        value
    }

    fn id(value: &Value) -> String {
        value.as_str().unwrap_or_else(|| panic!("expected ID, got {value}")).to_owned()
    }

    fn rows(value: &Value) -> &[Value] {
        value.as_array().unwrap_or_else(|| panic!("expected array, got {value}"))
    }

    fn wake(result: &Value, node: &str) -> Value {
        rows(&result["data"]["wake"]).iter().find(|row| row["node_id"] == node).unwrap()["action"].clone()
    }

    #[cfg(unix)]
    #[test]
    fn ask_wakes_only_nearest_thread_and_runs_notify_hook() {
        let f = Fixture::new();
        let hook = r#"printf '%s\n' "$VLV_ASK_ID" "$VLV_NODE_ID" "$VLV_RUN_ID" "$VLV_QUESTION" "$VLV_STATE" > notify-marker"#;
        let init = f.init(&["--notify", hook]);
        let root = id(&init["root_node_id"]);
        let thread = f.spawn(&root, "thread", &[]);
        let worker = f.running(&thread);
        let leaf = f.running(&worker);
        let since = f.cursor();
        let ask = f.run(0, &["ask", &leaf, "--question", "Proceed with auth?", "--option", "yes",
            "--option", "no", "--context-ref", "auth.md", "--as", &leaf]);
        assert_eq!(rows(&ask["data"]["wake"]).len(), 1);
        assert_eq!(wake(&ask, &thread), "wake");
        assert_eq!(ask["data"]["notify_triggered"], true);
        let root_page = f.wait(&root, since);
        assert_eq!(root_page["reason"], "open_asks_and_events");
        assert_eq!(rows(&root_page["events"]).len(), 1);
        assert_eq!(root_page["events"][0]["event_type"], "ask_created");
        assert_eq!(rows(&root_page["inbox"]).len(), 1);
        let marker = fs::read_to_string(f.0.path().join("notify-marker")).unwrap();
        let state = f.0.path().join("state");
        assert_eq!(marker.lines().collect::<Vec<_>>(), [
            id(&ask["data"]["ask_id"]).as_str(), leaf.as_str(), id(&init["run_id"]).as_str(),
            "Proceed with auth?", state.to_str().unwrap(),
        ]);
    }

    #[cfg(unix)]
    #[test]
    fn failing_notify_hook_leaves_stdout_as_one_json_object() {
        let f = Fixture::new();
        let root = id(&f.init(&["--notify", "echo 'noisy hook stdout'; exit 1"])["root_node_id"]);
        let ask = f.run(0, &["ask", &root, "--question", "Proceed?"]);
        assert!(rows(&ask["warnings"]).iter().any(|w| w["code"] == "NOTIFY_HOOK_FAILED"));
    }

    #[test]
    fn answers_close_asks_and_route_decisions_by_scope() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let thread = f.spawn(&root, "thread", &[]);
        let parent = f.running(&thread);
        let node = f.running(&parent);
        for (scope, actor, owner) in [
            ("self", None, None),
            ("parent_contract", Some(thread.as_str()), Some(parent.as_str())),
            ("global", None, Some(root.as_str())),
        ] {
            let ask = f.run(0, &["ask", &node, "--question", "Proceed?", "--option", "yes", "--non-blocking"]);
            let ask_id = id(&ask["data"]["ask_id"]);
            let args = ["answer", &ask_id, "--text", "Proceed", "--option", "yes",
                "--artifact", "auth.md", "--rationale", "approved", "--scope", scope];
            assert_eq!(f.run(3, &[&args[..], &["--as", &node]].concat())["error"]["code"], "GUARDRAIL_VIOLATION");
            let answer = if let Some(actor) = actor {
                f.run(0, &[&args[..], &["--as", actor]].concat())
            } else {
                f.run(0, &args)
            };
            assert_eq!(answer["data"]["scope"], scope);
            assert_eq!(answer["data"]["affected_owner"]["node_id"].as_str(), owner);
            if actor.is_none() {
                assert_eq!(wake(&answer, &thread), "wake");
            }
            if let Some(owner) = owner {
                assert_eq!(wake(&answer, owner), "wake");
            }
            f.run(5, &args);
            let committed: (String, String, String, Option<String>, i64) = f.db().query_row(
                "SELECT a.status, d.id, d.scope, d.affected_owner_node_id,
                    (SELECT COUNT(*) FROM decisions WHERE ask_id = a.id)
                 FROM asks a JOIN decisions d ON d.id = a.decision_id AND d.ask_id = a.id WHERE a.id = ?1",
                [&ask_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap();
            assert_eq!(committed, ("answered".into(), id(&answer["data"]["decision_id"]),
                scope.into(), owner.map(str::to_owned), 1));
        }
        let decision = f.run(0, &["decide", &node, "--summary", "Release", "--scope", "global", "--as", &node]);
        assert_eq!(decision["data"]["scope"], "global");
        assert_eq!(decision["data"]["affected_owner"]["node_id"], root);
        assert_eq!(wake(&decision, &root), "wake");
        let stored: (String, String) = f.db().query_row(
            "SELECT scope, affected_owner_node_id FROM decisions WHERE id = ?1",
            [id(&decision["data"]["decision_id"])], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(stored, ("global".into(), root));
    }

    #[test]
    fn superseded_notes_are_hidden_and_resume_counts_omissions() {
        let f = Fixture::new();
        let root = id(&f.init(&["--contract", "contract"])["root_node_id"]);
        for n in 0..10 {
            f.run(0, &["note", "add", &root, "--content", &format!("tip {n}"), "--scope", "Auth"]);
        }
        let old = f.run(0, &["note", "add", &root, "--content", "obsolete", "--scope", "Auth"]);
        let old = id(&old["data"]["note_id"]);
        let new = f.run(0, &["note", "add", &root, "--content", "current", "--scope", "Auth", "--supersedes", &old]);
        assert_eq!(new["data"]["supersedes_note_id"], old);
        let list = ["note", "list", "--node", &root, "--scope", "Auth"];
        let current = f.run(0, &list);
        let history = f.run(0, &[&list[..], &["--include-superseded"]].concat());
        assert_eq!(current["data"]["total_matching"], 11);
        assert!(rows(&current["data"]["notes"]).iter().all(|n| n["id"] != old));
        assert_eq!(history["data"]["total_matching"], 12);
        assert!(rows(&history["data"]["notes"]).iter().any(|n| n["id"] == old));
        let resume = f.run(0, &["resume", &root]);
        let notes = rows(&resume["data"]["notes"]);
        assert_eq!(notes.len(), 10);
        assert_eq!(notes[0]["id"], new["data"]["note_id"]);
        assert!(notes.iter().all(|n| n["id"] != old));
        assert_eq!(resume["data"]["omitted_notes"], 1);
    }

    #[test]
    fn lease_capacity_is_inherited_and_explicit_mismatch_conflicts() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let (first, second, third) = (f.running(&root), f.running(&root), f.running(&root));
        assert_eq!(f.run(2, &["lease", &first, "gpu", "--ttl", "0"])["error"]["code"], "USAGE_ERROR");
        f.run(0, &["lease", &first, "gpu", "--capacity", "2"]);
        assert_eq!(f.run(0, &["lease", &second, "gpu"])["data"]["capacity"], 2);
        assert_eq!(f.run(5, &["lease", &third, "gpu", "--capacity", "5"])["error"]["code"], "CONFLICT");
    }

    #[test]
    fn rejected_lease_and_holder_release_commit_expiration() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let (holder, other) = (f.running(&root), f.running(&root));
        f.run(0, &["lease", &holder, "gpu", "--ttl", "60"]);
        f.expire(&holder);
        assert_eq!(f.run(3, &["lease", &other, "gpu"])["error"]["code"], "RESOURCE_EXHAUSTED");
        f.assert_needs_verify(&holder, "gpu");
        let tree = f.run(0, &["tree", "--node", &holder]);
        let leases = rows(&tree["data"]["tree"][0]["active_leases"]);
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0]["resource"], "gpu");
        assert_eq!(leases[0]["status"], "needs_verify");

        f.run(0, &["lease", &other, "sensor", "--ttl", "60"]);
        f.expire(&other);
        assert_eq!(f.run(3, &["release", &other, "sensor", "--as", &other])["error"]["code"], "GUARDRAIL_VIOLATION");
        f.assert_needs_verify(&other, "sensor");
        let release = f.run(0, &["release", &other, "sensor", "--as", &root]);
        assert_eq!(release["data"]["reclaimed_needs_verify"], true);
        assert_eq!(f.lease_status(&other, "sensor"), "released");
    }

    #[test]
    fn unauthorized_release_does_not_commit_expiration() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let (holder, sibling) = (f.running(&root), f.running(&root));
        f.run(0, &["lease", &holder, "gpu", "--ttl", "60"]);
        f.expire(&holder);
        let since = f.cursor();
        for (actor, code, error) in [(sibling.as_str(), 3, "GUARDRAIL_VIOLATION"), ("n999", 4, "NOT_FOUND")] {
            assert_eq!(f.run(code, &["release", &holder, "gpu", "--as", actor])["error"]["code"], error);
            assert_eq!(f.lease_status(&holder, "gpu"), "active");
            assert_eq!(f.cursor(), since);
        }
        f.run(4, &["release", &sibling, "gpu"]);
        f.assert_needs_verify(&holder, "gpu");
    }

    #[test]
    fn done_preserves_expired_leases_regardless_of_prior_polling() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let contender = f.running(&root);
        for (resource, poll) in [("gpu", false), ("sensor", true)] {
            let holder = f.running(&root);
            f.run(0, &["lease", &holder, resource, "--ttl", "60"]);
            let since = f.cursor();
            f.expire(&holder);
            if poll {
                assert_eq!(f.wait(&holder, since)["events"][0]["event_type"], "lease_needs_verify");
            }
            f.done(&holder);
            f.assert_needs_verify(&holder, resource);
            assert_eq!(f.run(3, &["lease", &contender, resource])["error"]["code"], "RESOURCE_EXHAUSTED");
        }
        let holder = f.running(&root);
        f.run(0, &["lease", &holder, "unexpired", "--ttl", "3600"]);
        f.done(&holder);
        assert_eq!(f.lease_status(&holder, "unexpired"), "released");
        f.run(0, &["lease", &contender, "unexpired"]);
    }

    #[test]
    fn wait_ignores_unrelated_and_non_relay_events_and_keeps_committed_unlock() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let thread = f.spawn(&root, "thread", &[]);
        let worker = f.running(&thread);
        let upstream = f.running(&root);
        let unrelated = f.running(&root);
        let since = f.cursor();
        let unrelated_report = f.done(&unrelated);
        f.spawn(&thread, "worker", &[]);
        let downstream = f.spawn(&worker, "worker", &["--after", &upstream]);
        let timeout = f.wait(&thread, since);
        assert_eq!(timeout["timed_out"], true);
        assert_eq!(timeout["events"], json!([]));
        assert!(timeout["next_cursor"].as_i64().unwrap() >= unrelated_report["data"]["event_seq"].as_i64().unwrap());
        let relay = f.spawn(&worker, "worker", &[]);
        let events = f.wait(&thread, timeout["next_cursor"].as_i64().unwrap());
        assert_eq!(events["timed_out"], false);
        assert_eq!(rows(&events["events"]).len(), 1);
        assert_eq!(events["events"][0]["node_id"], relay);
        assert_eq!(events["events"][0]["event_type"], "node_spawned");

        let since = f.cursor();
        let done = f.done(&upstream);
        f.run(0, &["resume", &downstream]);
        let page = f.wait(&thread, since);
        assert_eq!(rows(&page["events"]).len(), 1);
        assert_eq!(page["events"][0]["node_id"], upstream);
        assert_eq!(page["events"][0]["event_type"], "node_reported");
        assert_eq!(page["events"][0]["seq"], done["data"]["event_seq"]);
    }

    #[test]
    fn wait_drains_ancestor_cancellation_before_returning_terminal() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let thread = f.spawn(&root, "thread", &[]);
        f.run(0, &["cancel", &root]);
        let page = f.wait(&thread, 0);
        assert_eq!(rows(&page["events"]).len(), 1);
        let event = &page["events"][0];
        assert_eq!(event["event_type"], "node_cancelled");
        assert_eq!(event["node_id"], root);
        assert!(rows(&event["data"]["cancelled_nodes"]).contains(&json!(thread)));
        let drained = f.wait(&thread, page["next_cursor"].as_i64().unwrap());
        assert_eq!(drained["reason"], "terminal");
        assert_eq!(drained["events"], json!([]));
    }

    #[test]
    fn open_ask_does_not_starve_paginated_events() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let child = f.running(&root);
        f.run(0, &["ask", &child, "--question", "Proceed?"]);
        let mut expected = vec![f.cursor()];
        for _ in 0..64 {
            let amend = f.run(0, &["amend", &child, "--contract", "contract", "--by", "parent"]);
            expected.push(amend["data"]["event_seq"].as_i64().unwrap());
        }
        let first = f.wait(&root, 0);
        assert_eq!(first["reason"], "open_asks_and_events");
        assert_eq!(rows(&first["inbox"]).len(), 1);
        assert_eq!(rows(&first["events"]).len(), 50);
        assert_eq!(first["has_more"], true);
        let second = f.wait(&root, first["next_cursor"].as_i64().unwrap());
        assert_eq!(rows(&second["inbox"]).len(), 1);
        assert_eq!(rows(&second["events"]).len(), 15);
        assert_eq!(second["has_more"], false);
        let actual: Vec<_> = rows(&first["events"]).iter().chain(rows(&second["events"]))
            .map(|event| event["seq"].as_i64().unwrap()).collect();
        assert_eq!(actual, expected);
        f.run(2, &["wait", &root, "--limit", "51"]);
    }

    #[test]
    fn wait_does_not_hot_spin_on_already_seen_open_asks() {
        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let branch_a = f.running(&root);
        let branch_b = f.running(&root);
        f.run(0, &["ask", &branch_a, "--question", "First question?", "--as", &branch_a]);
        let first = f.wait(&root, 0);
        assert_eq!(first["reason"], "open_asks_and_events");
        assert_eq!(rows(&first["inbox"]).len(), 1);
        let cursor = first["next_cursor"].as_i64().unwrap();

        let idle = f.wait(&root, cursor);
        assert_eq!(idle["timed_out"], true);
        assert_eq!(idle["reason"], "timeout");
        assert_eq!(idle["events"], json!([]));
        assert_eq!(rows(&idle["inbox"]).len(), 1);

        let ask2 = f.run(0, &["ask", &branch_b, "--question", "Second question?", "--as", &branch_b]);
        let woken = f.wait(&root, cursor);
        assert_eq!(woken["timed_out"], false);
        assert_eq!(woken["reason"], "open_asks_and_events");
        assert_eq!(rows(&woken["events"]).len(), 1);
        assert_eq!(woken["events"][0]["event_type"], "ask_created");
        assert_eq!(woken["events"][0]["data"]["ask_id"], ask2["data"]["ask_id"]);
        assert_eq!(rows(&woken["inbox"]).len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn waiters_deregister_individually_on_signals_and_events() {
        use std::{process::Stdio, thread, time::{Duration, Instant}};

        let f = Fixture::new();
        let root = id(&f.init(&[])["root_node_id"]);
        let first = f.running(&root);
        let second = f.running(&root);
        let conn = f.db();
        conn.execute("INSERT INTO waiters VALUES (?1, 'expired', 0, 'old')", [&root]).unwrap();
        let count = || conn.query_row("SELECT COUNT(*) FROM waiters WHERE node_id = ?1",
            [&root], |r| r.get::<_, i64>(0)).unwrap();
        let await_count = |expected| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while count() != expected {
                assert!(Instant::now() < deadline, "expected {expected} waiters, found {}", count());
                thread::sleep(Duration::from_millis(20));
            }
        };
        let start = || f.command(&["wait", &root, "--since", &f.cursor().to_string(), "--timeout", "20"])
            .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let interrupt = |signal: &str, child: std::process::Child| {
            let status = Command::new("/bin/kill").args([signal, &child.id().to_string()]).status().unwrap();
            assert!(status.success());
            assert_eq!(response(0, child.wait_with_output().unwrap())["data"]["interrupted"], true);
        };

        let a = start();
        let b = start();
        await_count(2);
        let expired: i64 = conn.query_row("SELECT COUNT(*) FROM waiters WHERE waiter_id = 'expired'", [], |r| r.get(0)).unwrap();
        assert_eq!(expired, 0);
        interrupt("-TERM", a);
        assert_eq!(count(), 1);
        assert_eq!(wake(&f.done(&first), &root), "none");
        let page = response(0, b.wait_with_output().unwrap());
        assert_eq!(page["data"]["events"][0]["node_id"], first);
        assert_eq!(page["data"]["events"][0]["event_type"], "node_reported");
        assert_eq!(count(), 0);
        assert_eq!(wake(&f.done(&second), &root), "wake");
        let c = start();
        await_count(1);
        interrupt("-INT", c);
        assert_eq!(count(), 0);
    }

    #[test]
    fn views_render_tree_inbox_and_versioned_exports() {
        let f = Fixture::new();
        let init = f.init(&[]);
        let root = id(&init["root_node_id"]);
        let run = id(&init["run_id"]);
        let child = f.running(&root);
        f.spawn(&root, "thread", &[]);
        let ask = f.run(0, &["ask", &child, "--question", "Proceed with auth?"]);
        let ask = id(&ask["data"]["ask_id"]);
        f.write("revised", json!({"goal":"revised task", "scope":"Auth", "acceptance":"done"}));
        f.run(0, &["amend", &child, "--contract", "revised", "--by", "parent"]);
        let tree = f.run(0, &["tree", "--run", &run]);
        assert_eq!(tree["data"]["tree"][0]["id"], root);
        assert_eq!(tree["data"]["tree"][0]["children"][0]["id"], child);
        let human = f.human(&["tree", "--node", &root]);
        assert!(human.contains("├─") && human.contains("└─") && human.contains(&child), "{human}");
        let inbox = f.run(0, &["inbox", "--node", &root]);
        assert_eq!(inbox["data"]["asks"][0]["id"], ask);
        assert_eq!(inbox["data"]["asks"][0]["status"], "open");
        assert!(f.human(&["inbox", "--run", &run]).contains("Proceed with auth?"));

        let export = f.run(0, &["export", "--run", &run]);
        let versions: Vec<_> = rows(&export["data"]["contract_revisions"]).iter()
            .filter(|r| r["node_id"] == child).map(|r| (&r["version"], &r["contract"]["goal"])).collect();
        assert_eq!(versions, [(&json!(1), &json!("task")), (&json!(2), &json!("revised task"))]);
        let md_args = ["export", "--run", &run, "--format", "markdown"];
        let wrapped = f.run(0, &md_args);
        let markdown = wrapped["data"]["markdown"].as_str().unwrap();
        assert!(markdown.starts_with('#') && markdown.contains("Contract Revisions"));
        assert_eq!(f.human(&md_args), format!("{}\n", markdown.trim_end_matches('\n')));
        let written = f.run(0, &[&md_args[..], &["--out", "snapshot.md"]].concat());
        let saved = fs::read_to_string(f.0.path().join("snapshot.md")).unwrap();
        assert_eq!(saved, markdown);
        assert_eq!(written["data"]["bytes"], saved.len());
    }
}
