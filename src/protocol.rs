use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::{json, Value};

use crate::error::VlvError;

pub const VLV_SCHEMA: &str = "vlv/v0.1";

#[derive(Debug, Serialize)]
pub struct WarningItem {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub struct CommandOutput {
    pub command: &'static str,
    pub data: Value,
    pub warnings: Vec<WarningItem>,
}

pub fn resolve_state_dir(raw: &Path) -> Result<PathBuf, VlvError> {
    if raw.is_relative() {
        return Ok(std::env::current_dir()?.join(raw));
    }
    Ok(raw.to_path_buf())
}

fn shell_quote_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if !path.is_empty()
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:-".contains(&byte))
    {
        return path.into_owned();
    }
    if cfg!(windows) {
        format!("'{}'", path.replace('\'', "''"))
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

fn launcher_command() -> String {
    match std::env::var("VLV_LAUNCHER") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                "vlv".into()
            } else {
                shell_quote_path(Path::new(trimmed))
            }
        }
        Err(_) => "vlv".into(),
    }
}

pub fn format_brief(node_id: &str, run_id: &str, state_dir: &Path, current_attempt: u64) -> String {
    let launcher = launcher_command();
    let state = shell_quote_path(state_dir);
    let actor = format!("--state {state} --as {node_id}");
    format!(
        "You are node {node_id} in run {run_id}. Claim with:\n\
         {launcher} resume {node_id} --attempt {current_attempt} {actor}\n\
         Use the attempt and contract_version returned by resume. Report success with:\n\
         {launcher} report {node_id} --status done --summary \"...\" --attempt <attempt> --contract-version <contract_version> {actor}\n\
         Report failure with:\n\
         {launcher} report {node_id} --status failed --summary \"...\" --attempt <attempt> {actor}\n\
         After calling {launcher} ask or while waiting on child callbacks, keep the node active and end your turn. Reserve a failed report for task failure."
    )
}

pub fn render_success(output: &CommandOutput, human: bool) -> String {
    if human {
        let mut text = format!("vlv {} succeeded\n{:#}", output.command, output.data);
        for warning in &output.warnings {
            write!(text, "\nWarning [{}]: {}", warning.code, warning.message).unwrap();
        }
        return text;
    }
    json!({
        "vlv_schema": VLV_SCHEMA, "ok": true, "command": output.command,
        "data": output.data, "warnings": output.warnings,
    })
    .to_string()
}

pub fn render_error(command: &str, error: &VlvError, human: bool) -> String {
    if human {
        let mut text = format!("vlv {command} [{}]: {error}", error.code());
        if let Some(details) = error.details() {
            write!(text, "\n{details:#}").unwrap();
        }
        return text;
    }
    json!({
        "vlv_schema": VLV_SCHEMA, "ok": false, "command": command,
        "error": {
            "code": error.code(), "exit_code": error.exit_code(),
            "message": error.message(), "details": error.details().cloned().unwrap_or_else(|| json!({})),
        },
    }).to_string()
}
