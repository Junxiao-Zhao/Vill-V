use std::{
    ffi::OsString,
    io::IsTerminal,
    path::{Path, PathBuf},
};

use clap::{error::ErrorKind, CommandFactory, Parser, Subcommand};

use crate::{
    error::VlvError,
    model::{
        AmendArgs, AmendBy, AnswerArgs, AskArgs, BindArgs, CancelArgs, DecideArgs, DecisionScope,
        EventArgs, ExportArgs, ExportFormat, GatherPolicy, InboxArgs, InitArgs, LeaseArgs,
        LocateArgs, NextArgs, NodeKind, NoteAddArgs, NoteListArgs, PickArgs, ReleaseArgs,
        ReportArgs, ReportStatus, ResumeArgs, RetryArgs, SpawnArgs, TreeArgs, WaitArgs,
    },
    ops::{collab, execution, lifecycle, views, wait},
    protocol::{render_error, render_success, resolve_state_dir, CommandOutput},
};

/// Durable state and orchestration CLI for Vill-V
#[rustfmt::skip]
#[derive(Parser)]
#[command(name = "vlv", version, about = "Durable state and orchestration CLI for Vill-V")]
struct Cli {
    /// Path to the shared state directory outside worktrees
    #[arg(long, env = "VLV_STATE", global = true, value_name = "DIR")] state: Option<PathBuf>,
    /// Acting logical node ID for lightweight tree-relation guardrails
    #[arg(id = "actor", long = "as", env = "VLV_ACTOR", global = true, value_name = "NODE_ID")]
    actor: Option<String>,
    /// Render human-readable text instead of JSON
    #[arg(long, global = true)] human: bool,
    #[command(subcommand)] command: Command,
}

