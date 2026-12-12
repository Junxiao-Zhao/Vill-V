use serde_json::{json, Value};
use std::process::{Command, Output};
use tempfile::TempDir;

struct Cli(TempDir);
impl Cli {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn run(&self, args: &[&str]) -> (i32, Value) {
        let out = Command::new(env!("CARGO_BIN_EXE_vlv"))
            .arg("--state")
            .arg(self.0.path())
            .args(args)
            .env_remove("VLV_NOTIFY")
            .output()
            .unwrap();
        parse(out)
    }
    fn ok(&self, args: &[&str]) -> Value {
        let (code, v) = self.run(args);
        assert_eq!(code, 0, "{v}");
        v
    }
    fn root(&self, extra: &[&str]) -> String {
        let mut a = vec!["init", "--goal", "root"];
        a.extend(extra);
        self.ok(&a)["data"]["node_id"].as_str().unwrap().into()
    }
    fn spawn(&self, parent: &str, extra: &[&str]) -> String {
        let mut a = vec!["spawn", parent, "--goal", "child", "--as", parent];
        a.extend(extra);
        self.ok(&a)["data"]["node_id"].as_str().unwrap().into()
    }
    fn claim(&self, n: &str, attempt: &str) -> Value {
        self.ok(&["resume", n, "--attempt", attempt, "--as", n])
    }
    fn ask(&self, n: &str, attempt: &str) -> String {
        self.ok(&[
            "ask",
            n,
            "--question",
            "question",
            "--attempt",
            attempt,
            "--as",
            n,
        ])["data"]["ask_id"]
            .as_str()
            .unwrap()
            .into()
    }
    fn answer(&self, root: &str, ask: &str) -> Value {
        self.ok(&["answer", ask, "--text", "yes", "--as", root])
    }
    fn next(&self, n: &str) -> Value {
        self.ok(&["next", n])["data"].clone()
    }
}
fn parse(out: Output) -> (i32, Value) {
    let v = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), v)
}
fn error(r: &(i32, Value), exit: i32, code: &str) {
    assert_eq!(r.0, exit, "{}", r.1);
    assert_eq!(r.1["error"]["code"], code);
}
fn entry<'a>(data: &'a Value, bucket: &str, node: &str) -> &'a Value {
    data[bucket]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["node_id"] == node)
        .unwrap_or_else(|| panic!("missing {node} in {data}"))
}

