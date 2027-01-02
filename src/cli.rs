use std::{
    ffi::OsString,
    io::IsTerminal,
    path::{Path, PathBuf},
};

use clap::{
    error::{ContextKind, ContextValue, ErrorKind},
    CommandFactory, Parser, Subcommand,
};
use serde_json::json;

use crate::{
    error::VlvError,
    model::{
        AmendArgs, AnswerArgs, AskArgs, CancelArgs, FailArgs, InitArgs, NextArgs, NoteAddArgs,
        NoteListArgs, ReportArgs, ResourceAcquireArgs, ResourceCooldownArgs, ResourceRecoverArgs,
        ResourceReleaseArgs, ResourceSetArgs, ResourceStatusArgs, ResumeArgs, RetryArgs, ShowArgs,
        SpawnArgs, TraceArgs, TreeArgs,
    },
    ops::{collab, execution, lifecycle, resource, trace, views},
    protocol::{render_error, render_success, resolve_state_dir, CommandOutput},
};

/// Durable task state and orchestration CLI for Vill-V.
#[derive(Parser)]
#[command(
    name = "vlv",
    version,
    after_help = r#"Fresh root: vlv --state <dir> init --goal "<goal>" [--max-depth <n>]
Dispatched worker: claim via the resume command from your dispatch brief
Read-only recovery: vlv --state <dir> show <node_id> (or tree to find active runs)
Run vlv <command> --help for flags and JSON input fields."#
)]
struct Cli {
    /// Directory containing the shared state database [env: VLV_STATE]
    #[arg(
        long,
        global = true,
        value_name = "DIR",
        help_heading = "Global Options"
    )]
    state: Option<PathBuf>,
    /// Acting node ID, required for writes except init and ignored by read-only views
    #[arg(
        long = "as",
        global = true,
        value_name = "NODE_ID",
        help_heading = "Global Options"
    )]
    actor: Option<String>,
    #[command(subcommand)]
    command: Command,
}

pub fn top_level_subcommands() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .map(|sub| sub.get_name().to_owned())
        .collect()
}