#[rustfmt::skip]
#[derive(Subcommand)]
enum Command {
    /// Initialize a new run and root node in the state directory
    Init {
        #[arg(long)] goal: String,
        #[arg(long)] workspace: Option<PathBuf>,
        #[arg(long)] roles: Option<PathBuf>,
        #[arg(long)] notify: Option<String>,
        #[arg(long)] contract: Option<PathBuf>,
        #[arg(long)] new_run: bool,
    },
    /// Register a child thread or worker node under a parent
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
    /// Claim a pending/blocked node and print its bounded context summary
    Resume {
        node: String,
        #[arg(long)] handle: Option<String>,
        #[arg(long)] model: Option<String>,
        #[arg(long, default_value_t = 10)] notes_limit: usize,
    },
    /// Bind a harness execution handle to an existing node
    Bind { node: String, #[arg(long)] handle: String },
    /// Locate active candidate nodes by workspace prefix or handle
    Locate {
        #[arg(long)] workspace: Option<PathBuf>,
        #[arg(long)] handle: Option<String>,
        #[arg(long)] all: bool,
        #[arg(long, default_value_t = 5)] limit: usize,
    },
    /// List ready or pending-confirmation nodes in a subtree
    Next { node: Option<String>, #[arg(long)] explain: bool },
    /// Append a custom event to a node's log
    Event { node: String, event_type: String, #[arg(long)] data: Option<String> },
    /// Submit a node report and transition to done, failed, or blocked
    Report {
        node: String,
        #[arg(long, conflicts_with_all = ["status", "summary"], required_unless_present = "status")]
        file: Option<PathBuf>,
        #[arg(long, requires = "summary", conflicts_with = "file", required_unless_present = "file")]
        status: Option<ReportStatus>,
        #[arg(long, requires = "status", conflicts_with = "file")]
        summary: Option<String>,
    },
    /// Reset a failed node back to pending while preserving history and --after links
    Retry { node: String, #[arg(long)] reason: Option<String> },
    /// Mark a child as selected inside a pick:k container
    Pick { container: String, child: String },
    /// Cancel a node and cascade cancellation across its subtree
    Cancel { node: String, #[arg(long)] reason: Option<String> },
    /// Amend a node's contract with an audit record
    Amend { node: String, #[arg(long)] contract: PathBuf, #[arg(long)] by: AmendBy },
    /// Open a human question or blocking approval gate
    Ask {
        node: String,
        #[arg(long)] question: String,
        #[arg(long)] option: Vec<String>,
        #[arg(long)] context_ref: Vec<String>,
        #[arg(long)] non_blocking: bool,
    },
    /// Atomically answer an open ask and record a scoped decision
    Answer {
        ask_id: String,
        #[arg(long)] text: String,
        #[arg(long)] option: Option<String>,
        #[arg(long)] artifact: Vec<String>,
        #[arg(long, default_value = "self")] scope: DecisionScope,
        #[arg(long)] rationale: Option<String>,
    },
    /// Record an unprompted human decision on a node
    Decide {
        node: String,
        #[arg(long)] summary: String,
        #[arg(long, default_value = "self")] scope: DecisionScope,
        #[arg(long)] rationale: Option<String>,
        #[arg(long)] artifact: Vec<String>,
    },
    /// Add or query shared knowledge board notes
    Note { #[command(subcommand)] command: NoteCommand },
    /// Acquire a named capacity slot for a node
    Lease {
        node: String,
        resource: String,
        #[arg(long)] capacity: Option<u32>,
        #[arg(long)] ttl: Option<u64>,
    },
    /// Release a previously leased capacity slot
    Release { node: String, resource: String },
    /// Long-poll for subtree events, open asks, or relay work
    Wait {
        node: String,
        #[arg(long, default_value_t = 0)] since: i64,
        #[arg(long, default_value_t = 30)] timeout: u64,
        #[arg(long, default_value_t = 50)] limit: usize,
    },
    /// Inspect the node tree and status summary
    Tree { #[arg(long)] run: Option<String>, #[arg(long)] node: Option<String> },
    /// List open (or all) human asks in a run or subtree
    Inbox { #[arg(long)] run: Option<String>, #[arg(long)] node: Option<String>, #[arg(long)] all: bool },
    /// Export full run state as JSON or Markdown
    Export {
        #[arg(long)] run: Option<String>,
        #[arg(long, default_value = "json")] format: ExportFormat,
        #[arg(long)] out: Option<PathBuf>,
    },
}

#[rustfmt::skip]
#[derive(Subcommand)]
enum NoteCommand {
    /// Append a note to the shared knowledge board
    Add {
        node: String,
        #[arg(long)] content: String,
        #[arg(long, default_value = "*")] scope: String,
        #[arg(long)] supersedes: Option<String>,
    },
    /// List notes from the shared knowledge board
    List {
        #[arg(long)] run: Option<String>,
        #[arg(long)] node: Option<String>,
        #[arg(long)] scope: Option<String>,
        #[arg(long)] include_superseded: bool,
        #[arg(long, default_value_t = 50)] limit: usize,
    },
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
            Self::Report { node, file, status, summary } => (
                "report", execution::cmd_report(state, actor, ReportArgs { node_id: node, file, status, summary }),
            ),
            Self::Retry { node, reason } => ("retry", execution::cmd_retry(state, actor, RetryArgs { node_id: node, reason })),
            Self::Pick { container, child } => (
                "pick", execution::cmd_pick(state, actor, PickArgs { container_id: container, child_id: child }),
            ),
            Self::Cancel { node, reason } => ("cancel", execution::cmd_cancel(state, actor, CancelArgs { node_id: node, reason })),
            Self::Amend { node, contract, by } => (
                "amend", execution::cmd_amend(state, actor, AmendArgs { node_id: node, contract, by }),
            ),
            Self::Ask { node, question, option, context_ref, non_blocking } => (
                "ask", collab::cmd_ask(state, actor, AskArgs {
                    node_id: node, question, options: option, context_refs: context_ref, non_blocking,
                }),
            ),
            Self::Answer { ask_id, text, option, artifact, scope, rationale } => (
                "answer", collab::cmd_answer(state, actor, AnswerArgs { ask_id, text, option, artifacts: artifact, scope, rationale }),
            ),
            Self::Decide { node, summary, scope, rationale, artifact } => (
                "decide", collab::cmd_decide(state, actor, DecideArgs { node_id: node, summary, scope, rationale, artifacts: artifact }),
            ),
            Self::Note { command } => match command {
                NoteCommand::Add { node, content, scope, supersedes } => (
                    "note add", collab::cmd_note_add(state, actor, NoteAddArgs { node_id: node, content, scope, supersedes }),
                ),
                NoteCommand::List { run, node, scope, include_superseded, limit } => (
                    "note list", collab::cmd_note_list(state, NoteListArgs { run_id: run, node_id: node, scope, include_superseded, limit }),
                ),
            },
            Self::Lease { node, resource, capacity, ttl } => (
                "lease", collab::cmd_lease(state, actor, LeaseArgs { node_id: node, resource, capacity, ttl }),
            ),
            Self::Release { node, resource } => (
                "release", collab::cmd_release(state, actor, ReleaseArgs { node_id: node, resource }),
            ),
            Self::Wait { node, since, timeout, limit } => (
                "wait", wait::cmd_wait(state, actor, WaitArgs { node_id: node, since, timeout, limit }),
            ),
            Self::Tree { run, node } => ("tree", views::cmd_tree(state, TreeArgs { run_id: run, node_id: node })),
            Self::Inbox { run, node, all } => ("inbox", views::cmd_inbox(state, InboxArgs { run_id: run, node_id: node, all })),
            Self::Export { run, format, out } => ("export", views::cmd_export(state, ExportArgs { run_id: run, format, out })),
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
            use ErrorKind::{
                DisplayHelp, DisplayHelpOnMissingArgumentOrSubcommand, DisplayVersion,
                MissingSubcommand,
            };
            if matches!(error.kind(), DisplayHelp | DisplayVersion) {
                print!("{error}");
                return 0;
            }
            if std::io::stdout().is_terminal() {
                if error.kind() == DisplayHelpOnMissingArgumentOrSubcommand {
                    print!("{error}");
                    return 2;
                }
                if error.kind() == MissingSubcommand
                    && !args.iter().skip(1).any(|arg| arg == "note")
                {
                    print!("{}", Cli::command().render_help());
                    return 2;
                }
            }
            let human = args
                .iter()
                .skip(1)
                .take_while(|arg| *arg != "--")
                .any(|arg| arg == "--human");
            let raw = error.to_string();
            let message = raw.strip_prefix("error: ").unwrap_or(&raw);
            return print_error("cli", &VlvError::usage(message), human);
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
    if !human {
        eprintln!("vlv {command}: {error}");
    }
    error.exit_code()
}