#[test]
fn next_propagates_attention_only_for_actionable_descendants() {
    let c = Cli::new();
    let root = c.root(&[]);
    let a = c.spawn(&root, &[]);
    c.claim(&a, "0");
    let b = c.spawn(&a, &["--attempt", "1"]);
    c.claim(&b, "0");
    let next = c.next(&a);
    let e = entry(&next, "active", &b);
    assert_eq!(
        (
            e["just_unblocked"].clone(),
            e["needs_attention"].clone(),
            e["resumable"].clone(),
            e["has_children"].clone()
        ),
        (json!(false), json!(false), json!(true), json!(false))
    );
    assert_eq!(
        entry(&c.next(&root), "active", &a)["needs_attention"],
        false
    );
    let child = c.spawn(&b, &["--attempt", "1"]);
    c.claim(&child, "0");
    let ask = c.ask(&child, "1");
    let next = c.next(&b);
    let e = entry(&next, "active", &child);
    assert_eq!(
        (
            e["own_open_asks"].clone(),
            e["resumable"].clone(),
            e["just_unblocked"].clone()
        ),
        (json!(1), json!(false), json!(false))
    );
    assert_eq!(entry(&c.next(&a), "active", &b)["needs_attention"], false);
    assert_eq!(
        entry(&c.next(&root), "active", &a)["needs_attention"],
        false
    );
    let explained = c.ok(&["next", &root, "--explain"]);
    assert!(explained["data"]["explain"]["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["node_id"] == child && v["open_ask_ids"] == json!([ask])));
    c.answer(&root, &ask);
    let next = c.next(&b);
    let e = entry(&next, "active", &child);
    assert_eq!(e["just_unblocked"], true);
    assert_eq!(e["resumable"], true);
    assert_eq!(entry(&c.next(&a), "active", &b)["needs_attention"], true);
    assert_eq!(entry(&c.next(&root), "active", &a)["needs_attention"], true);
    let claim = c.claim(&child, "1");
    assert!(claim["warnings"].as_array().unwrap().is_empty());
    assert_eq!(
        entry(&c.next(&b), "active", &child)["just_unblocked"],
        false
    );
    assert_eq!(entry(&c.next(&a), "active", &b)["needs_attention"], false);
    assert_eq!(
        entry(&c.next(&root), "active", &a)["needs_attention"],
        false
    );
    c.ok(&[
        "report",
        &child,
        "--status",
        "done",
        "--summary",
        "ok",
        "--attempt",
        "2",
        "--contract-version",
        "1",
        "--as",
        &child,
    ]);
    assert_eq!(entry(&c.next(&a), "active", &b)["needs_attention"], true);
    assert_eq!(entry(&c.next(&root), "active", &a)["needs_attention"], true);
}

#[test]
fn next_handles_independent_asks_and_broken_dependencies() {
    let c = Cli::new();
    let root = c.root(&[]);
    let one = c.spawn(&root, &[]);
    let two = c.spawn(&root, &[]);
    c.claim(&one, "0");
    c.claim(&two, "0");
    let ask1 = c.ask(&one, "1");
    c.ask(&two, "1");
    c.answer(&root, &ask1);
    assert_eq!(
        entry(&c.next(&root), "active", &one)["just_unblocked"],
        true
    );
    let pending = c.spawn(&root, &["--after", &one]);
    let next = c.next(&root);
    assert_eq!(
        entry(&next, "waiting_deps", &pending)["unsatisfied_deps"],
        json!([one])
    );
    assert_eq!(next["can_report_done"], false);
    c.ok(&["cancel", &one, "--as", &root]);
    assert_eq!(
        entry(&c.next(&root), "needs_action", &pending)["reason"],
        "broken_dep"
    );
}

#[test]
fn next_defaults_to_single_active_root_and_reports_ambiguity() {
    let c = Cli::new();
    let root = c.root(&[]);
    assert_eq!(c.ok(&["next"])["data"]["parent_id"], root);
    let other = c.root(&["--new-run"]);
    let r = c.run(&["next"]);
    error(&r, 3, "AMBIGUOUS_ACTIVE_RUN");
    assert_eq!(
        r.1["error"]["details"]["candidate_roots"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    c.ok(&["cancel", &root, "--as", &root]);
    let next = c.next(&root);
    assert_eq!(next["can_report_done"], false);
    for bucket in ["ready_to_start", "active", "needs_action", "waiting_deps"] {
        assert_eq!(next[bucket], json!([]));
    }
    c.ok(&["cancel", &other, "--as", &other]);
    assert!(c.ok(&["next"])["data"]["parent_id"].is_null());
}

#[test]
fn open_asks_gate_writes_but_allow_self_notes_asks_and_failed_reports() {
    let c = Cli::new();
    let root = c.root(&[]);
    let n = c.spawn(&root, &[]);
    c.claim(&n, "0");
    let child = c.spawn(&n, &["--attempt", "1"]);
    let ask = c.ask(&n, "1");
    let cases = vec![
        vec!["spawn", &n, "--goal", "x"],
        vec!["amend", &child, "--drop-after", &root],
        vec!["fail", &child],
        vec!["retry", &child],
        vec!["cancel", &child],
        vec![
            "report",
            &n,
            "--status",
            "done",
            "--summary",
            "x",
            "--contract-version",
            "1",
        ],
    ];
    for mut a in cases {
        a.extend(["--as", &n, "--attempt", "1"]);
        let r = c.run(&a);
        error(&r, 3, "NOT_READY");
        assert_eq!(r.1["error"]["details"]["open_ask_ids"], json!([ask]));
        assert!(r.1["error"]["message"].as_str().unwrap().len() > 10);
    }
    c.ask(&n, "1");
    c.ok(&[
        "note",
        "add",
        &n,
        "--content",
        "x",
        "--as",
        &n,
        "--attempt",
        "1",
    ]);
    c.ok(&["cancel", &child, "--as", &root]);
    c.ok(&[
        "report",
        &n,
        "--status",
        "failed",
        "--summary",
        "x",
        "--as",
        &n,
        "--attempt",
        "1",
    ]);
    assert!(c.ok(&["show", &n])["data"]["asks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["status"] == "cancelled"));
    let own = c.ask(&root, "1");
    for args in [
        vec!["spawn", &root, "--goal", "x", "--as", &root],
        vec![
            "report",
            &root,
            "--status",
            "done",
            "--summary",
            "x",
            "--as",
            &root,
        ],
    ] {
        let r = c.run(&args);
        error(&r, 3, "NOT_READY");
        assert_eq!(r.1["error"]["details"]["open_ask_ids"], json!([own]));
    }
    c.answer(&root, &own);
    assert_eq!(c.ok(&["show", &root])["data"]["status"], "active");
}

#[test]
fn resume_checks_parent_and_reclaim_warnings() {
    let c = Cli::new();
    let root = c.root(&[]);
    let p = c.spawn(&root, &[]);
    c.claim(&p, "0");
    let child = c.spawn(&p, &["--attempt", "1"]);
    let ask = c.ask(&p, "1");
    let r = c.run(&["resume", &child, "--attempt", "0", "--as", &child]);
    error(&r, 3, "NOT_READY");
    assert_eq!(r.1["error"]["details"]["parent_id"], p);
    assert_eq!(r.1["error"]["details"]["open_ask_ids"], json!([ask]));
    c.answer(&root, &ask);
    c.claim(&child, "0");
    let r = c.claim(&child, "1");
    assert_eq!(r["warnings"][0]["code"], "RECLAIMED_ACTIVE_NODE");
    let ask = c.ask(&child, "2");
    c.answer(&root, &ask);
    assert!(c.claim(&p, "1")["warnings"].as_array().unwrap().is_empty());
    c.ok(&["fail", &p, "--cascade", "--as", &root]);
    let r = c.run(&["resume", &child, "--attempt", "2", "--as", &child]);
    error(&r, 3, "INVALID_STATUS");
    let parent = c.spawn(&root, &[]);
    c.claim(&parent, "0");
    let pending = c.spawn(&parent, &["--attempt", "1"]);
    let db = rusqlite::Connection::open(c.0.path().join("villv.db")).unwrap();
    db.execute(
        "UPDATE nodes SET status = 'failed' WHERE id = ?1",
        [&parent],
    )
    .unwrap();
    let r = c.run(&["resume", &pending, "--attempt", "0", "--as", &pending]);
    error(&r, 3, "NOT_READY");
    assert_eq!(r.1["error"]["details"]["parent_id"], parent);
    assert_eq!(r.1["error"]["details"]["parent_status"], "failed");
}

#[test]
fn closed_asks_and_non_root_answers_are_rejected() {
    let c = Cli::new();
    let root = c.root(&[]);
    let n = c.spawn(&root, &[]);
    c.claim(&n, "0");
    let ask = c.ask(&n, "1");
    error(
        &c.run(&["answer", &ask, "--text", "x", "--as", &n, "--attempt", "1"]),
        3,
        "GUARDRAIL_VIOLATION",
    );
    let missing_actor = c.run(&["answer", &ask, "--text", "x"]);
    assert_eq!(missing_actor.1["error"]["details"]["root_node_id"], root);
    assert_eq!(missing_actor.1["error"]["details"]["ask_id"], ask);
    c.answer(&root, &ask);
    let r = c.run(&["answer", &ask, "--text", "x", "--as", &root]);
    error(&r, 5, "CONFLICT");
    assert_eq!(
        r.1["error"]["details"],
        json!({"ask_id": ask, "node_id": n, "status": "answered"})
    );
    let ask = c.ask(&n, "1");
    c.ok(&["fail", &n, "--as", &root]);
    let r = c.run(&["answer", &ask, "--text", "x", "--as", &root]);
    error(&r, 5, "CONFLICT");
    assert_eq!(r.1["error"]["details"]["status"], "cancelled");
}

#[test]
fn failures_reject_active_descendants_and_cancel_own_asks() {
    let c = Cli::new();
    let root = c.root(&[]);
    let p = c.spawn(&root, &[]);
    c.claim(&p, "0");
    let child = c.spawn(&p, &["--attempt", "1"]);
    let ask = c.ask(&p, "1");
    for args in [
        vec![
            "report",
            &p,
            "--status",
            "failed",
            "--summary",
            "x",
            "--as",
            &p,
            "--attempt",
            "1",
        ],
        vec!["fail", &p, "--as", &root],
    ] {
        let r = c.run(&args);
        error(&r, 3, "ACTIVE_DESCENDANTS");
        assert_eq!(
            r.1["error"]["details"]["active_descendants"],
            json!([child])
        );
    }
    c.ok(&["cancel", &child, "--as", &root]);
    c.ok(&["fail", &p, "--as", &root]);
    assert_eq!(
        c.ok(&["show", &p])["data"]["asks"][0]["status"],
        "cancelled"
    );
    let r = c.run(&["answer", &ask, "--text", "x", "--as", &root]);
    error(&r, 5, "CONFLICT");
}

#[test]
fn note_visibility_filters_supersession_and_real_author() {
    let c = Cli::new();
    let root = c.root(&[]);
    let a = c.spawn(&root, &[]);
    let b = c.spawn(&root, &[]);
    c.claim(&a, "0");
    c.claim(&b, "0");
    let sub = c.spawn(&a, &["--attempt", "1"]);
    c.claim(&sub, "0");
    let old = c.ok(&[
        "note",
        "add",
        &a,
        "--content",
        "old",
        "--topic",
        "design",
        "--as",
        &root,
    ]);
    assert_eq!(old["data"]["author_node_id"], root);
    assert_eq!(old["warnings"][0]["code"], "ROOT_RUN_NOTE_ON_CHILD");
    let old = old["data"]["note_id"].as_str().unwrap();
    c.ok(&[
        "note",
        "add",
        &a,
        "--content",
        "new",
        "--topic",
        "design",
        "--supersedes",
        old,
        "--as",
        &root,
    ]);
    let conflict = c.run(&[
        "note",
        "add",
        &a,
        "--content",
        "again",
        "--supersedes",
        old,
        "--as",
        &root,
    ]);
    error(&conflict, 5, "CONFLICT");
    assert!(conflict.1["error"]["message"]
        .as_str()
        .unwrap()
        .contains(&format!("vlv note list --node {a} --scope run")));
    c.ok(&[
        "note",
        "add",
        &a,
        "--content",
        "parent",
        "--scope",
        "subtree",
        "--topic",
        "design",
        "--as",
        &a,
        "--attempt",
        "1",
    ]);
    c.ok(&[
        "note",
        "add",
        &b,
        "--content",
        "sibling",
        "--scope",
        "subtree",
        "--topic",
        "design",
        "--as",
        &b,
        "--attempt",
        "1",
    ]);
    c.ok(&[
        "note",
        "add",
        &sub,
        "--content",
        "other",
        "--scope",
        "subtree",
        "--topic",
        "other",
        "--as",
        &sub,
        "--attempt",
        "1",
    ]);
    let root2 = c.root(&["--new-run"]);
    c.ok(&[
        "note",
        "add",
        &root2,
        "--content",
        "foreign",
        "--as",
        &root2,
    ]);
    let list = c.ok(&["note", "list", "--node", &sub]);
    let contents: Vec<_> = list["data"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["content"].as_str().unwrap())
        .collect();
    assert_eq!(contents.len(), 3);
    for expected in ["new", "parent", "other"] {
        assert!(contents.contains(&expected));
    }
    let list = c.ok(&[
        "note", "list", "--node", &sub, "--scope", "subtree", "--topic", "design",
    ]);
    assert_eq!(list["data"]["notes"].as_array().unwrap().len(), 1);
    assert_eq!(list["data"]["notes"][0]["content"], "parent");
    let list = c.ok(&[
        "note",
        "list",
        "--node",
        &sub,
        "--scope",
        "run",
        "--topic",
        "design",
        "--include-superseded",
    ]);
    assert_eq!(list["data"]["notes"].as_array().unwrap().len(), 2);
}

#[test]
fn non_author_cannot_supersede_note() {
    let c = Cli::new();
    let root = c.root(&[]);
    let n = c.spawn(&root, &[]);
    c.claim(&n, "0");
    let note = c.ok(&["note", "add", &n, "--content", "old", "--as", &root])["data"]["note_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let result = c.run(&[
        "note",
        "add",
        &n,
        "--content",
        "bad",
        "--supersedes",
        &note,
        "--as",
        &n,
        "--attempt",
        "1",
    ]);
    error(&result, 3, "GUARDRAIL_VIOLATION");
}

#[test]
fn note_supersession_requires_matching_mount_and_scope_and_allows_terminal_mount() {
    let c = Cli::new();
    let root = c.root(&[]);
    let n = c.spawn(&root, &[]);
    let other = c.spawn(&root, &[]);
    let note = c.ok(&["note", "add", &n, "--content", "old", "--as", &root])["data"]["note_id"]
        .as_str()
        .unwrap()
        .to_owned();
    for args in [
        vec![
            "note",
            "add",
            &other,
            "--content",
            "x",
            "--supersedes",
            &note,
            "--as",
            &root,
        ],
        vec![
            "note",
            "add",
            &n,
            "--content",
            "x",
            "--scope",
            "subtree",
            "--supersedes",
            &note,
            "--as",
            &root,
        ],
    ] {
        error(&c.run(&args), 3, "GUARDRAIL_VIOLATION");
    }
    c.ok(&["cancel", &n, "--as", &root]);
    c.ok(&[
        "note",
        "add",
        &n,
        "--content",
        "new",
        "--supersedes",
        &note,
        "--as",
        &root,
    ]);
    c.claim(&other, "0");
    let old = c.ok(&["note", "add", &other, "--content", "old", "--as", &root])["data"]["note_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.ok(&[
        "report",
        &other,
        "--status",
        "done",
        "--summary",
        "ok",
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--as",
        &other,
    ]);
    c.ok(&[
        "note",
        "add",
        &other,
        "--content",
        "updated",
        "--supersedes",
        &old,
        "--as",
        &root,
    ]);
}

#[test]
fn cross_run_writes_are_rejected_with_details() {
    let c = Cli::new();
    let r1 = c.root(&[]);
    let n1 = c.spawn(&r1, &[]);
    c.claim(&n1, "0");
    let note = c.ok(&["note", "add", &n1, "--content", "x", "--as", &r1])["data"]["note_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ask = c.ask(&n1, "1");
    let r2 = c.root(&["--new-run"]);
    let n2 = c.spawn(&r2, &[]);
    let answer = c.run(&["answer", &ask, "--text", "x", "--as", &r2]);
    error(&answer, 3, "GUARDRAIL_VIOLATION");
    assert_eq!(answer.1["error"]["details"]["ask_id"], ask);
    assert_eq!(answer.1["error"]["details"]["root_node_id"], r1);
    assert!(answer.1["error"]["details"]["required_actor"].is_string());
    let amend = c.run(&["amend", &n1, "--as", &r2, "--add-after", &n2]);
    error(&amend, 3, "GUARDRAIL_VIOLATION");
    assert_eq!(amend.1["error"]["details"]["parent_id"], r1);
    assert!(amend.1["error"]["details"]["required_actor"].is_string());
    for args in [
        vec!["spawn", &r2, "--goal", "x", "--after", &n1, "--as", &r2],
        vec!["amend", &n2, "--add-after", &n1, "--as", &r2],
        vec!["answer", &ask, "--text", "x", "--as", &r2],
        vec!["note", "add", &n1, "--content", "x", "--as", &r2],
        vec!["fail", &n1, "--as", &r2],
        vec!["retry", &n1, "--as", &r2],
        vec!["cancel", &n1, "--as", &r2],
        vec![
            "note",
            "add",
            &n2,
            "--content",
            "x",
            "--supersedes",
            &note,
            "--as",
            &r2,
        ],
    ] {
        let r = c.run(&args);
        assert_eq!(r.0, 3, "{}", r.1);
        assert!(r.1["error"]["details"].is_object(), "{}", r.1);
    }
}

#[test]
fn noisy_notify_does_not_corrupt_json_or_warn() {
    let c = Cli::new();
    let root = c.root(&["--notify", "echo noisy; echo noisy >&2"]);
    let out = c.ok(&["ask", &root, "--question", "x", "--as", &root]);
    assert_eq!(out["data"]["notify_triggered"], true);
    assert_eq!(out["warnings"], json!([]));
}

#[cfg(unix)]
#[test]
fn timed_out_notify_kills_background_descendant() {
    let c = Cli::new();
    let pidfile = c.0.path().join("hook.pid");
    let cmd = format!("sleep 30 & echo $! > '{}'; wait", pidfile.display());
    let root = c.root(&["--notify", &cmd]);
    let out = c.ok(&["ask", &root, "--question", "x", "--as", &root]);
    assert_eq!(out["data"]["notify_triggered"], true);
    assert_eq!(out["warnings"][0]["code"], "NOTIFY_HOOK_FAILED");
    let pid = std::fs::read_to_string(pidfile).unwrap();
    let status = Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap()
        .status;
    assert!(
        !status.success(),
        "background process {pid} survived timeout"
    );
}

#[test]
fn hardening_own_ask_blocks_attention_through_ancestors() {
    for state in ["pending", "done", "failed"] {
        let c = Cli::new();
        let root = c.root(&[]);
        let a = c.spawn(&root, &[]);
        c.claim(&a, "0");
        let b = c.spawn(&a, &["--attempt", "1"]);
        c.claim(&b, "0");
        let child = c.spawn(&b, &["--attempt", "1"]);
        if state != "pending" {
            c.claim(&child, "0");
            c.ok(&[
                "report",
                &child,
                "--as",
                &child,
                "--attempt",
                "1",
                "--status",
                state,
                "--summary",
                "result",
                "--contract-version",
                "1",
            ]);
        }
        let ask = c.ask(&b, "1");
        let next_b = c.next(&b);
        assert_eq!(next_b["parent_open_asks"], 1, "{state}");
        assert!(
            next_b["ready_to_start"].as_array().unwrap().is_empty(),
            "{state}"
        );
        assert_eq!(
            entry(&c.next(&root), "active", &a)["needs_attention"],
            false,
            "{state}"
        );
        assert_eq!(
            entry(&c.next(&a), "active", &b)["needs_attention"],
            false,
            "{state}"
        );
        c.answer(&root, &ask);
        let next_b = c.next(&b);
        assert_eq!(next_b["parent_open_asks"], 0, "{state}");
        if state == "pending" {
            assert_eq!(entry(&next_b, "ready_to_start", &child)["node_id"], child);
        }
        assert_eq!(entry(&c.next(&root), "active", &a)["needs_attention"], true);
        assert_eq!(entry(&c.next(&a), "active", &b)["just_unblocked"], true);
    }
}

#[test]
fn hardening_note_list_active_run_scope() {
    let c = Cli::new();
    let root = c.root(&[]);
    let child = c.spawn(&root, &[]);
    c.ok(&[
        "note",
        "add",
        &child,
        "--as",
        &root,
        "--scope",
        "subtree",
        "--content",
        "private",
    ]);
    c.ok(&["note", "add", &root, "--as", &root, "--content", "public"]);
    let list = c.ok(&["note", "list"]);
    assert_eq!(list["data"]["total_matching"], 1);
    assert_eq!(list["data"]["notes"][0]["content"], "public");
    error(
        &c.run(&["note", "list", "--scope", "subtree"]),
        2,
        "USAGE_ERROR",
    );
    let second = c.root(&["--new-run"]);
    error(&c.run(&["note", "list"]), 3, "AMBIGUOUS_ACTIVE_RUN");
    c.ok(&["cancel", &root, "--as", &root]);
    assert_eq!(c.ok(&["note", "list"])["data"]["notes"], json!([]));
    c.ok(&["cancel", &second, "--as", &second]);
    let empty = c.ok(&["note", "list"]);
    assert_eq!(empty["data"]["total_matching"], 0);
    assert_eq!(empty["data"]["notes"], json!([]));
    assert_eq!(
        c.ok(&["next", "--explain"])["data"]["explain"]["blockers"],
        json!([])
    );
}

#[test]
fn hardening_cross_subtree_explain_includes_gating_parent_without_siblings() {
    let c = Cli::new();
    let root = c.root(&[]);
    let container = c.spawn(&root, &[]);
    c.claim(&container, "0");
    let b = c.spawn(&root, &[]);
    c.claim(&b, "0");
    let x = c.spawn(&b, &["--attempt", "1"]);
    let sibling = c.spawn(&b, &["--attempt", "1"]);
    let child = c.spawn(&container, &["--attempt", "1", "--after", &x]);
    let ask = c.ask(&b, "1");
    let data = c.ok(&["next", &container, "--explain"]);
    let blockers = data["data"]["explain"]["blockers"].as_array().unwrap();
    let find = |id: &str| blockers.iter().find(|entry| entry["node_id"] == id);
    assert_eq!(find(&child).unwrap()["in_subtree"], true);
    assert_eq!(find(&x).unwrap()["in_subtree"], false);
    assert_eq!(find(&b).unwrap()["open_ask_ids"], json!([ask]));
    assert!(find(&sibling).is_none());
    let pending = c.spawn(&root, &[]);
    assert_eq!(
        c.ok(&["next", &pending, "--explain"])["data"]["explain"]["blockers"],
        json!([])
    );
}

#[test]
fn hardening_notify_environment_and_override() {
    let c = Cli::new();
    let root = c.root(&[]);
    let run = |args: &[&str], notify: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_vlv"));
        command
            .arg("--state")
            .arg(c.0.path())
            .args(args)
            .env_remove("VLV_NOTIFY");
        if let Some(value) = notify {
            command.env("VLV_NOTIFY", value);
        }
        parse(command.output().unwrap())
    };
    let ask = ["ask", &root, "--as", &root, "--question", "q"];
    let (_, ok) = run(&ask, Some("exit 0"));
    assert_eq!(
        (
            ok["data"]["notify_triggered"].clone(),
            ok["data"]["notify_succeeded"].clone()
        ),
        (json!(true), json!(true))
    );
    let (_, failed) = run(&ask, Some("exit 1"));
    assert_eq!(
        (
            failed["data"]["notify_triggered"].clone(),
            failed["data"]["notify_succeeded"].clone()
        ),
        (json!(true), json!(false))
    );
    assert_eq!(failed["warnings"][0]["code"], "NOTIFY_HOOK_FAILED");
    let message = failed["warnings"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("persisted before notification")
            && message.contains("do not re-ask")
            && message.contains("end this turn")
    );
    let (_, none) = run(&ask, None);
    assert_eq!(
        (
            none["data"]["notify_triggered"].clone(),
            none["data"]["notify_succeeded"].clone()
        ),
        (json!(false), json!(false))
    );
    let other = c.root(&["--new-run", "--notify", "exit 0"]);
    let (_, override_result) = run(
        &["ask", &other, "--as", &other, "--question", "q"],
        Some("exit 1"),
    );
    assert_eq!(override_result["data"]["notify_succeeded"], true);
}

#[test]
fn hardening_explain_follows_external_chains_and_active_parent_gates() {
    let c = Cli::new();
    let root = c.root(&[]);
    let container = c.spawn(&root, &[]);
    c.claim(&container, "0");
    let b = c.spawn(&root, &[]);
    c.claim(&b, "0");
    let x = c.spawn(&b, &["--attempt", "1"]);
    c.claim(&x, "0");
    let y = c.spawn(&x, &["--attempt", "1"]);
    let sibling = c.spawn(&b, &["--attempt", "1"]);
    let child = c.spawn(&container, &["--attempt", "1", "--after", &x]);
    let ask_b = c.ask(&b, "1");
    let ask_x = c.ask(&x, "1");
    c.answer(&root, &ask_x);
    error(
        &c.run(&["resume", &x, "--as", &x, "--attempt", "1"]),
        3,
        "NOT_READY",
    );
    let data = c.ok(&["next", &container, "--explain"]);
    let blockers = data["data"]["explain"]["blockers"].as_array().unwrap();
    let find = |id: &str| blockers.iter().find(|entry| entry["node_id"] == id);
    assert_eq!(find(&child).unwrap()["in_subtree"], true);
    assert_eq!(find(&x).unwrap()["in_subtree"], false);
    assert_eq!(find(&y).unwrap()["status"], "pending");
    assert_eq!(find(&b).unwrap()["open_ask_ids"], json!([ask_b]));
    assert!(find(&sibling).is_none());
}

#[test]
fn hardening_explain_follows_external_failed_and_asked_dependencies() {
    let c = Cli::new();
    let root = c.root(&[]);
    let container = c.spawn(&root, &[]);
    c.claim(&container, "0");
    let y = c.spawn(&root, &[]);
    c.claim(&y, "0");
    let ask = c.ask(&y, "1");
    let x = c.spawn(&root, &["--after", &y]);
    c.spawn(&container, &["--attempt", "1", "--after", &x]);
    let data = c.ok(&["next", &container, "--explain"]);
    let blockers = data["data"]["explain"]["blockers"].as_array().unwrap();
    assert_eq!(
        blockers.iter().find(|e| e["node_id"] == y).unwrap()["open_ask_ids"],
        json!([ask])
    );
    assert_eq!(
        blockers.iter().find(|e| e["node_id"] == x).unwrap()["status"],
        "pending"
    );
    c.answer(&root, &ask);
    c.ok(&["fail", &y, "--as", &root]);
    let data = c.ok(&["next", &container, "--explain"]);
    assert_eq!(
        data["data"]["explain"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["node_id"] == y)
            .unwrap()["status"],
        "failed"
    );
}

#[test]
fn hardening_explain_active_leaf_blocked_by_parent_ask() {
    let c = Cli::new();
    let root = c.root(&[]);
    let container = c.spawn(&root, &[]);
    c.claim(&container, "0");
    let b = c.spawn(&root, &[]);
    c.claim(&b, "0");
    let x = c.spawn(&b, &["--attempt", "1"]);
    c.claim(&x, "0");
    let sibling = c.spawn(&b, &["--attempt", "1"]);
    c.spawn(&container, &["--attempt", "1", "--after", &x]);
    let parent_ask = c.ask(&b, "1");
    let leaf_ask = c.ask(&x, "1");
    c.answer(&root, &leaf_ask);
    error(
        &c.run(&["resume", &x, "--as", &x, "--attempt", "1"]),
        3,
        "NOT_READY",
    );
    let result = c.ok(&["next", &container, "--explain"]);
    let blockers = result["data"]["explain"]["blockers"].as_array().unwrap();
    assert!(blockers
        .iter()
        .any(|e| e["node_id"] == x && e["in_subtree"] == false));
    assert!(blockers
        .iter()
        .any(|e| e["node_id"] == b && e["open_ask_ids"] == json!([parent_ask])));
    assert!(!blockers.iter().any(|e| e["node_id"] == sibling));
}

#[test]
fn root_asks_block_dispatch_and_guide_answering() {
    let c = Cli::new();
    let root = c.root(&[]);
    let child = c.spawn(&root, &[]);
    let ask = c.ok(&["ask", &root, "--question", "q", "--as", &root])["data"]["ask_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let next = c.ok(&["next", &root]);
    assert_eq!(next["warnings"][0]["code"], "PARENT_OPEN_ASKS_BLOCKING");
    let msg = next["warnings"][0]["message"].as_str().unwrap();
    assert!(
        msg.contains("vlv tree --run") && msg.contains("--state ") && !msg.contains("vlv answer"),
        "{msg}"
    );
    for args in [
        vec!["spawn", &root, "--goal", "x", "--as", &root],
        vec![
            "report",
            &root,
            "--status",
            "done",
            "--summary",
            "x",
            "--as",
            &root,
        ],
    ] {
        let r = c.run(&args);
        error(&r, 3, "NOT_READY");
        let msg = r.1["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("vlv tree --run") && msg.contains("vlv answer"),
            "{msg}"
        );
        assert!(!msg.contains("wait for root"));
    }
    c.answer(&root, &ask);
    c.claim(&child, "0");
    c.spawn(&child, &["--attempt", "1"]);
    c.ask(&child, "1");
    let next = c.ok(&["next", &child]);
    assert_eq!(next["warnings"][0]["code"], "PARENT_OPEN_ASKS_BLOCKING");
}

#[test]
fn failure_and_resume_diagnostics_preserve_dispatch_fences() {
    let c = Cli::new();
    let root = c.root(&[]);
    let child = c.spawn(&root, &[]);
    let r = c.run(&["resume", &child, "--as", &child]);
    error(&r, 2, "USAGE_ERROR");
    assert!(r.1["error"]["details"].get("current_attempt").is_none());
    assert!(!r.1["error"]["message"]
        .as_str()
        .unwrap()
        .contains("vlv next"));
    let r = c.run(&["fail", &root, "--as", &root]);
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("--summary \"...\"")
            && msg.contains("discard the entire run")
            && msg.contains("--state "),
        "{msg}"
    );
    let r = c.run(&["fail", &root, "--as", &root, "--attempt", "99"]);
    error(&r, 3, "GUARDRAIL_VIOLATION");
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        !msg.contains("vlv report")
            && !msg.contains("vlv cancel")
            && msg.contains(&format!("vlv show {root}")),
        "{msg}"
    );
    let r = c.run(&["fail", &root, "--as", &child]);
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(!msg.contains("vlv report") && !msg.contains("vlv cancel"));
    let r = c.run(&["fail", &child, "--as", &child]);
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        !msg.contains("vlv report") && msg.contains(&format!("vlv show {child}")),
        "{msg}"
    );
    c.claim(&child, "0");
    let r = c.run(&["fail", &child, "--as", &child]);
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains(&format!(
            "vlv report {child} --status failed --summary \"...\" --attempt <attempt> --as {child}"
        )) && msg.contains("--state "),
        "{msg}"
    );
    let done_child = c.spawn(&root, &[]);
    c.claim(&done_child, "0");
    c.ok(&[
        "report",
        &done_child,
        "--status",
        "done",
        "--summary",
        "done",
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--as",
        &done_child,
    ]);
    let r = c.run(&["fail", &done_child, "--as", &done_child]);
    error(&r, 3, "GUARDRAIL_VIOLATION");
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        !msg.contains("vlv report") && msg.contains(&format!("vlv show {done_child}")),
        "{msg}"
    );
    c.spawn(&child, &["--attempt", "1"]);
    let r = c.run(&["fail", &child, "--as", &root]);
    error(&r, 3, "ACTIVE_DESCENDANTS");
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains(&format!("vlv next {child} --explain"))
            && msg.contains(&format!("vlv show {child}"))
            && msg.contains("--cascade")
    );
}

