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

    fn finish_async(&self, child: Child) -> (i32, Value) {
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

    fn db(&self) -> Connection {
        Connection::open(self.dir.path().join("villv.db")).unwrap()
    }
}

fn sample_policy() -> Value {
    json!({
        "tier_order": ["light", "standard", "strong"],
        "providers": {
            "provider-a": { "denylist": ["*blocked-preview*"] },
            "provider-b": { "allowlist": ["model-b-strong"] },
            "provider-c": { "disabled": true }
        },
        "resources": {
            "mr-slot": { "capacity": 1 },
            "heavy-build": { "capacity": 1 },
            "global-worker": { "capacity": 2 },
            "fast-worker": {
                "provider": "provider-a",
                "model": "model-fast",
                "quota_group": "family-a",
                "tier": "light",
                "quota_class": "renewable",
                "capacity": 4,
                "disallowed_roles": ["code_review"],
                "options": { "effort": "medium" }
            },
            "strong-a": {
                "provider": "provider-a",
                "model": "model-strong-a",
                "quota_group": "family-a",
                "tier": "strong",
                "quota_class": "renewable",
                "capacity": 4,
                "options": { "effort": "medium" }
            },
            "strong-b": {
                "provider": "provider-b",
                "model": "model-b-strong",
                "quota_group": "family-b",
                "tier": "strong",
                "quota_class": "renewable",
                "capacity": 2,
                "options": { "effort": "high" }
            },
            "scarce-strong": {
                "provider": "provider-a",
                "model": "model-scarce",
                "tier": "strong",
                "quota_class": "scarce",
                "capacity": 1
            },
            "blocked-preview": {
                "provider": "provider-a",
                "model": "x-blocked-preview-1",
                "tier": "strong",
                "capacity": 2
            },
            "disabled-prov-res": {
                "provider": "provider-c",
                "model": "model-c",
                "tier": "strong",
                "capacity": 2
            }
        },
        "roles": {
            "implementer": {
                "min_tier": "light",
                "prefer": [["fast-worker"], ["strong-a"]],
                "allow_scarce": false,
                "on_exhausted": "pause_wait"
            },
            "code_review": {
                "min_tier": "strong",
                "prefer": [["disabled-prov-res"], ["blocked-preview"], ["scarce-strong"], ["strong-a"], ["strong-b"], ["fast-worker"]],
                "allow_scarce": false,
                "on_exhausted": "pause_wait"
            }
        }
    })
}

#[test]
fn policy_validation_root_gate_and_active_lease_protection() {
    let c = Cli::new();
    let (_run, root) = c.init();
    let child = c.ok(&["spawn", &root, "--goal", "worker", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let attempt = c.ok(&["resume", &child, "--attempt", "0", "--as", &child])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();

    // Non-root cannot set policy
    c.err_stdin(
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
        &sample_policy().to_string(),
        3,
        "GUARDRAIL_VIOLATION",
    );

    // Allowlist XOR denylist rejected on provider
    let bad_prov = json!({
        "providers": { "p": { "allowlist": ["a"], "denylist": ["b"] } }
    });
    c.err_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &bad_prov.to_string(),
        2,
        "USAGE_ERROR",
    );

    // Allowlist XOR denylist rejected on resource roles
    let bad_role_filter = json!({
        "resources": {
            "r1": { "capacity": 1, "allowed_roles": ["a"], "disallowed_roles": ["b"] }
        }
    });
    c.err_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &bad_role_filter.to_string(),
        2,
        "USAGE_ERROR",
    );

    // Unknown field rejected (deny_unknown_fields)
    let unknown_field = json!({ "unknown_top": 1 });
    c.err_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &unknown_field.to_string(),
        2,
        "USAGE_ERROR",
    );

    // Valid policy set succeeds
    let set = c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &sample_policy().to_string(),
    );
    assert_eq!(set["provider_count"], 3);
    assert_eq!(set["resource_count"], 9);
    assert_eq!(set["role_count"], 2);

    // Acquire lease on mr-slot
    c.ok(&[
        "resource", "acquire", "mr-slot", "--for", &child, "--as", &root,
    ]);

    // Attempting to remove mr-slot while leased fails with CONFLICT (exit 5)
    let without_mr = json!({
        "resources": { "heavy-build": { "capacity": 1 } }
    });
    c.err_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &without_mr.to_string(),
        5,
        "CONFLICT",
    );

    // Cooldown preserved across policy update unless --reset-health is passed
    c.ok(&[
        "resource",
        "cooldown",
        "mr-slot",
        "--for",
        "30m",
        "--reason",
        "maintenance",
        "--as",
        &root,
    ]);
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &sample_policy().to_string(),
    );
    let st = c.ok(&["resource", "status", "--resource", "mr-slot"]);
    assert_eq!(st["resources"][0]["health"], "cooldown");

    let reset = c.ok_stdin(
        &[
            "resource",
            "set",
            "--file",
            "-",
            "--reset-health",
            "--as",
            &root,
        ],
        &sample_policy().to_string(),
    );
    assert_eq!(reset["cleared_cooldowns"], 1);
    let st2 = c.ok(&["resource", "status", "--resource", "mr-slot"]);
    assert_eq!(st2["resources"][0]["health"], "available");
}

