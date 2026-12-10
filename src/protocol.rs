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

fn shell_quote_str(text: &str, windows: bool) -> String {
    if !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:-".contains(&byte))
    {
        return text.to_owned();
    }
    if windows {
        format!("'{}'", text.replace('\'', "''"))
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn shell_quote_path(path: &Path) -> String {
    shell_quote_str(&path.to_string_lossy(), cfg!(windows))
}

fn format_launcher(raw: Option<&str>, windows: bool) -> String {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "vlv".into();
    };
    let quoted = shell_quote_str(trimmed, windows);
    if windows && quoted.starts_with('\'') {
        format!("& {quoted}")
    } else {
        quoted
    }
}

fn launcher_command() -> String {
    let raw = std::env::var("VLV_LAUNCHER").ok();
    format_launcher(raw.as_deref(), cfg!(windows))
}

#[cfg(any(windows, test))]
fn strip_windows_verbatim_drive(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/')
        {
            return rest;
        }
    }
    path
}

pub fn format_brief(node_id: &str, run_id: &str, state_dir: &Path, current_attempt: u64) -> String {
    let launcher = launcher_command();
    let state_path = std::fs::canonicalize(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
    #[cfg(windows)]
    let state_path = PathBuf::from(strip_windows_verbatim_drive(&state_path.to_string_lossy()));
    let state = shell_quote_path(&state_path);
    let actor = format!("--state {state} --as {node_id}");
    format!(
        "Load skill villv.\nYou are node {node_id} in run {run_id}. Claim with:\n\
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_has_skill_and_canonical_state_and_strips_windows_drive_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("..").join(dir.path().file_name().unwrap());
        let brief = format_brief("n1", "run1", &path, 0);
        assert!(brief.starts_with("Load skill villv.\n"));
        assert!(!brief.contains("/../") && !brief.contains(r"\..\"));
        assert_eq!(strip_windows_verbatim_drive(r"\\?\C:\state"), r"C:\state");
        assert_eq!(
            strip_windows_verbatim_drive(r"\\?\UNC\server\share"),
            r"\\?\UNC\server\share"
        );
    }

    #[test]
    fn launcher_quoting_handles_posix_and_windows_powershell() {
        assert_eq!(format_launcher(None, false), "vlv");
        assert_eq!(format_launcher(Some("   "), true), "vlv");
        assert_eq!(format_launcher(Some("vlv.exe"), true), "vlv.exe");
        assert_eq!(
            format_launcher(Some("/opt/villv/bin/vlv"), false),
            "/opt/villv/bin/vlv"
        );
        assert_eq!(
            format_launcher(Some("/tmp/my skill/bin/vlv"), false),
            "'/tmp/my skill/bin/vlv'"
        );
        assert_eq!(
            format_launcher(Some("/tmp/o'brien/vlv"), false),
            "'/tmp/o'\\''brien/vlv'"
        );
        assert_eq!(
            format_launcher(Some(r"C:\Users\Alice\vlv.ps1"), true),
            r"& 'C:\Users\Alice\vlv.ps1'"
        );
        assert_eq!(
            format_launcher(Some(r"C:\Users\O'Brien\my skill\vlv.ps1"), true),
            r"& 'C:\Users\O''Brien\my skill\vlv.ps1'"
        );
        // Argument values remain plain single-quoted without call operator.
        assert_eq!(
            shell_quote_str(r"C:\Users\Alice\state dir", true),
            r"'C:\Users\Alice\state dir'"
        );
    }
}