#[test]
fn cancelled_dependency_resume_explains_parent_recovery() {
    let c = Cli::new();
    let root = c.root(&[]);
    let dep = c.spawn(&root, &[]);
    let child = c.spawn(&root, &["--after", &dep]);
    c.ok(&["cancel", &dep, "--as", &root]);
    let r = c.run(&["resume", &child, "--attempt", "0", "--as", &child]);
    error(&r, 3, "NOT_READY");
    assert_eq!(r.1["error"]["details"]["has_cancelled_dep"], true);
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(!msg.contains("open asks []"));
    assert!(
        msg.contains("end this turn") && msg.contains("--drop-after") && msg.contains("vlv cancel")
    );
    let r = c.run(&[
        "spawn", &root, "--goal", "x", "--after", &dep, "--as", &root,
    ]);
    assert_eq!(r.1["error"]["details"]["depends_on_node_id"], dep);
}

#[test]
fn note_truncation_warnings_are_emitted_on_demand() {
    let c = Cli::new();
    let root = c.root(&[]);
    let child = c.spawn(&root, &[]);
    for content in ["one", "two"] {
        c.ok(&["note", "add", &root, "--content", content, "--as", &root]);
    }
    for args in [
        vec!["show", &child, "--notes-limit", "1"],
        vec![
            "resume",
            &child,
            "--attempt",
            "0",
            "--as",
            &child,
            "--notes-limit",
            "1",
        ],
        vec!["note", "list", "--node", &child, "--limit", "1"],
    ] {
        let result = c.ok(&args);
        assert_eq!(result["warnings"][0]["code"], "NOTES_TRUNCATED", "{args:?}");
        let msg = result["warnings"][0]["message"].as_str().unwrap();
        assert!(msg.contains("--limit 2"), "{args:?}: {msg}");
        if args[0] != "note" {
            assert!(msg.contains("--state "), "{args:?}: {msg}");
        }
    }
    assert_eq!(c.ok(&["show", &child])["warnings"], json!([]));
}