#[test]
fn scenario_1_cross_subtree_global_wip_cap_and_run_active_nodes() {
    let c = Cli::new();
    let (_run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &sample_policy().to_string(),
    );

    let lead_a = c.ok(&["spawn", &root, "--goal", "lead A", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let lead_b = c.ok(&["spawn", &root, "--goal", "lead B", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let att_a = c.ok(&["resume", &lead_a, "--attempt", "0", "--as", &lead_a])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();
    let att_b = c.ok(&["resume", &lead_b, "--attempt", "0", "--as", &lead_b])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();

    let w1 = c.ok(&[
        "spawn",
        &lead_a,
        "--goal",
        "w1",
        "--as",
        &lead_a,
        "--attempt",
        &att_a,
    ])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let w2 = c.ok(&[
        "spawn",
        &lead_b,
        "--goal",
        "w2",
        "--as",
        &lead_b,
        "--attempt",
        &att_b,
    ])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let w3 = c.ok(&[
        "spawn",
        &lead_b,
        "--goal",
        "w3",
        "--as",
        &lead_b,
        "--attempt",
        &att_b,
    ])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Pre-dispatch acquisition from sibling subtrees against shared global-worker (capacity 2)
    c.ok(&[
        "resource",
        "acquire",
        "global-worker",
        "--for",
        &w1,
        "--as",
        &lead_a,
        "--attempt",
        &att_a,
    ]);
    c.ok(&[
        "resource",
        "acquire",
        "global-worker",
        "--for",
        &w2,
        "--as",
        &lead_b,
        "--attempt",
        &att_b,
    ]);
    // 3rd worker across subtrees hits CAPACITY_EXHAUSTED
    let err = c.err(
        &[
            "resource",
            "acquire",
            "global-worker",
            "--for",
            &w3,
            "--as",
            &lead_b,
            "--attempt",
            &att_b,
        ],
        3,
        "CAPACITY_EXHAUSTED",
    );
    assert_eq!(err["details"]["effective_capacity"], 2);

    // Resume w1 & w2 and verify run_active_nodes in vlv next (lead_a + lead_b + w1 + w2 = 4)
    c.ok(&["resume", &w1, "--attempt", "0", "--as", &w1]);
    c.ok(&["resume", &w2, "--attempt", "0", "--as", &w2]);
    let next_root = c.ok(&["next", &root]);
    assert_eq!(next_root["run_active_nodes"], 4);
}

#[test]
fn scenario_2_quota_group_cooldown_and_probing_cap_one_anti_thundering_herd() {
    let c = Cli::new();
    let (run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &sample_policy().to_string(),
    );

    let w1 = c.ok(&["spawn", &root, "--goal", "w1", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let w2 = c.ok(&["spawn", &root, "--goal", "w2", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let att1 = c.ok(&["resume", &w1, "--attempt", "0", "--as", &w1])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();
    let att2 = c.ok(&["resume", &w2, "--attempt", "0", "--as", &w2])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();

    // Strict duration / timestamp validation
    c.err(
        &[
            "resource",
            "cooldown",
            "fast-worker",
            "--for",
            "0s",
            "--reason",
            "bad",
            "--as",
            &w1,
            "--attempt",
            &att1,
        ],
        2,
        "USAGE_ERROR",
    );
    c.err(
        &[
            "resource",
            "cooldown",
            "fast-worker",
            "--until",
            "2020-01-01T00:00:00Z",
            "--reason",
            "past",
            "--as",
            &w1,
            "--attempt",
            &att1,
        ],
        2,
        "USAGE_ERROR",
    );
    c.err(
        &[
            "resource",
            "cooldown",
            "fast-worker",
            "--reason",
            "missing time",
            "--as",
            &w1,
            "--attempt",
            &att1,
        ],
        2,
        "USAGE_ERROR",
    );

    // Cooldown fast-worker with --scope auto -> cools shared quota_group "family-a" (both fast-worker and strong-a)
    let cd = c.ok(&[
        "resource",
        "cooldown",
        "fast-worker",
        "--for",
        "2h22m",
        "--reason",
        "429 quota",
        "--as",
        &w1,
        "--attempt",
        &att1,
    ]);
    assert_eq!(cd["scope_type"], "quota_group");
    assert_eq!(cd["scope_id"], "family-a");

    // Both fast-worker and strong-a are in cooldown
    c.err(
        &[
            "resource",
            "acquire",
            "strong-a",
            "--as",
            &w2,
            "--attempt",
            &att2,
        ],
        3,
        "RESOURCE_COOLDOWN",
    );

    // Non-root cannot recover unexpired cooldown
    c.err(
        &[
            "resource",
            "recover",
            "family-a",
            "--scope",
            "quota-group",
            "--as",
            &w1,
            "--attempt",
            &att1,
        ],
        3,
        "GUARDRAIL_VIOLATION",
    );

    // Simulate cooldown expiry by moving cooldown_until into the past
    let db = c.db();
    db.execute(
        "UPDATE resource_cooldowns SET cooldown_until = '2020-01-01T00:00:00.000Z' WHERE run_id = ?1",
        params![run],
    )
    .unwrap();
    drop(db);

    // Both resources now read-time evaluate as probing with effective_capacity = 1
    let st = c.ok(&["resource", "status"]);
    let fast = st["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["resource_id"] == "fast-worker")
        .unwrap();
    let strong = st["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["resource_id"] == "strong-a")
        .unwrap();
    assert_eq!(fast["health"], "probing");
    assert_eq!(fast["effective_capacity"], 1);
    assert_eq!(strong["health"], "probing");
    assert_eq!(strong["effective_capacity"], 1);

    // Worker 1 acquires 1 probe lease on fast-worker -> succeeds
    c.ok(&[
        "resource",
        "acquire",
        "fast-worker",
        "--as",
        &w1,
        "--attempt",
        &att1,
    ]);
    // Worker 2 tries strong-a in the SAME probing quota_group -> blocked (cap=1 across scope!)
    c.err(
        &[
            "resource",
            "acquire",
            "strong-a",
            "--as",
            &w2,
            "--attempt",
            &att2,
        ],
        3,
        "CAPACITY_EXHAUSTED",
    );

    // Non-root CAN recover once in probing state!
    let rec = c.ok(&[
        "resource",
        "recover",
        "fast-worker",
        "--reason",
        "probe succeeded",
        "--as",
        &w1,
        "--attempt",
        &att1,
    ]);
    assert_eq!(rec["cleared_from"], "probing");
    assert_eq!(rec["health_state"], "available");

    // Full capacity restored -> Worker 2 can now acquire strong-a
    c.ok(&[
        "resource",
        "acquire",
        "strong-a",
        "--as",
        &w2,
        "--attempt",
        &att2,
    ]);

    // Regression M1: explicit --scope resource cooldown on a resource with quota_group is cleared by default --scope auto recover
    c.ok(&[
        "resource",
        "cooldown",
        "fast-worker",
        "--scope",
        "resource",
        "--for",
        "1h",
        "--reason",
        "single resource limit",
        "--as",
        &root,
    ]);
    let rec_m1 = c.ok(&["resource", "recover", "fast-worker", "--as", &root]);
    assert_eq!(rec_m1["scope_type"], "resource");
    assert_eq!(rec_m1["scope_id"], "fast-worker");
    assert_eq!(rec_m1["already_available"], false);
    let st_m1 = c.ok(&["resource", "status", "--resource", "fast-worker"]);
    assert_eq!(st_m1["resources"][0]["health"], "available");

    // Regression M2: resource set --reset-health emits resource_recovered so trace closes cooldown_intervals
    c.ok(&[
        "resource",
        "cooldown",
        "strong-b",
        "--scope",
        "resource",
        "--for",
        "1h",
        "--reason",
        "reset test",
        "--as",
        &root,
    ]);
    c.ok_stdin(
        &[
            "resource",
            "set",
            "--file",
            "-",
            "--reset-health",
            "--as",
            &root,
        ],
        &sample_policy().to_string(),
    );
    let tr_m2 = c.ok(&["trace", "--run", &run]);
    assert_eq!(tr_m2["summary"]["resources"]["active_cooldowns"], 0);
    let intervals = tr_m2["summary"]["resources"]["cooldown_intervals"]
        .as_array()
        .unwrap();
    assert!(
        intervals.iter().all(|i| i["ended_at"].is_string()),
        "all cooldown intervals must be closed after --reset-health: {intervals:?}"
    );
}

#[test]
fn scenario_3_atomic_select_also_and_terminal_auto_release() {
    let c = Cli::new();
    let (_run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &sample_policy().to_string(),
    );

    let n_done = c.ok(&["spawn", &root, "--goal", "done child", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let n_fail = c.ok(&["spawn", &root, "--goal", "fail child", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let n_cancel = c.ok(&["spawn", &root, "--goal", "cancel child", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Atomic select --acquire --also mr-slot for pending child n_done
    let sel = c.ok(&[
        "resource",
        "select",
        "--role",
        "implementer",
        "--acquire",
        "--for",
        &n_done,
        "--also",
        "mr-slot",
        "--as",
        &root,
    ]);
    assert_eq!(sel["selected"]["resource_id"], "fast-worker");
    assert_eq!(sel["leases"].as_array().unwrap().len(), 2);

    // Second child requesting --also mr-slot fails atomically (zero leases written for n_fail!)
    c.err(
        &[
            "resource",
            "select",
            "--role",
            "implementer",
            "--acquire",
            "--for",
            &n_fail,
            "--also",
            "mr-slot",
            "--as",
            &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    let st_fail = c.ok(&["resource", "status", "--node", &n_fail]);
    assert_eq!(st_fail["resources"].as_array().unwrap().len(), 0);

    // n_done claims and reports done -> leases auto-released!
    let att_done = c.ok(&["resume", &n_done, "--attempt", "0", "--as", &n_done])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();
    let rep = c.ok(&[
        "report",
        &n_done,
        "--status",
        "done",
        "--summary",
        "finished",
        "--attempt",
        &att_done,
        "--contract-version",
        "1",
        "--as",
        &n_done,
    ]);
    assert_eq!(rep["released_leases"].as_array().unwrap().len(), 2);

    // Now n_fail can acquire mr-slot + heavy-build, explicitly release heavy-build, then fail -> mr-slot auto-released!
    c.ok(&[
        "resource",
        "acquire",
        "mr-slot",
        "heavy-build",
        "--for",
        &n_fail,
        "--as",
        &root,
    ]);
    let rel = c.ok(&[
        "resource",
        "release",
        "heavy-build",
        "--for",
        &n_fail,
        "--as",
        &root,
    ]);
    assert_eq!(rel["released_leases"].as_array().unwrap().len(), 1);

    let failed = c.ok(&["fail", &n_fail, "--reason", "crashed", "--as", &root]);
    assert_eq!(failed["released_leases"].as_array().unwrap().len(), 1);

    // n_cancel acquires mr-slot, then root cancels -> auto-released!
    c.ok(&[
        "resource", "acquire", "mr-slot", "--for", &n_cancel, "--as", &root,
    ]);
    let cancelled = c.ok(&["cancel", &n_cancel, "--reason", "aborted", "--as", &root]);
    assert_eq!(cancelled["released_leases"].as_array().unwrap().len(), 1);

    // mr-slot is completely free again
    let st = c.ok(&["resource", "status", "--resource", "mr-slot"]);
    assert_eq!(st["resources"][0]["active_leases"], 0);
    assert_eq!(st["resources"][0]["available_slots"], 1);
}

#[test]
fn scenario_4_role_capability_floor_and_heterogeneous_exclusion() {
    let c = Cli::new();
    let (_run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &sample_policy().to_string(),
    );

    // code_review skips disabled-prov-res (provider_disabled), blocked-preview (provider_denylist),
    // scarce-strong (scarce_disallowed), and selects strong-a
    let sel1 = c.ok(&["resource", "select", "--role", "code_review"]);
    assert_eq!(sel1["selected"]["resource_id"], "strong-a");
    let skipped1: Vec<&str> = sel1["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["reason"].as_str().unwrap())
        .collect();
    assert_eq!(
        skipped1,
        vec![
            "provider_disabled",
            "provider_denylist",
            "scarce_disallowed"
        ]
    );

    // Exclude strong-a's model for heterogeneous review -> selects strong-b
    let sel2 = c.ok(&[
        "resource",
        "select",
        "--role",
        "code_review",
        "--exclude-model",
        "model-strong-a",
    ]);
    assert_eq!(sel2["selected"]["resource_id"], "strong-b");

    // Put provider-b in cooldown -> code_review MUST NOT downgrade to fast-worker (light / disallowed_roles)
    c.ok(&[
        "resource",
        "cooldown",
        "provider-b",
        "--scope",
        "provider",
        "--for",
        "1h",
        "--reason",
        "weekly quota",
        "--as",
        &root,
    ]);
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "code_review",
            "--exclude-model",
            "model-strong-a",
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(err["details"]["on_exhausted"], "pause_wait");
    assert!(err["details"]["next_cooldown_expiry"].is_string());
    let skipped_reasons: Vec<(&str, &str)> = err["details"]["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["resource_id"].as_str().unwrap(),
                s["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(skipped_reasons.contains(&("strong-a", "excluded_model")));
    assert!(skipped_reasons.contains(&("strong-b", "cooldown")));
    assert!(skipped_reasons.contains(&("fast-worker", "role_denylist")));
}

#[test]
fn trace_resources_and_v3_v4_readonly_compatibility() {
    // 1. v5 run with resource leases, cooldowns, recovery, and 1 unleased claimed leaf
    let c5 = Cli::new();
    let (run5, root5) = c5.init();
    c5.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root5],
        &sample_policy().to_string(),
    );
    let leased_leaf = c5.ok(&["spawn", &root5, "--goal", "leased leaf", "--as", &root5])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let unleased_leaf = c5.ok(&["spawn", &root5, "--goal", "unleased leaf", "--as", &root5])
        ["node_id"]
        .as_str()
        .unwrap()
        .to_owned();

    c5.ok(&[
        "resource",
        "acquire",
        "mr-slot",
        "--for",
        &leased_leaf,
        "--as",
        &root5,
    ]);
    let att_l = c5.ok(&[
        "resume",
        &leased_leaf,
        "--attempt",
        "0",
        "--as",
        &leased_leaf,
    ])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();
    c5.ok(&[
        "report",
        &leased_leaf,
        "--status",
        "done",
        "--summary",
        "ok",
        "--attempt",
        &att_l,
        "--contract-version",
        "1",
        "--as",
        &leased_leaf,
    ]);

    let att_u = c5.ok(&[
        "resume",
        &unleased_leaf,
        "--attempt",
        "0",
        "--as",
        &unleased_leaf,
    ])["attempt"]
        .as_u64()
        .unwrap()
        .to_string();
    c5.ok(&[
        "report",
        &unleased_leaf,
        "--status",
        "done",
        "--summary",
        "ok",
        "--attempt",
        &att_u,
        "--contract-version",
        "1",
        "--as",
        &unleased_leaf,
    ]);

    c5.ok(&[
        "resource", "cooldown", "mr-slot", "--for", "10m", "--reason", "test cd", "--as", &root5,
    ]);
    c5.ok(&["resource", "recover", "mr-slot", "--as", &root5]);

    let (code4, env5) = c5.run(&["trace", "--run", &run5], None);
    assert_eq!(code4, 0);
    let tr5 = &env5["data"];
    assert_eq!(tr5["source"]["schema_version"], 5);
    assert_eq!(tr5["summary"]["resources"]["unleased_claimed_leaves"], 1);
    assert_eq!(
        tr5["summary"]["resources"]["cooldown_intervals"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let mr_stats = tr5["summary"]["resources"]["per_resource"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["resource_id"] == "mr-slot")
        .unwrap();
    assert_eq!(mr_stats["peak_leases"], 1);
    assert_eq!(mr_stats["total_acquisitions"], 1);
    assert_eq!(mr_stats["cooldown_count"], 1);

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
        &["resource", "status", "--resource", "missing"],
        4,
        "NOT_FOUND",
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
    let preview = c4.ok(&["resource", "select", "--role", "legacy-role"]);
    assert_eq!(preview["selected"]["resource_id"], "legacy-slot");
    let excluded = c4.err(
        &[
            "resource",
            "select",
            "--role",
            "legacy-role",
            "--exclude",
            "legacy-slot",
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(
        excluded["details"]["skipped"],
        json!([
            {"resource_id": "legacy-slot", "reason": "excluded_resource"},
            {"resource_id": "legacy-model", "reason": "not_found"}
        ])
    );
    let (code4, env4) = c4.run(&["trace", "--run", "run1"], None);
    assert_eq!(code4, 0, "{env4}");
    assert_eq!(env4["data"]["source"]["schema_version"], 4);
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
        .any(|node| node["id"] == "resource_acquired" && node["count"] == 1));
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

#[test]
fn grouped_preference_uses_eligible_representatives_and_logical_ids() {
    let c = Cli::new();
    let (_, root) = c.init();
    let policy = json!({
        "quota_groups": {"shared": {"weight": 3}},
        "providers": {"z": {}, "a": {}},
        "resources": {
            "first": {"provider": "z", "model": "dispatch-z", "model_id": "logical",
                      "quota_group": "shared", "cost_factor": 2, "capacity": 1},
            "second": {"provider": "a", "model": "dispatch-a", "model_id": "logical",
                       "quota_group": "shared", "capacity": 1},
            "fallback": {"model": "dispatch-fallback", "capacity": 1}
        },
        "roles": {
            "review": {"prefer": [["first", "second"], ["fallback"]],
                       "recommended_effort": "medium",
                       "effort_overrides": {"second": "high"}}
        }
    });
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &policy.to_string(),
    );

    let status = c.ok(&["resource", "status"]);
    assert_eq!(status["quota_groups"], json!({"shared": {"weight": 3.0}}));
    assert_eq!(status["providers"][0]["provider_id"], "a");
    assert_eq!(status["providers"][1]["provider_id"], "z");
    assert!(status["providers"][0].get("priority").is_none());
    let role = &status["roles"][0];
    assert_eq!(role["prefer"], policy["roles"]["review"]["prefer"]);
    assert_eq!(role["effort_overrides"], json!({"second": "high"}));
    assert!(role.get("heterogeneous").is_none());
    assert!(role.get("resolved_prefer").is_none());
    let first = c.ok(&["resource", "status", "--resource", "first"]);
    assert_eq!(first["resources"][0]["cost_factor"], 2.0);
    assert_eq!(first["resources"][0]["model_id"], "logical");

    // Both resources are eligible. The first declared representative is used, even
    // though its provider sorts later and its cost is higher than its pool peer.
    let choice = c.ok(&[
        "resource",
        "select",
        "--role",
        "review",
        "--exclude-model",
        "dispatch-z",
        "--acquire",
        "--as",
        &root,
    ]);
    assert_eq!(choice["selected"]["resource_id"], "first");
    assert_eq!(choice["selected"]["model"], "dispatch-z");
    assert_eq!(choice["selected"]["model_id"], "logical");
    assert_eq!(choice["recommended_effort"], "medium");
    assert_eq!(choice["skipped"], json!([]));

    // An ineligible first entry must not hide an eligible peer in the same pool.
    let choice = c.ok(&["resource", "select", "--role", "review"]);
    assert_eq!(choice["selected"]["resource_id"], "second");
    assert_eq!(choice["recommended_effort"], "high");
    assert_eq!(choice["skipped"][0]["resource_id"], "first");

    // A logical exclusion skips both provider-specific aliases at once.
    let choice = c.ok(&[
        "resource",
        "select",
        "--role",
        "review",
        "--exclude-model",
        "logical",
    ]);
    assert_eq!(choice["selected"]["resource_id"], "fallback");
    assert_eq!(choice["selected"]["model_id"], "dispatch-fallback");
    assert_eq!(choice["recommended_effort"], "medium");
    assert_eq!(
        choice["skipped"],
        json!([
            {"resource_id": "first", "reason": "excluded_model"},
            {"resource_id": "second", "reason": "excluded_model"}
        ])
    );
}

#[test]
fn v5_policy_rejects_legacy_fields_and_invalid_routing_values() {
    let c = Cli::new();
    let (_, root) = c.init();
    let base = json!({
        "resources": {"r1": {"model": "dispatch", "capacity": 1}},
        "roles": {"worker": {"prefer": [["r1"]]}}
    });
    let mut cases = Vec::new();
    for prefer in [
        json!(["r1"]),
        json!([["dispatch"]]),
        json!([["r1"], ["r1"]]),
        json!([["r1", "r1"]]),
    ] {
        let mut policy = base.clone();
        policy["roles"]["worker"]["prefer"] = prefer;
        cases.push(policy);
    }

    for (path, value) in [
        ("/roles/worker/recommended_effort", json!("   ")),
        ("/roles/worker/heterogeneous", json!(true)),
        ("/roles/worker/effort_overrides", json!({"missing": "high"})),
        ("/roles/worker/effort_overrides", json!({"r1": "  "})),
        ("/resources/r1/model_id", json!("   ")),
        ("/resources/r1/cost_factor", json!(0)),
        ("/resources/r1/cost_factor", json!(-2.5)),
        ("/resources/r1/cost_factor", Value::Null),
    ] {
        let (object, key) = path.rsplit_once('/').unwrap();
        let mut policy = base.clone();
        policy.pointer_mut(object).unwrap()[key] = value;
        cases.push(policy);
    }

    cases.push(json!({"providers": {"p": {"priority": 10}}}));
    cases.push(json!({"quota_groups": {"g": {"weight": -1}}}));
    cases.push(json!({"quota_groups": {"g": {}}}));
    cases.push(json!({"quota_groups": {"g": {"weight": 1, "extra": 1}}}));
    cases.push(json!({"quota_groups": {"  ": {"weight": 1}}}));
    for policy in cases {
        c.err_stdin(
            &["resource", "set", "--file", "-", "--as", &root],
            &policy.to_string(),
            2,
            "USAGE_ERROR",
        );
    }
}

#[test]
fn select_skips_a_representative_whose_bundle_cannot_be_acquired() {
    let c = Cli::new();
    let (_, root) = c.init();
    let policy = json!({
        "resources": {
            "held": {"capacity": 2, "quota_group": "shared"},
            "peer": {"capacity": 1, "quota_group": "shared"},
            "slot": {"capacity": 1}
        },
        "roles": {"worker": {"prefer": [["held", "peer"]],
                              "effort_overrides": {"peer": "high"}}}
    });
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &policy.to_string(),
    );
    c.ok(&["resource", "acquire", "held", "--as", &root]);

    for wait in [false, true] {
        let mut args = vec![
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--also",
            "slot",
            "--as",
            &root,
        ];
        if wait {
            args.push("--wait");
        }
        let selected = c.ok(&args);
        assert_eq!(selected["selected"]["resource_id"], "peer");
        assert_eq!(selected["recommended_effort"], "high");
        assert_eq!(selected["skipped"][0]["resource_id"], "held");
        assert_eq!(selected["skipped"][0]["reason"], "holder_lease");
        let leases = selected["leases"].as_array().unwrap();
        assert_eq!(leases.len(), 2);
        assert_eq!(leases[0]["resource_id"], "peer");
        assert_eq!(leases[1]["resource_id"], "slot");
        assert_eq!(selected.get("waited_ms").is_some(), wait);
        c.ok(&["resource", "release", "peer", "slot", "--as", &root]);
    }
}

#[test]
fn resource_pool_edge_case_regressions() {
    let c = Cli::new();
    c.ok(&["init", "--goal", "edge cases", "--max-depth", "2"]);

    // F7: Blank ResourceDefInput optional strings (quota_group, provider, model, quota_class) are rejected
    for field in ["provider", "model", "quota_group", "quota_class"] {
        let mut r = json!({"capacity": 1});
        r[field] = json!("  ");
        let p = json!({ "resources": { "r1": r } });
        c.err_stdin(
            &["resource", "set", "--file", "-", "--as", "n1"],
            &serde_json::to_string(&p).unwrap(),
            2,
            "USAGE_ERROR",
        );
    }

    let policy = json!({
        "providers": { "prov-a": {} },
        "resources": {
            "slot": { "capacity": 1 },
            "r1": { "provider": "prov-a", "model": "m1", "quota_group": "qg-a", "tier": "strong", "capacity": 2 },
            "r2": { "provider": "prov-a", "model": "m2", "quota_group": "qg-a", "tier": "strong", "capacity": 2 },
            "r-old": { "provider": "prov-a", "model": "m3", "quota_group": "qg-old", "tier": "light", "capacity": 1 }
        },
        "roles": {
            "worker": { "prefer": [["r1"], ["r2"]], "on_exhausted": "pause_wait" }
        }
    });
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", "n1"],
        &serde_json::to_string(&policy).unwrap(),
    );

    // F1: Cooldown timestamps past year 9999 are rejected with USAGE_ERROR (never brick DB)
    c.err(
        &[
            "resource", "cooldown", "r1", "--for", "9999999d", "--reason", "too far", "--as", "n1",
        ],
        2,
        "USAGE_ERROR",
    );
    c.err(
        &[
            "resource",
            "cooldown",
            "r1",
            "--until",
            "9999-12-31T23:59:59.999-12:00",
            "--reason",
            "tz overflow",
            "--as",
            "n1",
        ],
        2,
        "USAGE_ERROR",
    );
    c.ok(&["resource", "status"]);

    // F2a: Provider-scoped cooldown can be recovered via resource ID with --scope auto
    c.ok(&[
        "resource",
        "cooldown",
        "prov-a",
        "--scope",
        "provider",
        "--for",
        "30m",
        "--reason",
        "prov limit",
        "--as",
        "n1",
    ]);
    let rec_prov = c.ok(&["resource", "recover", "r1", "--as", "n1"]);
    assert_eq!(rec_prov["scope_type"], "provider");
    assert_eq!(rec_prov["scope_id"], "prov-a");
    assert_eq!(rec_prov["already_available"], false);
    assert_eq!(
        c.ok(&["resource", "status", "--resource", "r1"])["resources"][0]["health"],
        "available"
    );

    // F2b: Existing resource-scoped cooldown does NOT hijack --scope auto cooldown away from quota_group
    c.ok(&[
        "resource", "cooldown", "r1", "--scope", "resource", "--for", "5m", "--reason", "single",
        "--as", "n1",
    ]);
    let cd_qg = c.ok(&[
        "resource",
        "cooldown",
        "r1",
        "--for",
        "20m",
        "--reason",
        "shared 429",
        "--as",
        "n1",
    ]);
    assert_eq!(cd_qg["scope_type"], "quota_group");
    assert_eq!(cd_qg["scope_id"], "qg-a");
    assert_eq!(
        c.ok(&["resource", "status", "--resource", "r2"])["resources"][0]["health"],
        "cooldown"
    );
    c.ok(&[
        "resource", "recover", "r1", "--scope", "resource", "--as", "n1",
    ]);
    c.ok(&[
        "resource",
        "recover",
        "qg-a",
        "--scope",
        "quota-group",
        "--as",
        "n1",
    ]);

    // F4: select --acquire --also <cooled_slot> reports the blocking slot's cooldown_until as next_cooldown_expiry
    let slot_cd = c.ok(&[
        "resource",
        "cooldown",
        "slot",
        "--for",
        "30m",
        "--reason",
        "slot busy",
        "--as",
        "n1",
    ]);
    let slot_until = slot_cd["cooldown_until"].as_str().unwrap().to_owned();
    let (sel_code, sel_env) = c.run(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--also",
            "slot",
            "--as",
            "n1",
        ],
        None,
    );
    assert_eq!(sel_code, 3);
    assert_eq!(sel_env["error"]["code"], "RESOURCE_EXHAUSTED");
    assert_eq!(sel_env["error"]["details"]["blocked_by"], "slot");
    assert_eq!(
        sel_env["error"]["details"]["next_cooldown_expiry"],
        slot_until
    );
    c.ok(&["resource", "recover", "slot", "--as", "n1"]);

    // F3: Removing a cooled resource/quota_group via resource set (without --reset-health) prunes orphaned cooldowns
    c.ok(&[
        "resource", "cooldown", "r-old", "--for", "30m", "--reason", "old qg", "--as", "n1",
    ]);
    let mut trimmed = policy.clone();
    trimmed["resources"]
        .as_object_mut()
        .unwrap()
        .remove("r-old");
    let set_out = c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", "n1"],
        &serde_json::to_string(&trimmed).unwrap(),
    );
    assert_eq!(set_out["cleared_cooldowns"], 1);
    assert_eq!(
        c.ok(&["resource", "status"])["cooldowns"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let tr_f3 = c.ok(&["trace", "--run", "run1"]);
    assert_eq!(tr_f3["summary"]["resources"]["active_cooldowns"], 0);
    assert!(tr_f3["summary"]["resources"]["cooldown_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .all(|ci| !ci["ended_at"].is_null()));

    // F5: trace evaluates data.resources[] at snapshot cutoff (deterministic even after cooldown wall-clock expiry)
    c.ok(&[
        "resource", "cooldown", "r1", "--scope", "resource", "--for", "60ms", "--reason", "short",
        "--as", "n1",
    ]);
    std::thread::sleep(std::time::Duration::from_millis(90));
    let tr_a = c.ok(&["trace", "--run", "run1"]);
    let tr_b = c.ok(&["trace", "--run", "run1"]);
    let res_a = tr_a["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["resource_id"] == "r1")
        .unwrap();
    let res_b = tr_b["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["resource_id"] == "r1")
        .unwrap();
    assert_eq!(res_a["health"], "cooldown");
    assert_eq!(res_a, res_b);
    c.ok(&[
        "resource", "recover", "r1", "--scope", "resource", "--as", "n1",
    ]);

    // F6: Pre-dispatch acquire -> rollback release -> later unleased claim counts as unleased_claimed_leaves
    let n2 = c.ok(&["spawn", "n1", "--goal", "rolled back leaf", "--as", "n1"])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.ok(&["resource", "acquire", "r2", "--for", &n2, "--as", "n1"]);
    c.ok(&["resource", "release", "--all", "--for", &n2, "--as", "n1"]);
    let res_n2 = c.ok(&["resume", &n2, "--attempt", "0", "--as", &n2]);
    let att_n2 = res_n2["attempt"].as_u64().unwrap().to_string();
    let cv_n2 = res_n2["contract_version"].as_u64().unwrap().to_string();
    c.ok(&[
        "report",
        &n2,
        "--status",
        "done",
        "--summary",
        "done unleased",
        "--attempt",
        &att_n2,
        "--contract-version",
        &cv_n2,
        "--as",
        &n2,
    ]);
    let tr_f6 = c.ok(&["trace", "--run", "run1"]);
    assert_eq!(tr_f6["summary"]["resources"]["unleased_claimed_leaves"], 1);
}

fn wait_test_policy() -> Value {
    json!({
        "providers": { "p": {} },
        "resources": {
            "heavy-build": { "capacity": 1 },
            "slot": { "provider": "p", "capacity": 1 },
            "busy": { "capacity": 1 },
            "cooled": { "capacity": 1 },
            "primary": { "provider": "p", "model": "m", "tier": "strong", "capacity": 1 }
        },
        "roles": {
            "worker": { "min_tier": "strong", "prefer": [["primary"]], "on_exhausted": "pause_wait" },
            "worker_escalate": { "min_tier": "strong", "prefer": [["primary"]], "on_exhausted": "escalate" }
        }
    })
}

#[test]
fn resource_wait_subprocess_smoke_acquire_and_select_also() {
    let c = Cli::new();
    let (_run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &wait_test_policy().to_string(),
    );
    let holder_a = c.ok(&["spawn", &root, "--goal", "a", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let holder_b = c.ok(&["spawn", &root, "--goal", "b", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // acquire --wait succeeds with waited_ms after another process releases the slot.
    c.ok(&[
        "resource",
        "acquire",
        "heavy-build",
        "--for",
        &holder_a,
        "--as",
        &root,
    ]);
    let waiter = c.spawn_async(&[
        "resource",
        "acquire",
        "heavy-build",
        "--for",
        &holder_b,
        "--wait",
        "--as",
        &root,
    ]);
    thread::sleep(Duration::from_millis(150));
    c.ok(&[
        "resource",
        "release",
        "heavy-build",
        "--for",
        &holder_a,
        "--as",
        &root,
    ]);
    let (code, env) = c.finish_async(waiter);
    assert_eq!(code, 0, "acquire --wait failed: {env}");
    assert_eq!(env["ok"], true);
    assert!(env["data"]["waited_ms"].is_u64());
    assert_eq!(env["data"]["holder_node_id"], holder_b);
    let leases = env["data"]["leases"].as_array().unwrap();
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0]["resource_id"], "heavy-build");

    // select --acquire --also --wait succeeds atomically with waited_ms after the
    // holder releases both resources (synchronized unit tests cover partial-release blocking).
    c.ok(&[
        "resource", "acquire", "primary", "slot", "--for", &holder_a, "--as", &root,
    ]);
    let waiter = c.spawn_async(&[
        "resource",
        "select",
        "--role",
        "worker",
        "--acquire",
        "--for",
        &holder_b,
        "--also",
        "slot",
        "--wait",
        "--as",
        &root,
    ]);
    thread::sleep(Duration::from_millis(150));
    c.ok(&[
        "resource", "release", "primary", "slot", "--for", &holder_a, "--as", &root,
    ]);
    let (code, env) = c.finish_async(waiter);
    assert_eq!(code, 0, "select --wait failed: {env}");
    assert_eq!(env["ok"], true);
    assert!(env["data"]["waited_ms"].is_u64());
    assert_eq!(env["data"]["selected"]["resource_id"], "primary");
    assert_eq!(env["data"]["leases"].as_array().unwrap().len(), 2);
    let status = c.ok(&["resource", "status", "--node", &holder_b]);
    let leased: Vec<&str> = status["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["resource_id"].as_str().unwrap())
        .collect();
    assert!(leased.contains(&"primary") && leased.contains(&"slot"));
}

#[test]
fn resource_wait_fail_fast_subprocess_controls() {
    let c = Cli::new();
    let (_run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &wait_test_policy().to_string(),
    );
    let busy_holder = c.ok(&["spawn", &root, "--goal", "busy", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let waiter = c.ok(&["spawn", &root, "--goal", "waiter", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.ok(&[
        "resource",
        "acquire",
        "busy",
        "--for",
        &busy_holder,
        "--as",
        &root,
    ]);
    c.ok(&[
        "resource", "cooldown", "cooled", "--for", "1h", "--reason", "long", "--as", &root,
    ]);

    // Long cooldown on acquire fails fast without wait_timed_out.
    let started = Instant::now();
    let err = c.err(
        &[
            "resource", "acquire", "cooled", "--for", &waiter, "--wait", "--as", &root,
        ],
        3,
        "RESOURCE_COOLDOWN",
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(err["details"].get("wait_timed_out").is_none());
    assert!(
        c.ok(&["resource", "status", "--node", &waiter])["resources"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Long cooldown on select with on_exhausted: escalate also fails fast.
    c.ok(&[
        "resource", "cooldown", "primary", "--for", "1h", "--reason", "long", "--as", &root,
    ]);
    let started = Instant::now();
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker_escalate",
            "--acquire",
            "--for",
            &waiter,
            "--wait",
            "--as",
            &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(err["details"].get("wait_timed_out").is_none());
    assert_eq!(err["details"]["on_exhausted"], "escalate");
    assert_eq!(err["details"]["skipped"][0]["reason"], "cooldown");
    assert!(
        c.ok(&["resource", "status", "--node", &waiter])["resources"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Mixed batch: busy + missing fails with NOT_FOUND immediately.
    let err = c.err(
        &[
            "resource", "acquire", "busy", "missing", "--for", &waiter, "--wait", "--as", &root,
        ],
        4,
        "NOT_FOUND",
    );
    assert!(err["details"].get("wait_timed_out").is_none());
    // Mixed batch: busy + long cooldown fails with RESOURCE_COOLDOWN immediately.
    let started = Instant::now();
    let err = c.err(
        &[
            "resource", "acquire", "busy", "cooled", "--for", &waiter, "--wait", "--as", &root,
        ],
        3,
        "RESOURCE_COOLDOWN",
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(err["details"].get("wait_timed_out").is_none());
    assert!(
        c.ok(&["resource", "status", "--node", &waiter])["resources"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // --run scope mismatch fails fast with GUARDRAIL_VIOLATION.
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--run",
            "run-other",
            "--for",
            &waiter,
            "--wait",
            "--as",
            &root,
        ],
        3,
        "GUARDRAIL_VIOLATION",
    );
    assert!(err["details"].get("wait_timed_out").is_none());

    // R1-M1 control (a): held primary + --also in 1h cooldown reports the cooldown
    // blocker as RESOURCE_EXHAUSTED (exit 3), not CONFLICT.
    c.ok(&["resource", "recover", "primary", "--as", &root]);
    c.ok(&[
        "resource", "acquire", "primary", "--for", &waiter, "--as", &root,
    ]);
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--for",
            &waiter,
            "--also",
            "cooled",
            "--wait",
            "--as",
            &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert!(err["details"].get("wait_timed_out").is_none());
    assert_eq!(err["details"]["blocked_by"], "cooled");
    assert_eq!(err["details"]["reason"], "cooldown");
    // R1-M1 control (b): held primary + available --also stays CONFLICT (exit 5).
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--for",
            &waiter,
            "--also",
            "slot",
            "--wait",
            "--as",
            &root,
        ],
        5,
        "CONFLICT",
    );
    assert_eq!(err["details"]["resource_id"], "primary");

    // R2-M1: simultaneous fatal cooldowns on primary and --also fail fast while
    // preserving the primary in skipped[] and the --also identity/expiry at top level.
    c.ok(&[
        "resource", "release", "primary", "--for", &waiter, "--as", &root,
    ]);
    let primary_cd = c.ok(&[
        "resource",
        "cooldown",
        "primary",
        "--for",
        "2h",
        "--reason",
        "primary long",
        "--as",
        &root,
    ]);
    let slot_cd = c.ok(&[
        "resource",
        "cooldown",
        "slot",
        "--for",
        "1h",
        "--reason",
        "slot long",
        "--as",
        &root,
    ]);
    let waiter_two = c.ok(&["spawn", &root, "--goal", "waiter two", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--for",
            &waiter_two,
            "--also",
            "slot",
            "--wait",
            "--as",
            &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert!(err["details"].get("wait_timed_out").is_none());
    assert_eq!(err["details"]["blocked_by"], "slot");
    assert_eq!(err["details"]["cooldown_until"], slot_cd["cooldown_until"]);
    assert_eq!(
        err["details"]["next_cooldown_expiry"],
        slot_cd["cooldown_until"]
    );
    assert!(err["details"].get("also_blockers").is_none());
    let skipped = err["details"]["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["resource_id"], "primary");
    assert_eq!(skipped[0]["reason"], "cooldown");
    assert_eq!(skipped[0]["cooldown_until"], primary_cd["cooldown_until"]);
    assert_ne!(skipped[0]["cooldown_until"], slot_cd["cooldown_until"]);
    assert!(
        c.ok(&["resource", "status", "--node", &waiter_two])["resources"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // select --wait without --acquire is a clap usage error (exit 2).
    c.err(
        &[
            "resource", "select", "--role", "worker", "--wait", "--as", &root,
        ],
        2,
        "USAGE_ERROR",
    );
}

#[test]
fn resource_non_wait_legacy_regressions() {
    let c = Cli::new();
    let (_run, root) = c.init();
    c.ok_stdin(
        &["resource", "set", "--file", "-", "--as", &root],
        &wait_test_policy().to_string(),
    );
    let holder_a = c.ok(&["spawn", &root, "--goal", "a", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let holder_b = c.ok(&["spawn", &root, "--goal", "b", "--as", &root])["node_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Legacy direct acquire success shape has no waited_ms.
    let acq = c.ok(&[
        "resource", "acquire", "busy", "--for", &holder_a, "--as", &root,
    ]);
    assert!(acq.get("waited_ms").is_none());
    // Legacy direct acquire exhaustion detail fields remain unchanged.
    let err = c.err(
        &[
            "resource", "acquire", "busy", "--for", &holder_b, "--as", &root,
        ],
        3,
        "CAPACITY_EXHAUSTED",
    );
    assert_eq!(err["details"]["resource_id"], "busy");
    assert_eq!(err["details"]["effective_capacity"], 1);
    assert_eq!(err["details"]["active_leases"], 1);
    assert_eq!(err["details"]["holders"], json!([holder_a]));
    assert!(err["details"].get("wait_timed_out").is_none());

    // Legacy select --acquire primary exhaustion fields (no holders enrichment).
    c.ok(&[
        "resource", "acquire", "primary", "--for", &holder_a, "--as", &root,
    ]);
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--for",
            &holder_b,
            "--as",
            &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(err["details"]["role"], "worker");
    assert_eq!(err["details"]["on_exhausted"], "pause_wait");
    assert!(err["details"]["next_cooldown_expiry"].is_null());
    assert_eq!(err["details"]["skipped"][0]["resource_id"], "primary");
    assert_eq!(err["details"]["skipped"][0]["reason"], "capacity_exhausted");
    assert!(err["details"]["skipped"][0].get("holders").is_none());
    assert!(err["details"].get("wait_timed_out").is_none());

    // Legacy select --acquire --also busy-slot exhaustion fields.
    c.ok(&[
        "resource", "release", "primary", "--for", &holder_a, "--as", &root,
    ]);
    c.ok(&[
        "resource", "acquire", "slot", "--for", &holder_a, "--as", &root,
    ]);
    let err = c.err(
        &[
            "resource",
            "select",
            "--role",
            "worker",
            "--acquire",
            "--for",
            &holder_b,
            "--also",
            "slot",
            "--as",
            &root,
        ],
        3,
        "RESOURCE_EXHAUSTED",
    );
    assert_eq!(err["details"]["blocked_by"], "slot");
    assert_eq!(err["details"]["reason"], "capacity_exhausted");
    assert_eq!(err["details"]["effective_capacity"], 1);
    assert_eq!(err["details"]["holders"], json!([holder_a]));
    assert_eq!(err["details"]["role"], "worker");
    assert_eq!(err["details"]["on_exhausted"], "pause_wait");
    assert!(err["details"]["next_cooldown_expiry"].is_null());
    assert_eq!(err["details"]["skipped"], json!([]));
    assert!(err["details"].get("wait_timed_out").is_none());

    // Legacy select --acquire success shape has no waited_ms.
    c.ok(&[
        "resource", "release", "slot", "--for", &holder_a, "--as", &root,
    ]);
    let sel = c.ok(&[
        "resource",
        "select",
        "--role",
        "worker",
        "--acquire",
        "--for",
        &holder_b,
        "--as",
        &root,
    ]);
    assert_eq!(sel["acquired"], true);
    assert_eq!(sel["leases"].as_array().unwrap().len(), 1);
    assert!(sel.get("waited_ms").is_none());
}
