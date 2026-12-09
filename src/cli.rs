use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use clap::{error::ErrorKind, Parser, Subcommand};

use crate::{
    error::VlvError,
    model::{
        AmendArgs, AmendBy, BindArgs, CancelArgs, EventArgs, GatherPolicy, InitArgs, LocateArgs,
        NextArgs, NodeKind, PickArgs, ReportArgs, ResumeArgs, RetryArgs, SpawnArgs,
    },
    ops::{execution, lifecycle},
    protocol::{render_error, render_success, resolve_state_dir, CommandOutput},
};

#[rustfmt::skip]
#[derive(Parser)]
#[command(name = "vlv", version)]
struct Cli {
    #[arg(long, env = "VLV_STATE", global = true, value_name = "DIR")] state: Option<PathBuf>,
    #[arg(id = "actor", long = "as", env = "VLV_ACTOR", global = true, value_name = "NODE_ID")]
    actor: Option<String>,
    #[arg(long, global = true)] human: bool,
    #[command(subcommand)] command: Command,
}

#[rustfmt::skip]
#[derive(Subcommand)]
enum Command {
    Init {
        #[arg(long)] goal: String,
        #[arg(long)] workspace: Option<PathBuf>,
        #[arg(long)] roles: Option<PathBuf>,
        #[arg(long)] notify: Option<String>,
        #[arg(long)] contract: Option<PathBuf>,
        #[arg(long)] new_run: bool,
    },
    Spawn {
        parent: String,
        #[arg(long)] kind: NodeKind,
        #[arg(long)] role: Option<String>,
        #[arg(long, num_args = 1.., value_delimiter = ',')] after: Vec<String>,
        #[arg(long, default_value = "all")] gather: GatherPolicy,
        #[arg(long)] round: Option<String>,
        #[arg(long)] contract: PathBuf,
        #[arg(long)] key: Option<String>,
    },
    Resume {
        node: String,
        #[arg(long)] handle: Option<String>,
        #[arg(long)] model: Option<String>,
        #[arg(long, default_value_t = 10)] notes_limit: usize,
    },
    Bind { node: String, #[arg(long)] handle: String },
    Locate {
        #[arg(long)] workspace: Option<PathBuf>,
        #[arg(long)] handle: Option<String>,
        #[arg(long)] all: bool,
        #[arg(long, default_value_t = 5)] limit: usize,
    },
    Next { node: Option<String>, #[arg(long)] explain: bool },
    Event { node: String, event_type: String, #[arg(long)] data: Option<String> },
    Report { node: String, #[arg(long)] file: PathBuf },
    Retry { node: String, #[arg(long)] reason: Option<String> },
    Pick { container: String, child: String },
    Cancel { node: String, #[arg(long)] reason: Option<String> },
    Amend { node: String, #[arg(long)] contract: PathBuf, #[arg(long)] by: AmendBy },
}

impl Command {
    #[rustfmt::skip]
    fn dispatch(self, state: &Path, actor: Option<&str>) -> (&'static str, Result<CommandOutput, VlvError>) {
        match self {
            Self::Init { goal, workspace, roles, notify, contract, new_run } => (
                "init", lifecycle::cmd_init(state, InitArgs { goal, workspace, roles, notify, contract, new_run }),
            ),
            Self::Spawn { parent, kind, role, after, gather, round, contract, key } => (
                "spawn", lifecycle::cmd_spawn(state, actor, SpawnArgs {
                    parent_id: parent, kind, role, after, gather, round_loop: round, contract, key,
                }),
            ),
            Self::Resume { node, handle, model, notes_limit } => (
                "resume", lifecycle::cmd_resume(state, actor, ResumeArgs { node_id: node, handle, model, notes_limit }),
            ),
            Self::Bind { node, handle } => ("bind", lifecycle::cmd_bind(state, actor, BindArgs { node_id: node, handle })),
            Self::Locate { workspace, handle, all, limit } => (
                "locate", lifecycle::cmd_locate(state, LocateArgs { workspace, handle, all, limit }),
            ),
            Self::Next { node, explain } => ("next", execution::cmd_next(state, NextArgs { node_id: node, explain })),
            Self::Event { node, event_type, data } => (
                "event", execution::cmd_event(state, actor, EventArgs { node_id: node, event_type, data }),
            ),
            Self::Report { node, file } => ("report", execution::cmd_report(state, actor, ReportArgs { node_id: node, file })),
            Self::Retry { node, reason } => ("retry", execution::cmd_retry(state, actor, RetryArgs { node_id: node, reason })),
            Self::Pick { container, child } => (
                "pick", execution::cmd_pick(state, actor, PickArgs { container_id: container, child_id: child }),
            ),
            Self::Cancel { node, reason } => ("cancel", execution::cmd_cancel(state, actor, CancelArgs { node_id: node, reason })),
            Self::Amend { node, contract, by } => (
                "amend", execution::cmd_amend(state, actor, AmendArgs { node_id: node, contract, by }),
            ),
        }
    }
}

pub fn run_from<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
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
            let human = args
                .iter()
                .skip(1)
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == "--human");
            return print_error("cli", &VlvError::usage(error.to_string()), human);
        }
    };
    let state = match cli
        .state
        .as_deref()
        .ok_or_else(|| VlvError::usage("missing required --state <dir> or VLV_STATE"))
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
    eprintln!("vlv {command}: {error}");
    error.exit_code()
}