#[test]
fn root_resume_and_pending_status_guidance_match_state() {
    for state in ["active", "failed", "done", "cancelled"] {
        let c = Cli::new();
        let root = c.root(&[]);
        match state {
            "failed" | "done" => {
                c.ok(&[
                    "report",
                    &root,
                    "--status",
                    state,
                    "--summary",
                    "result",
                    "--as",
                    &root,
                ]);
            }
            "cancelled" => {
                c.ok(&["cancel", &root, "--as", &root]);
            }
            _ => {}
        }
        let r = c.run(&["resume", &root, "--as", &root, "--attempt", "0"]);
        error(&r, 3, "INVALID_STATUS");
        let msg = r.1["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains(&format!("vlv show {root}")) && msg.contains("--state "),
            "{msg}"
        );
        if state == "failed" {
            assert!(msg.contains(&format!("vlv retry {root}")));
        }
        if state == "done" || state == "cancelled" {
            assert!(msg.contains("terminal"));
        }
    }
    let c = Cli::new();
    let root = c.root(&[]);
    let child = c.spawn(&root, &[]);
    let r = c.run(&[
        "spawn",
        &child,
        "--goal",
        "x",
        "--as",
        &child,
        "--attempt",
        "0",
    ]);
    error(&r, 3, "INVALID_STATUS");
    let msg = r.1["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("dispatch brief")
            && msg.contains("--attempt <expected>")
            && msg.contains("end this turn"),
        "{msg}"
    );
    c.ok(&["cancel", &child, "--as", &root]);
    let r = c.run(&[
        "spawn",
        &child,
        "--goal",
        "x",
        "--as",
        &child,
        "--attempt",
        "0",
    ]);
    assert!(r.1["error"]["message"]
        .as_str()
        .unwrap()
        .contains("terminal and immutable"));
}

