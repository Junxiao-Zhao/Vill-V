pub mod collab;
pub mod execution;
pub mod lifecycle;
pub mod views;
pub mod wait;

use std::{collections::BTreeMap, io::Read, path::Path};

use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    db,
    error::VlvError,
    model::{Contract, DecisionScope, NodeRecord, RunRecord},
    path_scope::{paths_overlap, resolve_scope_path},
    protocol::{CommandOutput, WarningItem},
};

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path, label: &str) -> Result<T, VlvError> {
    let usage =
        |err: &dyn std::error::Error| VlvError::usage(format!("{label} {}: {err}", path.display()));
    let bytes = if path == Path::new("-") {
        let mut buf = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buf)
            .map_err(|err| usage(&err))?;
        buf
    } else {
        std::fs::read(path).map_err(|err| usage(&err))?
    };
    serde_json::from_slice(&bytes).map_err(|err| usage(&err))
}

pub(crate) fn output(command: &'static str, data: Value) -> CommandOutput {
    CommandOutput {
        command,
        data,
        warnings: Vec::new(),
        next_actions: Vec::new(),
        human_override: None,
    }
}

pub(crate) fn resolve_decision_owner(
    node: &NodeRecord,
    run: &RunRecord,
    scope: DecisionScope,
) -> Option<String> {
    match scope {
        DecisionScope::SelfScope => None,
        DecisionScope::ParentContract => {
            Some(node.parent_id.as_ref().unwrap_or(&run.root_node_id).clone())
        }
        DecisionScope::Global => Some(run.root_node_id.clone()),
    }
}

pub(crate) fn warning(code: &str, message: String) -> WarningItem {
    WarningItem {
        code: code.into(),
        message,
        details: None,
    }
}

pub(crate) fn validate_contract_and_warnings(
    conn: &Connection,
    run_id: Option<&str>,
    self_id: Option<&str>,
    parent_id: Option<&str>,
    workspace: &Path,
    contract: &Contract,
    roles: &BTreeMap<String, String>,
) -> Result<Vec<WarningItem>, VlvError> {
    let mut warnings = Vec::new();
    let reject = |message: String| VlvError::rule_rejected("INVALID_DIFFER_FROM", message);
    let hint = contract.role.as_ref().and_then(|role| roles.get(role));
    for id in &contract.differ_from {
        let run_id = run_id.ok_or_else(|| reject("init contract cannot set differ_from".into()))?;
        let target = db::get_node(conn, id)?;
        if self_id == Some(id.as_str()) {
            return Err(reject(format!(
                "differ_from cannot target the node itself ({id})"
            )));
        }
        if target.run_id != run_id {
            return Err(reject(format!(
                "differ_from target {id} belongs to another run"
            )));
        }
        let routed = target.role.as_ref().and_then(|role| roles.get(role));
        if hint.is_some() && (hint == routed || hint == target.actual_model.as_ref()) {
            warnings.push(warning(
                "DIFFER_FROM",
                format!("routing hint matches node {id}"),
            ));
        }
    }
    let paths = contract.scope.paths();
    if let Some(parent) = parent_id.filter(|_| !paths.is_empty()) {
        for sibling in db::list_active_children(conn, parent, self_id)? {
            let overlaps =
                paths.iter().any(|raw| {
                    let path = resolve_scope_path(raw, workspace);
                    sibling.contract.scope.paths().iter().any(|raw| {
                        paths_overlap(&path, &resolve_scope_path(raw, &sibling.workspace))
                    })
                });
            if overlaps {
                warnings.push(warning(
                    "PATH_OVERLAP",
                    format!("scope overlaps active sibling {}", sibling.id),
                ));
            }
        }
    }
    Ok(warnings)
}
