use std::{
    ffi::OsString,
    io::IsTerminal,
    path::{Path, PathBuf},
};

use clap::{
    error::{ContextKind, ErrorKind},
    CommandFactory, Parser, Subcommand,
};
use serde_json::json;

use crate::{
    error::VlvError,
    model::{
        AmendArgs, AnswerArgs, AskArgs, CancelArgs, FailArgs, InitArgs, NextArgs, NoteAddArgs,
        NoteListArgs, ReportArgs, ResumeArgs, RetryArgs, ShowArgs, SpawnArgs, TreeArgs,
    },
    ops::{collab, execution, lifecycle, views},
    protocol::{render_error, render_success, resolve_state_dir, CommandOutput},
};

/// Durable task state and orchestration CLI for Vill-V.
#[derive(Parser)]
#[command(name = "vlv", version)]
struct Cli {
    /// Directory containing the shared state database
    #[arg(long, env = "VLV_STATE", global = true, value_name = "DIR")]
    state: Option<PathBuf>,
    /// Acting node ID for write commands
    #[arg(long = "as", global = true, value_name = "NODE_ID")]
    actor: Option<String>,
    /// Render human-readable text
    #[arg(long, global = true)]
    human: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Initialize a run and its root node
    Init(InitArgs),
    /// Register a child under an active parent
    Spawn(SpawnArgs),
    /// Claim a child with its current attempt
    Resume(ResumeArgs),
    /// Inspect a node's recovery context
    Show(ShowArgs),
    /// Inspect the task tree and open asks
    Tree(TreeArgs),
    /// Inspect the scheduling state of direct children
    Next(NextArgs),
    /// Submit a done or failed report
    Report(ReportArgs),
    /// Mark a descendant failed
    Fail(FailArgs),
    /// Reset a failed node for another attempt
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
}

#[derive(Subcommand)]
enum NoteCommand {
    Add(NoteAddArgs),
    List(NoteListArgs),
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
        }
    }
}

fn should_render_interactive_help(args: &[OsString], is_tty: bool) -> bool {
    args.len() == 1 && is_tty
}

pub fn run_from<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<_> = args.into_iter().map(Into::into).collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            use ErrorKind::{DisplayHelp, DisplayVersion};
            if matches!(error.kind(), DisplayHelp | DisplayVersion) {
                print!("{error}");
                return 0;
            }
            if should_render_interactive_help(&args, std::io::stdout().is_terminal()) {
                print!("{}", Cli::command().render_help());
                return 2;
            }
            let human = args
                .iter()
                .skip(1)
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == "--human");
            let raw = error.to_string();
            let message = raw.strip_prefix("error: ").unwrap_or(&raw);
            let argument = error.get(ContextKind::InvalidArg).map(ToString::to_string);
            return print_error(
                "cli",
                &VlvError::usage(
                    message,
                    json!({
                        "kind": format!("{:?}", error.kind()), "argument": argument,
                    }),
                ),
                human,
            );
        }
    };
    let state = match cli
        .state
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
        Err(error) => return print_error("cli", &error, cli.human),
    };
    let (command, result) = cli.command.dispatch(&state, cli.actor.as_deref());
    match result {
        Ok(output) => {
            println!("{}", render_success(&output, cli.human));
            0
        }
        Err(error) => print_error(command, &error, cli.human),
    }
}

fn print_error(command: &str, error: &VlvError, human: bool) -> i32 {
    println!("{}", render_error(command, error, human));
    error.exit_code()
}

#[cfg(test)]
mod tests {
    use super::*;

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