#[test]
fn query_views_show_flattened_details_and_note_visibility() {
    let c = Cli::new();
    let root = c.root(&[]);
    let a = c.spawn(&root, &[]);
    let b = c.spawn(&root, &[]);
    c.claim(&a, "0");
    c.claim(&b, "0");
    let child = c.spawn(&b, &["--attempt", "1"]);
    c.claim(&child, "0");
    let add = |node: &str, actor: &str, content: &str, extra: &[&str]| {
        let mut args = vec!["note", "add", node, "--content", content, "--as", actor];
        args.extend_from_slice(extra);
        c.ok(&args)["data"]["note_id"].as_str().unwrap().to_owned()
    };
    let first = add(&a, &a, "first", &["--topic", "a", "--attempt", "1"]);
    let second = add(&b, &b, "second", &["--topic", "b", "--attempt", "1"]);
    add(&a, &a, "sibling", &["--scope", "subtree", "--attempt", "1"]);
    add(
        &child,
        &child,
        "descendant",
        &["--scope", "subtree", "--attempt", "1"],
    );
    assert_eq!(c.next(&b)["parent_latest_external_note_id"], first);
    add(&root, &root, "self", &[]);
    let show = c.ok(&["show", &root, "--notes-limit", "1"])["data"].clone();
    assert_eq!(show["latest_external_note_id"], second);
    assert_eq!(show["notes"].as_array().unwrap().len(), 1);
    assert!(show["omitted_notes"].as_u64().unwrap() >= 2);
    assert!(show.get("node").is_none());
    assert!(show.get("recent_events").is_none());
    assert!(show.get("subtree_asks_summary").is_none());
    assert!(show["notes"][0].get("content").is_none());
    assert!(show["direct_children"][0].get("last_report").is_none());
    let full = c.ok(&["show", &root, "--full"])["data"].clone();
    assert!(full.get("node").is_none());
    assert!(full["notes"][0].get("content").is_some());
    assert!(full["direct_children"][0].get("last_report").is_some());
    assert!(full["direct_children"][0]
        .get("last_report_attempt")
        .is_some());
    assert!(full["recent_events"].is_array());
    assert!(full["subtree_asks_summary"].is_object());
    let ask = c.ask(&root, "1");
    c.answer(&root, &ask);
    assert_eq!(c.next(&root)["parent_latest_external_note_id"], second);
    add(
        &b,
        &root,
        "replace b",
        &["--topic", "different", "--supersedes", &second],
    );
    assert_eq!(c.next(&root)["parent_latest_external_note_id"], first);
    add(&a, &root, "replace a", &["--supersedes", &first]);
    assert!(c.next(&root)["parent_latest_external_note_id"].is_null());
}

