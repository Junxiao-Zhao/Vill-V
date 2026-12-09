use std::{
    fmt::Write,
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::{json, Value};

use crate::error::VlvError;

pub const VLV_SCHEMA: &str = "vlv/v0.1";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WarningItem {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NextAction {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WakeEntry {
    pub node_id: String,
    pub action: String,
    pub handle: Option<String>,
    pub reason: String,
}

#[derive(Debug)]
pub struct CommandOutput {
    pub command: &'static str,
    pub data: Value,
    pub warnings: Vec<WarningItem>,
    pub next_actions: Vec<NextAction>,
    pub human_override: Option<String>,
}

pub fn resolve_state_dir(raw: &Path) -> Result<PathBuf, VlvError> {
    if raw.is_relative() {
        return Ok(std::env::current_dir()?.join(raw));
    }
    Ok(raw.to_path_buf())
}

pub fn shell_quote_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if !path.is_empty()
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:-".contains(&byte))
    {
        return path.into_owned();
    }
    format!("'{}'", path.replace('\'', "'\\''"))
}

pub fn format_resume_command(node_id: &str, state_dir: &Path) -> String {
    format!(
        "vlv resume {node_id} --state {} --as {node_id}",
        shell_quote_path(state_dir)
    )
}

pub fn format_retry_command(node_id: &str, state_dir: &Path) -> String {
    format!(
        "vlv retry {node_id} --state {}",
        shell_quote_path(state_dir)
    )
}

pub fn format_answer_command(ask_id: &str, state_dir: &Path) -> String {
    format!(
        "vlv answer {ask_id} --state {} --text \"...\"",
        shell_quote_path(state_dir)
    )
}

pub fn format_brief(
    node_id: &str,
    run_id: &str,
    state_dir: &Path,
    routing_hint: Option<&str>,
) -> String {
    let mut brief = format!(
        "Load villv skill. State dir: {}. You are node {node_id} (run {run_id}). First run: {}",
        shell_quote_path(state_dir),
        format_resume_command(node_id, state_dir),
    );
    if let Some(hint) = routing_hint {
        write!(brief, "\nRouting hint: {hint}").unwrap();
    }
    brief
}

pub fn render_success(output: &CommandOutput, human: bool) -> String {
    if human {
        let mut text = output
            .human_override
            .clone()
            .unwrap_or_else(|| format!("vlv {} succeeded\n{:#}", output.command, output.data));
        for warning in &output.warnings {
            write!(text, "\nWarning [{}]: {}", warning.code, warning.message).unwrap();
        }
        append_actions(&mut text, &output.next_actions);
        return text;
    }
    let mut envelope = json!({
        "vlv_schema": VLV_SCHEMA, "ok": true, "command": output.command, "data": output.data,
    });
    if !output.warnings.is_empty() {
        envelope["warnings"] = json!(output.warnings);
    }
    if !output.next_actions.is_empty() {
        envelope["next_actions"] = json!(output.next_actions);
    }
    envelope.to_string()
}

pub fn render_error(command: &str, error: &VlvError, human: bool) -> String {
    if human {
        let mut text = format!("vlv {command} [{}]: {error}", error.code());
        if let Some(details) = error.details() {
            write!(text, "\n{details:#}").unwrap();
        }
        append_actions(&mut text, error.next_actions());
        return text;
    }
    let mut envelope = json!({
        "vlv_schema": VLV_SCHEMA, "ok": false, "command": command,
        "error": { "code": error.code(), "exit_code": error.exit_code(), "message": error.message() },
    });
    if let Some(details) = error.details() {
        envelope["error"]["details"] = details.clone();
    }
    if !error.next_actions().is_empty() {
        envelope["next_actions"] = json!(error.next_actions());
    }
    envelope.to_string()
}

fn append_actions(text: &mut String, actions: &[NextAction]) {
    for action in actions {
        write!(text, "\nNext [{}]: {}", action.kind, action.reason).unwrap();
        if let Some(command) = &action.command {
            write!(text, "\n  {command}").unwrap();
        }
    }
}