pub fn nested_subcommands(parent: &str) -> Vec<String> {
    Cli::command()
        .find_subcommand(parent)
        .map(|cmd| {
            cmd.get_subcommands()
                .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
                .map(|sub| sub.get_name().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Subcommand)]
enum Command {
    /// Initialize a run and its root node
    Init(InitArgs),
    /// Register a child under an active parent
    Spawn(SpawnArgs),
    /// Claim a child with the expected attempt from its dispatch brief
    Resume(ResumeArgs),
    /// Inspect a node's recovery context
    Show(ShowArgs),
    /// Inspect the task tree and open asks
    Tree(TreeArgs),
    /// Inspect a run snapshot and its measurements, or export offline HTML
    Trace(TraceArgs),
    /// Inspect the scheduling state of direct children
    Next(NextArgs),
    /// Submit a done or failed report
    Report(ReportArgs),
    /// Mark a descendant failed
    Fail(FailArgs),
    /// Reset a failed node and increment its attempt
    Retry(RetryArgs),
    /// Cancel a node and its subtree
    Cancel(CancelArgs),
    /// Revise a node contract or dependencies
    Amend(AmendArgs),
    /// Ask the root node for human input
    Ask(AskArgs),
    /// Answer an open ask as the root node
    Answer(AnswerArgs),
    /// Append or list shared notes
    Note {
        #[command(subcommand)]
        command: NoteCommand,
    },
    /// Manage generic resource pools, routing policy, cooldowns, and leases
    Resource {
        #[command(subcommand)]
        command: ResourceCommand,
    },
}

#[derive(Subcommand)]
enum NoteCommand {
    /// Append a shared note to a node
    Add(NoteAddArgs),
    /// List visible shared notes
    List(NoteListArgs),
}

#[derive(Subcommand)]
enum ResourceCommand {
    /// Atomically set or replace resource pool and routing policy (root only)
    Set(ResourceSetArgs),
    /// Inspect effective resource health, capacity, leases, and active node count
    Status(ResourceStatusArgs),
    /// Preview or atomically acquire a model route by role and/or external slots
    Acquire(ResourceAcquireArgs),
    /// Release leases held by a node
    Release(ResourceReleaseArgs),
    /// Place a model route, quota group, or provider into cooldown
    Cooldown(ResourceCooldownArgs),
    /// Clear cooldown or probing state back to available
    Recover(ResourceRecoverArgs),
}

impl Command {
    fn dispatch(
        self,
        state: &Path,
        actor: Option<&str>,
    ) -> (&'static str, Result<CommandOutput, VlvError>) {
        match self {
            Self::Init(args) => ("init", lifecycle::cmd_init(state, args)),
            Self::Spawn(args) => ("spawn", lifecycle::cmd_spawn(state, actor, args)),
            Self::Resume(args) => ("resume", lifecycle::cmd_resume(state, actor, args)),
            Self::Show(args) => ("show", views::cmd_show(state, args)),
            Self::Tree(args) => ("tree", views::cmd_tree(state, args)),
            Self::Trace(args) => ("trace", trace::cmd_trace(state, args)),
            Self::Next(args) => ("next", views::cmd_next(state, args)),
            Self::Report(args) => ("report", execution::cmd_report(state, actor, args)),
            Self::Fail(args) => ("fail", execution::cmd_fail(state, actor, args)),
            Self::Retry(args) => ("retry", execution::cmd_retry(state, actor, args)),
            Self::Cancel(args) => ("cancel", execution::cmd_cancel(state, actor, args)),
            Self::Amend(args) => ("amend", execution::cmd_amend(state, actor, args)),
            Self::Ask(args) => ("ask", collab::cmd_ask(state, actor, args)),
            Self::Answer(args) => ("answer", collab::cmd_answer(state, actor, args)),
            Self::Note {
                command: NoteCommand::Add(args),
            } => ("note add", collab::cmd_note_add(state, actor, args)),
            Self::Note {
                command: NoteCommand::List(args),
            } => ("note list", collab::cmd_note_list(state, args)),
            Self::Resource {
                command: ResourceCommand::Set(args),
            } => ("resource set", resource::cmd_set(state, actor, args)),
            Self::Resource {
                command: ResourceCommand::Status(args),
            } => ("resource status", resource::cmd_status(state, args)),
            Self::Resource {
                command: ResourceCommand::Acquire(args),
            } => (
                "resource acquire",
                resource::cmd_acquire(state, actor, args),
            ),
            Self::Resource {
                command: ResourceCommand::Release(args),
            } => (
                "resource release",
                resource::cmd_release(state, actor, args),
            ),
            Self::Resource {
                command: ResourceCommand::Cooldown(args),
            } => (
                "resource cooldown",
                resource::cmd_cooldown(state, actor, args),
            ),
            Self::Resource {
                command: ResourceCommand::Recover(args),
            } => (
                "resource recover",
                resource::cmd_recover(state, actor, args),
            ),
        }
    }
}

fn should_render_interactive_help(args: &[OsString], is_tty: bool) -> bool {
    args.len() == 1 && is_tty
}

fn invoked_subcommand(args: &[OsString]) -> String {
    let root = Cli::command();
    let mut command = &root;
    let mut path = Vec::new();
    let mut args = args.iter().skip(1);
    while let Some(arg) = args.next().and_then(|arg| arg.to_str()) {
        match arg {
            "--state" | "--as" => {
                if args.next().is_some_and(|value| value == "--") {
                    break;
                }
            }
            arg if arg.starts_with("--state=") || arg.starts_with("--as=") => {}
            "--" => break,
            name => {
                let Some(subcommand) = command.find_subcommand(name) else {
                    break;
                };
                path.push(subcommand.get_name());
                command = subcommand;
            }
        }
    }
    if path.is_empty() {
        "cli".into()
    } else {
        path.join(" ")
    }
}

fn clap_usage_error(args: &[OsString], error: &clap::Error) -> (String, VlvError) {
    let command = invoked_subcommand(args);
    let invalid_arg = error
        .get(ContextKind::InvalidArg)
        .or_else(|| error.get(ContextKind::InvalidSubcommand))
        .map(ToString::to_string);
    let mut details = json!({"kind": format!("{:?}", error.kind()), "argument": invalid_arg});
    let help = if command == "cli" {
        "vlv --help".to_owned()
    } else {
        format!("vlv {command} --help")
    };

    if matches!(
        error.kind(),
        ErrorKind::MissingSubcommand | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        let root = Cli::command();
        let (scope, missing) = if command == "note" {
            (
                root.find_subcommand("note")
                    .expect("note subcommand is defined"),
                "missing note subcommand",
            )
        } else if command == "resource" {
            (
                root.find_subcommand("resource")
                    .expect("resource subcommand is defined"),
                "missing resource subcommand",
            )
        } else {
            (&root, "missing subcommand")
        };
        details["subcommands"] = json!(scope
            .get_subcommands()
            .map(|cmd| cmd.get_name())
            .filter(|name| *name != "help")
            .collect::<Vec<_>>());
        return (
            command,
            VlvError::usage(format!("{missing}; run {help}"), details),
        );
    }

    match error.get(ContextKind::ValidValue) {
        Some(ContextValue::Strings(values)) if !values.is_empty() => {
            details["valid_values"] = json!(values);
        }
        Some(ContextValue::String(value)) if !value.is_empty() => {
            details["valid_values"] = json!([value]);
        }
        _ => {}
    }
    match error.get(ContextKind::PriorArg) {
        Some(ContextValue::Strings(args)) => details["conflicts_with"] = json!(args),
        Some(ContextValue::String(arg)) => details["conflicts_with"] = json!([arg]),
        _ => {}
    }

    let raw = error.to_string();
    let mut diagnostic = raw
        .strip_prefix("error: ")
        .unwrap_or(&raw)
        .split("\n\nUsage:")
        .next()
        .unwrap()
        .split("\n\nFor more information,")
        .next()
        .unwrap()
        .trim_end()
        .to_owned();
    if error.kind() == ErrorKind::MissingRequiredArgument {
        match command.as_str() {
            "trace" if diagnostic.contains("--run <RUN>") => {
                diagnostic = diagnostic.replacen(
                    "--run <RUN>",
                    "--run <RUN> (find runs with vlv tree --all)",
                    1,
                );
            }
            "init" | "spawn" if diagnostic.contains("--goal <GOAL>") => {
                diagnostic = diagnostic.replacen(
                    "--goal <GOAL>",
                    "--goal <GOAL> (or --contract <FILE|->)",
                    1,
                );
            }
            "report" if diagnostic.contains("--status <STATUS>") => {
                let has_inline_report_flag = args
                    .iter()
                    .skip(1)
                    .take_while(|arg| *arg != "--")
                    .filter_map(|arg| arg.to_str())
                    .any(|arg| {
                        matches!(arg, "--summary" | "--output")
                            || arg.starts_with("--summary=")
                            || arg.starts_with("--output=")
                    });
                if !has_inline_report_flag {
                    diagnostic = diagnostic.replacen(
                        "--status <STATUS>",
                        "--status <STATUS> (or --file <FILE|->)",
                        1,
                    );
                }
            }
            "resource acquire" if diagnostic.contains("--role <ROLE>") => {
                let has_role_only_flag = args
                    .iter()
                    .skip(1)
                    .take_while(|arg| *arg != "--")
                    .filter_map(|arg| arg.to_str())
                    .any(|arg| {
                        matches!(arg, "--exclude" | "--exclude-model")
                            || arg.starts_with("--exclude=")
                            || arg.starts_with("--exclude-model=")
                    });
                if !has_role_only_flag {
                    diagnostic = diagnostic.replacen(
                        "--role <ROLE>",
                        "--role <ROLE> (or --slot <SLOT_ID>)",
                        1,
                    );
                }
            }
            "resource release" if diagnostic.contains("--model") => {
                diagnostic =
                    diagnostic.replacen("--model", "--model (or --slot <SLOT_ID> or --all)", 1);
            }
            _ => {}
        }
    }
    (
        command,
        VlvError::usage(format!("{diagnostic}; run {help}"), details),
    )
}

pub fn run_from<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<_> = args.into_iter().map(Into::into).collect();
    let is_tty = std::io::stdout().is_terminal();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            use ErrorKind::{DisplayHelp, DisplayVersion};
            if matches!(error.kind(), DisplayHelp | DisplayVersion) {
                print!("{error}");
                return 0;
            }
            if should_render_interactive_help(&args, is_tty) {
                print!("{}", Cli::command().render_help());
                return 2;
            }
            let (command, error) = clap_usage_error(&args, &error);
            return print_error(&command, &error, is_tty);
        }
    };
    let raw_state = cli.state.or_else(|| {
        std::env::var_os("VLV_STATE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let state = match raw_state
        .as_deref()
        .ok_or_else(|| {
            VlvError::usage(
                "missing --state <dir>; supply it or set VLV_STATE",
                json!({"argument": "--state", "env": "VLV_STATE"}),
            )
        })
        .and_then(resolve_state_dir)
    {
        Ok(state) => state,
        Err(error) => return print_error("cli", &error, is_tty),
    };
    let (command, result) = cli.command.dispatch(&state, cli.actor.as_deref());
    match result {
        Ok(output) => {
            println!("{}", render_success(&output, is_tty));
            0
        }
        Err(error) => print_error(command, &error, is_tty),
    }
}

fn print_error(command: &str, error: &VlvError, pretty: bool) -> i32 {
    println!("{}", render_error(command, error, pretty));
    error.exit_code()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_error(args: &[&str]) -> serde_json::Value {
        let args: Vec<_> = args.iter().map(OsString::from).collect();
        let error = Cli::try_parse_from(&args).err().unwrap();
        let (command, error) = clap_usage_error(&args, &error);
        serde_json::from_str(&render_error(&command, &error, false)).unwrap()
    }

    #[test]
    fn detects_invoked_subcommand_from_cli_metadata() {
        for (args, expected) in [
            (
                &["vlv", "--state", "note", "--as=root", "note", "list"][..],
                "note list",
            ),
            (
                &["vlv", "--state=note", "note", "--as", "list", "add"],
                "note add",
            ),
            (&["vlv", "--state", "spawn", "report", "spawn"], "report"),
            (&["vlv", "--", "spawn"], "cli"),
            (&["vlv", "--state", "--", "spawn"], "cli"),
        ] {
            let args: Vec<_> = args.iter().map(OsString::from).collect();
            assert_eq!(invoked_subcommand(&args), expected);
        }
    }

    #[test]
    fn missing_subcommand_errors_list_commands_without_help_dump() {
        for args in [&["vlv"][..], &["vlv", "--state", "dir"], &["vlv", "note"]] {
            let envelope = parse_error(args);
            let note = args.ends_with(&["note"]);
            assert_eq!(envelope["command"], if note { "note" } else { "cli" });
            let error = &envelope["error"];
            assert_eq!(error["code"], "USAGE_ERROR");
            let message = error["message"].as_str().unwrap();
            assert_eq!(message.lines().count(), 1);
            let commands = error["details"]["subcommands"].as_array().unwrap();
            if note {
                assert_eq!(commands, &vec![json!("add"), json!("list")]);
            } else {
                assert!(commands.contains(&json!("init")));
                assert!(!commands.contains(&json!("help")));
            }
        }
    }

    #[test]
    fn parse_errors_explain_values_conflicts_and_alternative_inputs() {
        let invalid = parse_error(&["vlv", "report", "n1", "--status", "unknown"]);
        assert_eq!(invalid["command"], "report");
        assert_eq!(
            invalid["error"]["details"]["valid_values"],
            json!(["done", "failed"])
        );
        assert!(invalid["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("run vlv report --help"));

        let conflict = parse_error(&["vlv", "spawn", "n1", "--contract", "-", "--goal", "work"]);
        assert_eq!(
            conflict["error"]["details"]["conflicts_with"],
            json!(["--goal <GOAL>"])
        );

        let missing_value = parse_error(&["vlv", "spawn", "n1", "--goal"]);
        assert!(missing_value["error"]["details"]
            .get("valid_values")
            .is_none());

        let unknown_sub = parse_error(&["vlv", "spwan"]);
        assert_eq!(unknown_sub["error"]["details"]["argument"], "spwan");

        let report_with_summary = parse_error(&["vlv", "report", "n1", "--summary", "done"]);
        assert!(!report_with_summary["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--file <FILE|->"));

        let spawn_bare = parse_error(&["vlv", "spawn"]);
        let spawn_msg = spawn_bare["error"]["message"].as_str().unwrap();
        assert!(
            spawn_msg.contains("--goal <GOAL> (or --contract <FILE|->)")
                && !spawn_msg.contains("<PARENT> (or"),
            "{spawn_msg}"
        );

        for (args, alternative) in [
            (&["vlv", "init"][..], "--contract <FILE|->"),
            (&["vlv", "spawn", "n1"], "--contract <FILE|->"),
            (&["vlv", "report", "n1"], "--file <FILE|->"),
        ] {
            let envelope = parse_error(args);
            let message = envelope["error"]["message"].as_str().unwrap();
            assert!(message.contains(alternative), "{message}");
            assert!(!message.contains("Usage:"));
        }
    }

    #[test]
    fn root_and_nested_help_group_global_options() {
        for args in [
            &["vlv", "--help"][..],
            &["vlv", "spawn", "--help"],
            &["vlv", "note", "list", "--help"],
        ] {
            let help = Cli::try_parse_from(args).err().unwrap().to_string();
            let (_, globals) = help.split_once("Global Options:").unwrap();
            assert!(globals.contains("--state"));
            assert!(globals.contains("--as"));
        }
    }

    #[test]
    fn interactive_help_only_for_bare_command() {
        let bare = vec![OsString::from("vlv")];
        assert!(should_render_interactive_help(&bare, true));
        assert!(!should_render_interactive_help(&bare, false));
        for args in [
            &["vlv", "--state", "dir"][..],
            &["vlv", "--state", "dir", "note"],
            &["vlv", "spawn"],
        ] {
            assert!(!should_render_interactive_help(
                &args.iter().map(OsString::from).collect::<Vec<_>>(),
                true
            ));
        }
    }
}