#[test]
fn next_reports_parent_versions_and_absence() {
    let c = Cli::new();
    let root = c.root(&[]);
    let child = c.spawn(&root, &[]);
    c.claim(&child, "0");
    let before = c.next(&child);
    let contract_path = c.0.path().join("contract.json");
    std::fs::write(&contract_path, r#"{"goal":"changed"}"#).unwrap();
    c.ok(&[
        "amend",
        &child,
        "--contract",
        contract_path.to_str().unwrap(),
        "--as",
        &root,
    ]);
    let after = c.next(&child);
    assert_eq!(before["parent_attempt"], after["parent_attempt"]);
    assert_eq!(after["parent_contract_version"], 2);
    let mut report = vec![
        "report",
        &child,
        "--status",
        "done",
        "--summary",
        "ok",
        "--attempt",
        "1",
        "--contract-version",
        "1",
        "--as",
        &child,
    ];
    error(&c.run(&report), 5, "CONFLICT");
    report[9] = "2";
    c.ok(&report);
    let inactive = c.next(&child);
    assert_eq!(inactive["parent_status"], "done");
    assert_eq!(inactive["parent_attempt"], 1);
    assert_eq!(inactive["parent_contract_version"], 2);
    c.ok(&["cancel", &root, "--as", &root]);
    let empty = c.ok(&["next"])["data"].clone();
    for field in [
        "parent_id",
        "parent_status",
        "parent_attempt",
        "parent_contract_version",
        "parent_latest_external_note_id",
    ] {
        assert!(empty[field].is_null(), "{field}");
    }
}

#[test]
fn missing_entities_use_specific_id_keys() {
    let c = Cli::new();
    let root = c.root(&[]);
    for (args, entity, key) in [
        (vec!["tree", "--run", "missing"], "run", "run_id"),
        (vec!["show", "missing"], "node", "node_id"),
        (
            vec!["answer", "missing", "--text", "x", "--as", &root],
            "ask",
            "ask_id",
        ),
        (
            vec![
                "note",
                "add",
                &root,
                "--content",
                "x",
                "--supersedes",
                "missing",
                "--as",
                &root,
            ],
            "note",
            "note_id",
        ),
    ] {
        let result = c.run(&args);
        error(&result, 4, "NOT_FOUND");
        assert_eq!(
            result.1["error"]["details"],
            json!({"entity": entity, key: "missing"})
        );
    }
}
