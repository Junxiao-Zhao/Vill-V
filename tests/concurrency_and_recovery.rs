use serde_json::Value;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

struct Cli(TempDir);
impl Cli {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_vlv"));
        c.arg("--state")
            .arg(self.0.path())
            .args(args)
            .env_remove("VLV_NOTIFY")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
    fn run(&self, args: &[&str]) -> (i32, Value) {
        parse(self.command(args).output().unwrap())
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
    fn spawn(&self, parent: &str, actor: &str, extra: &[&str]) -> String {
        let mut a = vec!["spawn", parent, "--goal", "child", "--as", actor];
        a.extend(extra);
        self.ok(&a)["data"]["node_id"].as_str().unwrap().into()
    }
    fn race(&self, args: &[&str], count: usize) -> Vec<(i32, Value)> {
        let children: Vec<_> = (0..count)
            .map(|_| self.command(args).spawn().unwrap())
            .collect();
        children
            .into_iter()
            .map(|c| parse(c.wait_with_output().unwrap()))
            .collect()
    }
}
fn parse(o: Output) -> (i32, Value) {
    let v = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: stdout={} stderr={}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    });
    (o.status.code().unwrap(), v)
}
fn error(result: &(i32, Value), code: i32, name: &str) {
    assert_eq!(result.0, code, "{}", result.1);
    assert_eq!(result.1["error"]["code"], name);
}

#[test]
fn concurrent_initialization_serializes_schema_and_active_run_check() {
    for new_run in [true, false] {
        let cli = Cli::new();
        let args = if new_run {
            vec!["init", "--goal", "r", "--new-run"]
        } else {
            vec!["init", "--goal", "r"]
        };
        let results = cli.race(&args, 2);
        assert_eq!(
            results.iter().filter(|r| r.0 == 0).count(),
            if new_run { 2 } else { 1 },
            "{results:?}"
        );
        if !new_run {
            error(
                results.iter().find(|r| r.0 != 0).unwrap(),
                3,
                "ACTIVE_RUN_EXISTS",
            );
        }
        let db = rusqlite::Connection::open(cli.0.path().join("villv.db")).unwrap();
        let version: i32 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        let count: i32 = db
            .query_row("SELECT COUNT(*) FROM runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!((version, count), (3, if new_run { 2 } else { 1 }));
    }
}

#[test]
fn concurrent_resume_claims_only_once() {
    let cli = Cli::new();
    let root = cli.root(&[]);
    let n = cli.spawn(&root, &root, &[]);
    let results = cli.race(&["resume", &n, "--attempt", "0", "--as", &n], 2);
    let good: Vec<_> = results.iter().filter(|r| r.0 == 0).collect();
    assert_eq!(good.len(), 1, "{results:?}");
    assert_eq!(good[0].1["data"]["attempt"], 1);
    let bad = results.iter().find(|r| r.0 != 0).unwrap();
    error(bad, 5, "CONFLICT");
    assert_eq!(bad.1["error"]["details"]["expected_attempt"], 0);
    assert_eq!(bad.1["error"]["details"]["current_attempt"], 1);
    assert!(bad.1["error"]["message"].as_str().unwrap().contains("stop"));
    let show = cli.ok(&["show", &n]);
    assert_eq!(show["data"]["status"], "active");
    assert_eq!(show["data"]["attempt"], 1);
}

#[test]
fn attempt_and_contract_fences_reject_missing_or_stale_workers() {
    let cli = Cli::new();
    let root = cli.root(&[]);
    let n = cli.spawn(&root, &root, &[]);
    error(&cli.run(&["resume", &n, "--as", &n]), 2, "USAGE_ERROR");
    cli.ok(&["resume", &n, "--as", &n, "--attempt", "0"]);
    let child = cli.spawn(&n, &n, &["--attempt", "1"]);
    let cases = vec![
        vec!["spawn", &n, "--goal", "x"],
        vec!["report", &n, "--status", "failed", "--summary", "x"],
        vec!["ask", &n, "--question", "x"],
        vec!["amend", &child, "--drop-after", &root],
        vec!["fail", &child],
        vec!["retry", &child],
        vec!["cancel", &child],
        vec!["note", "add", &n, "--content", "x"],
    ];
    for mut args in cases {
        args.extend(["--as", &n]);
        error(&cli.run(&args), 2, "USAGE_ERROR");
        args.extend(["--attempt", "0"]);
        let result = cli.run(&args);
        error(&result, 5, "CONFLICT");
        assert_eq!(result.1["error"]["details"]["expected_attempt"], 0);
        assert_eq!(result.1["error"]["details"]["current_attempt"], 1);
    }
    cli.ok(&["cancel", &child, "--as", &root]);
    let base = [
        "report",
        &n,
        "--status",
        "done",
        "--summary",
        "x",
        "--as",
        &n,
        "--attempt",
        "1",
    ];
    error(&cli.run(&base), 2, "USAGE_ERROR");
    let mut wrong = base.to_vec();
    wrong.extend(["--contract-version", "2"]);
    let r = cli.run(&wrong);
    error(&r, 5, "CONFLICT");
    assert_eq!(r.1["error"]["details"]["expected_contract_version"], 2);
    assert_eq!(r.1["error"]["details"]["current_contract_version"], 1);
}

#[test]
fn retry_invalidates_failed_attempt_and_stale_writes() {
    let cli = Cli::new();
    let root = cli.root(&[]);
    let n = cli.spawn(&root, &root, &[]);
    cli.ok(&["resume", &n, "--attempt", "0", "--as", &n]);
    cli.ok(&["fail", &n, "--as", &root]);
    let retry = cli.ok(&["retry", &n, "--as", &root]);
    assert_eq!(retry["data"]["attempt"], 2);
    assert_eq!(retry["data"]["status"], "pending");
    let r = cli.run(&["fail", &n, "--target-attempt", "1", "--as", &root]);
    error(&r, 5, "CONFLICT");
    assert_eq!(r.1["error"]["details"]["expected_target_attempt"], 1);
    assert_eq!(r.1["error"]["details"]["current_attempt"], 2);
    error(
        &cli.run(&["ask", &n, "--question", "x", "--attempt", "1", "--as", &n]),
        3,
        "INVALID_STATUS",
    );
    cli.ok(&["resume", &n, "--attempt", "2", "--as", &n]);
    for mut args in [
        vec!["report", &n, "--status", "failed", "--summary", "x"],
        vec!["ask", &n, "--question", "x"],
        vec!["spawn", &n, "--goal", "x"],
    ] {
        args.extend(["--attempt", "1", "--as", &n]);
        let r = cli.run(&args);
        error(&r, 5, "CONFLICT");
        assert_eq!(r.1["error"]["details"]["current_attempt"], 3);
    }
}

#[test]
fn concurrent_spawns_respect_budget_and_idempotency() {
    let cli = Cli::new();
    let root = cli.root(&["--max-children", "2"]);
    let results = cli.race(&["spawn", &root, "--goal", "x", "--as", &root], 5);
    assert_eq!(
        results.iter().filter(|r| r.0 == 0).count(),
        2,
        "{results:?}"
    );
    for r in results.iter().filter(|r| r.0 != 0) {
        error(r, 3, "BUDGET_EXCEEDED");
    }
    let cli = Cli::new();
    let root = cli.root(&[]);
    let results = cli.race(
        &[
            "spawn", &root, "--goal", "x", "--key", "same", "--as", &root,
        ],
        5,
    );
    for r in &results {
        assert_eq!(r.0, 0, "{}", r.1);
        assert_eq!(r.1["data"]["node_id"], results[0].1["data"]["node_id"]);
    }
    let db = rusqlite::Connection::open(cli.0.path().join("villv.db")).unwrap();
    let count = |sql| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM nodes WHERE parent_id IS NOT NULL"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM events WHERE event_type='node_spawned'"),
        1
    );

    let cli = Cli::new();
    let root = cli.root(&[]);
    let a = cli
        .command(&[
            "spawn", &root, "--goal", "a", "--key", "same", "--as", &root,
        ])
        .spawn()
        .unwrap();
    let b = cli
        .command(&[
            "spawn", &root, "--goal", "b", "--key", "same", "--as", &root,
        ])
        .spawn()
        .unwrap();
    let results = [
        parse(a.wait_with_output().unwrap()),
        parse(b.wait_with_output().unwrap()),
    ];
    assert_eq!(
        results.iter().filter(|r| r.0 == 0).count(),
        1,
        "{results:?}"
    );
    error(results.iter().find(|r| r.0 != 0).unwrap(), 5, "CONFLICT");
    let db = rusqlite::Connection::open(cli.0.path().join("villv.db")).unwrap();
    let count = |sql| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT COUNT(*) FROM nodes WHERE parent_id IS NOT NULL"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM events WHERE event_type='node_spawned'"),
        1
    );
}

