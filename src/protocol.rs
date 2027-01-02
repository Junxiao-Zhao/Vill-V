use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Value};

use crate::error::VlvError;

pub const VLV_SCHEMA: &str = "vlv/v0.1.0-beta.1";

macro_rules! define_warning_codes {
    ($( $variant:ident => $name:literal ),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum WarningCode {
            $( $variant, )+
        }

        impl WarningCode {
            pub const ALL: &'static [Self] = &[ $( Self::$variant, )+ ];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )+
                }
            }
        }

        impl Serialize for WarningCode {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
    };
}

define_warning_codes! {
    DependencyNotFound => "DEPENDENCY_NOT_FOUND",
    IdempotentReuseNonPending => "IDEMPOTENT_REUSE_NON_PENDING",
    NoActiveRuns => "NO_ACTIVE_RUNS",
    NotesTruncated => "NOTES_TRUNCATED",
    NotifyHookFailed => "NOTIFY_HOOK_FAILED",
    ParentOpenAsksBlocking => "PARENT_OPEN_ASKS_BLOCKING",
    ReclaimedActiveNode => "RECLAIMED_ACTIVE_NODE",
    RootRunNoteOnChild => "ROOT_RUN_NOTE_ON_CHILD",
    UnmatchedExcludeModel => "UNMATCHED_EXCLUDE_MODEL",
}

pub fn all_warning_codes() -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = WarningCode::ALL.iter().map(|c| c.as_str()).collect();
    codes.sort_unstable();
    codes
}

#[derive(Debug, Serialize)]
pub struct WarningItem {
    pub code: WarningCode,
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
        let mut escaped = String::with_capacity(text.len() + 2);
        escaped.push('\'');
        for ch in text.chars() {
            if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                escaped.push(ch);
            }
            escaped.push(ch);
        }
        escaped.push('\'');
        escaped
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

fn canonical_quoted_state(state_dir: &Path) -> String {
    let state_path = std::fs::canonicalize(state_dir).unwrap_or_else(|_| state_dir.to_path_buf());
    #[cfg(windows)]
    let state_path = PathBuf::from(strip_windows_verbatim_drive(&state_path.to_string_lossy()));
    shell_quote_path(&state_path)
}

pub fn format_command(state_dir: &Path, subcommand: &str) -> String {
    let launcher = launcher_command();
    let state = canonical_quoted_state(state_dir);
    format!("{launcher} {subcommand} --state {state}")
}

pub fn format_brief(node_id: &str, run_id: &str, state_dir: &Path, current_attempt: u64) -> String {
    format_brief_with_launcher(
        &launcher_command(),
        node_id,
        run_id,
        state_dir,
        current_attempt,
    )
}

fn format_brief_with_launcher(
    launcher: &str,
    node_id: &str,
    run_id: &str,
    state_dir: &Path,
    current_attempt: u64,
) -> String {
    let state = canonical_quoted_state(state_dir);
    let actor = format!("--state {state} --as {node_id}");
    format!(
        "Load skill villv.\nYou are node {node_id} in run {run_id}. Claim with:\n\
         {launcher} resume {node_id} --attempt {current_attempt} {actor}\n\
         Use the attempt and contract_version returned by resume. Report success with:\n\
         {launcher} report {node_id} --status done --summary \"...\" --attempt <attempt> --contract-version <contract_version> {actor}\n\
         Report failure with:\n\
         {launcher} report {node_id} --status failed --summary \"...\" --attempt <attempt> {actor}\n\
         After calling {launcher} ask or while waiting on child callbacks, keep the node active and end your turn. Reserve a failed report for task failure.\n\
         To recover context read-only (never re-claim just to inspect), run: {launcher} show {node_id} --state {state}"
    )
}

pub fn render_success(output: &CommandOutput, pretty: bool) -> String {
    render_json(
        json!({
            "vlv_schema": VLV_SCHEMA, "ok": true, "command": output.command,
            "data": output.data, "warnings": output.warnings,
        }),
        pretty,
    )
}

pub fn render_error(command: &str, error: &VlvError, pretty: bool) -> String {
    render_json(
        json!({
            "vlv_schema": VLV_SCHEMA, "ok": false, "command": command,
            "error": {
                "code": error.code(), "exit_code": error.exit_code(),
                "message": error.message(), "details": error.details().cloned().unwrap_or_else(|| json!({})),
            },
        }),
        pretty,
    )
}

fn render_json(envelope: Value, pretty: bool) -> String {
    if pretty {
        serde_json::to_string_pretty(&envelope).expect("a JSON value can be serialized")
    } else {
        envelope.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_and_pretty_render_the_same_json_envelopes() {
        let output = CommandOutput {
            command: "show",
            data: json!({"node_id": "n1"}),
            warnings: vec![WarningItem {
                code: WarningCode::NoActiveRuns,
                message: "test warning".into(),
            }],
        };
        let error = VlvError::usage("invalid input", json!({"argument": "--state"}));
        for (compact, pretty) in [
            (
                render_success(&output, false),
                render_success(&output, true),
            ),
            (
                render_error("cli", &error, false),
                render_error("cli", &error, true),
            ),
        ] {
            let compact_value: Value = serde_json::from_str(&compact).unwrap();
            let pretty_value: Value = serde_json::from_str(&pretty).unwrap();
            assert_eq!(compact_value, pretty_value);
            assert_eq!(compact_value["vlv_schema"], "vlv/v0.1.0-beta.1");
            assert_eq!(compact.lines().count(), 1);
            assert!(pretty.lines().count() > 1);
        }
    }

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

    #[cfg(unix)]
    #[test]
    fn brief_recovery_quotes_launcher_and_canonical_state() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("shared state");
        std::fs::create_dir(&state).unwrap();
        let path = state.join("..").join("shared state");
        let launcher = format_launcher(Some("/tmp/my skill/bin/vlv"), false);
        let brief = format_brief_with_launcher(&launcher, "n1", "run1", &path, 0);
        assert_eq!(
            brief.lines().last().unwrap(),
            format!(
                "To recover context read-only (never re-claim just to inspect), run: '/tmp/my skill/bin/vlv' show n1 --state '{}'",
                state.canonicalize().unwrap().display()
            )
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
        assert_eq!(
            shell_quote_str(r"C:\Users\O’Brien\state", true),
            r"'C:\Users\O’’Brien\state'"
        );
        // Argument values remain plain single-quoted without call operator.
        assert_eq!(
            shell_quote_str(r"C:\Users\Alice\state dir", true),
            r"'C:\Users\Alice\state dir'"
        );
    }
}
