pub mod collab;
pub mod execution;
pub mod lifecycle;
pub mod resource;
pub mod trace;
pub mod views;

use std::{
    io::{self, Read},
    path::Path,
};

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::{
    db,
    error::{RuleCode, VlvError},
    model::{NodeRecord, NodeStatus},
    protocol::{CommandOutput, WarningItem},
};

fn json_io_error(path: &Path, label: &str, error: &io::Error) -> VlvError {
    VlvError::usage(
        format!("cannot read {label} from {}: {error}; check the file path and permissions, or the input on stdin", path.display()),
        json!({"path": path.to_string_lossy(), "input": label, "error_kind": "io"}),
    )
}

fn json_schema_fields(label: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match label {
        "contract" => (
            &["goal"],
            &["goal", "scope", "acceptance", "budget", "inputs"],
        ),
        "report" => (
            &["status", "summary"],
            &[
                "status",
                "summary",
                "outputs",
                "score",
                "escalations",
                "followups",
            ],
        ),
        "resource_policy" => (
            &[],
            &[
                "tier_order",
                "quota_groups",
                "providers",
                "resources",
                "roles",
            ],
        ),
        _ => unreachable!("JSON input labels must identify a contract, report, or resource_policy"),
    }
}

fn json_serde_error(path: &Path, label: &str, error: &serde_json::Error) -> VlvError {
    let mut details = json!({"path": path.to_string_lossy(), "input": label});
    let guidance = if error.is_syntax() || error.is_eof() {
        details["error_kind"] = json!("syntax");
        "supply valid JSON"
    } else {
        details["error_kind"] = json!("schema");
        let (required, allowed) = json_schema_fields(label);
        details["required_fields"] = json!(required);
        details["allowed_fields"] = json!(allowed);
        "check the required and allowed fields"
    };
    if error.line() > 0 {
        details["line"] = json!(error.line());
        details["column"] = json!(error.column());
    }
    VlvError::usage(
        format!(
            "cannot parse {label} from {}: {error}; {guidance}",
            path.display()
        ),
        details,
    )
}

pub(crate) fn read_json_object(path: &Path, label: &str) -> Result<Value, VlvError> {
    let bytes = if path == Path::new("-") {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf).map(|_| buf)
    } else {
        std::fs::read(path)
    }
    .map_err(|err| json_io_error(path, label, &err))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|err| json_serde_error(path, label, &err))?;
    if !value.is_object() {
        let (required, allowed) = json_schema_fields(label);
        return Err(VlvError::usage(
            format!(
                "cannot parse {label} from {}: expected a JSON object; check the required and allowed fields",
                path.display()
            ),
            json!({
                "path": path.to_string_lossy(),
                "input": label,
                "error_kind": "schema",
                "required_fields": required,
                "allowed_fields": allowed,
            }),
        ));
    }
    Ok(value)
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path, label: &str) -> Result<T, VlvError> {
    let raw = read_json_object(path, label)?;
    serde_json::from_value(raw).map_err(|err| json_serde_error(path, label, &err))
}

fn required_text(text: &str, argument: &str) -> Result<(), VlvError> {
    if text.trim().is_empty() {
        return Err(VlvError::usage(
            format!("{argument} requires non-blank text; provide a value and try again"),
            json!({"argument": argument}),
        ));
    }
    Ok(())
}

fn output(command: &'static str, data: Value) -> CommandOutput {
    CommandOutput {
        command,
        data,
        warnings: Vec::new(),
    }
}

fn warning(code: &'static str, message: String) -> WarningItem {
    WarningItem { code, message }
}

fn budget_exceeded(
    node: &str,
    limit: &str,
    current: u64,
    max: u64,
    source: &str,
    guidance: &str,
) -> VlvError {
    VlvError::rule_rejected(
        RuleCode::BudgetExceeded,
        format!("node {node} cannot proceed: {limit} limit from {source} is {max}, current or requested value is {current}; {guidance}"),
        json!({"node_id": node, "limit": limit, "current": current, "max": max, "limit_source_node_id": source}),
    )
}

fn validate_dependency(
    conn: &Connection,
    node_id: Option<&str>,
    run_id: &str,
    id: &str,
) -> Result<(), VlvError> {
    let dep = db::get_node(conn, id)?;
    if dep.run_id != run_id {
        return Err(VlvError::rule_rejected(
            RuleCode::GuardrailViolation,
            format!(
                "dependency {id} belongs to run {}; choose a dependency from run {run_id}",
                dep.run_id
            ),
            json!({"node_id": node_id, "depends_on_node_id": id, "target_run_id": run_id, "dependency_run_id": dep.run_id}),
        ));
    }
    if node_id == Some(id) {
        return Err(VlvError::rule_rejected(
            RuleCode::DependencyCycle,
            format!("node {id} cannot depend on itself; remove it from --add-after"),
            json!({"cycle_nodes": [id]}),
        ));
    }
    if dep.status == NodeStatus::Cancelled {
        return Err(VlvError::rule_rejected(
            RuleCode::InvalidStatus,
            format!("dependency {id} is cancelled; choose a dependency that can complete"),
            json!({"node_id": id, "depends_on_node_id": id, "current_status": dep.status, "allowed_statuses": ["pending", "active", "done", "failed"]}),
        ));
    }
    Ok(())
}

fn check_run_scope(node: Option<&NodeRecord>, run: Option<&str>) -> Result<(), VlvError> {
    if let (Some(node), Some(run)) = (node, run) {
        if node.run_id != run {
            return Err(VlvError::rule_rejected(
                RuleCode::GuardrailViolation,
                format!(
                    "node {} belongs to run {}; choose --run {} or omit --run",
                    node.id, node.run_id, node.run_id
                ),
                json!({"node_id": node.id, "node_run_id": node.run_id, "target_run_id": run}),
            ));
        }
    }
    Ok(())
}