#[test]
fn concurrent_answer_and_supersede_each_have_one_winner() {
    let cli = Cli::new();
    let root = cli.root(&[]);
    let ask = cli.ok(&["ask", &root, "--question", "x", "--as", &root])["data"]["ask_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let results = cli.race(&["answer", &ask, "--text", "yes", "--as", &root], 5);
    assert_eq!(
        results.iter().filter(|r| r.0 == 0).count(),
        1,
        "{results:?}"
    );
    for r in results.iter().filter(|r| r.0 != 0) {
        error(r, 5, "CONFLICT");
    }
    let note = cli.ok(&["note", "add", &root, "--content", "old", "--as", &root])["data"]
        ["note_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let results = cli.race(
        &[
            "note",
            "add",
            &root,
            "--content",
            "new",
            "--supersedes",
            &note,
            "--as",
            &root,
        ],
        5,
    );
    assert_eq!(
        results.iter().filter(|r| r.0 == 0).count(),
        1,
        "{results:?}"
    );
    for r in results.iter().filter(|r| r.0 != 0) {
        error(r, 5, "CONFLICT");
    }
}

#[test]
fn amended_contract_rejects_old_version_and_accepts_new_version() {
    let cli = Cli::new();
    let root = cli.root(&[]);
    let node = cli.spawn(&root, &root, &[]);
    cli.ok(&["resume", &node, "--as", &node, "--attempt", "0"]);
    let contract = cli.0.path().join("contract.json");
    std::fs::write(&contract, r#"{"goal":"revised"}"#).unwrap();
    cli.ok(&[
        "amend",
        &node,
        "--as",
        &root,
        "--contract",
        contract.to_str().unwrap(),
    ]);
    let base = [
        "report",
        &node,
        "--as",
        &node,
        "--attempt",
        "1",
        "--status",
        "done",
        "--summary",
        "done",
        "--contract-version",
    ];
    let mut stale = base.to_vec();
    stale.push("1");
    error(&cli.run(&stale), 5, "CONFLICT");
    let mut current = base.to_vec();
    current.push("2");
    cli.ok(&current);
}
