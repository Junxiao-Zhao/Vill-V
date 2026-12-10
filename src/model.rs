use std::{path::PathBuf, str::FromStr};

use clap::{Args, ValueEnum};
use serde::{de, Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use crate::error::VlvError;

macro_rules! text_enum {
    ($name:ident { $($variant:ident => $text:literal),+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }

        impl FromStr for $name {
            type Err = VlvError;

            fn from_str(text: &str) -> Result<Self, VlvError> {
                match text {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(VlvError::usage(
                        format!("invalid {} {text:?}; use one of {}", stringify!($name), [$($text),+].join(", ")),
                        json!({"value": text, "allowed_values": [$($text),+]}),
                    )),
                }
            }
        }
    };
}

text_enum!(NodeStatus {
    Pending => "pending", Active => "active", Done => "done",
    Failed => "failed", Cancelled => "cancelled"
});
text_enum!(ReportStatus { Done => "done", Failed => "failed" });
text_enum!(AskStatus { Open => "open", Answered => "answered", Cancelled => "cancelled" });
text_enum!(NoteScope { Run => "run", Subtree => "subtree" });

impl NodeStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

impl From<ReportStatus> for NodeStatus {
    fn from(status: ReportStatus) -> Self {
        match status {
            ReportStatus::Done => Self::Done,
            ReportStatus::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, Args)]
#[serde(deny_unknown_fields)]
pub struct BudgetSpec {
    #[arg(long)]
    pub max_depth: Option<u32>,
    #[arg(long)]
    pub max_children: Option<u32>,
    #[arg(long)]
    pub max_retries: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    #[serde(deserialize_with = "deserialize_nonblank")]
    pub goal: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub budget: BudgetSpec,
    #[serde(default)]
    pub inputs: Vec<Value>,
}

fn deserialize_nonblank<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.trim().is_empty() {
        return Err(de::Error::custom("write non-blank text"));
    }
    Ok(text)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReportPayload {
    pub status: ReportStatus,
    #[serde(deserialize_with = "deserialize_nonblank")]
    pub summary: String,
    #[serde(default)]
    pub outputs: Vec<Value>,
    pub score: Option<Value>,
    #[serde(default)]
    pub escalations: Vec<Value>,
    #[serde(default)]
    pub followups: Vec<Value>,
}

#[derive(Debug, Serialize)]
pub struct RunRecord {
    pub id: String,
    pub root_node_id: String,
    pub workspace: PathBuf,
    pub max_depth: Option<u32>,
    pub notify_cmd: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct NodeRecord {
    pub id: String,
    pub run_id: String,
    pub parent_id: Option<String>,
    pub depth: u32,
    pub status: NodeStatus,
    pub attempt: u64,
    pub retry_count: u32,
    pub contract_version: u64,
    pub contract: Contract,
    #[serde(skip)]
    pub spawn_fingerprint: String,
    pub last_report: Option<ReportPayload>,
    pub last_report_attempt: Option<u64>,
    pub claimed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct AskRecord {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt: u64,
    pub status: AskStatus,
    pub question: String,
    pub options: Vec<Value>,
    pub context_refs: Vec<Value>,
    pub answer_text: Option<String>,
    pub selected_option: Option<String>,
    pub artifact_refs: Vec<Value>,
    pub rationale: Option<String>,
    pub created_at: String,
    pub answered_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NoteRecord {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub author_node_id: String,
    pub scope: NoteScope,
    pub topic: Option<String>,
    pub content: String,
    pub supersedes_note_id: Option<String>,
    pub created_at: String,
    pub superseded: bool,
}

pub fn canonical_spawn_fingerprint(after_sorted: &[String], contract_json: &str) -> String {
    format!(
        "{{\"after\":{},\"contract\":{contract_json}}}",
        json!(after_sorted)
    )
}

#[derive(Args)]
pub struct InitArgs {
    #[arg(long, required_unless_present = "contract")]
    pub goal: Option<String>,
    #[arg(long)]
    pub workspace: Option<PathBuf>,
    #[command(flatten)]
    pub budget: BudgetSpec,
    #[arg(long)]
    pub notify: Option<String>,
    #[arg(long)]
    pub new_run: bool,
    #[arg(long, value_name = "FILE|-")]
    pub contract: Option<PathBuf>,
}

#[derive(Args)]
pub struct SpawnArgs {
    pub parent: String,
    #[arg(long, required_unless_present = "contract")]
    pub goal: Option<String>,
    #[arg(long)]
    pub scope: Option<String>,
    #[arg(long)]
    pub acceptance: Option<String>,
    #[command(flatten)]
    pub budget: BudgetSpec,
    #[arg(long, conflicts_with_all = ["goal", "scope", "acceptance", "max_depth", "max_children", "max_retries"], value_name = "FILE|-")]
    pub contract: Option<PathBuf>,
    #[arg(long, value_name = "NODE_ID")]
    pub after: Vec<String>,
    #[arg(long)]
    pub key: Option<String>,
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct ResumeArgs {
    pub node: String,
    #[arg(long)]
    pub attempt: Option<u64>,
    #[arg(long, default_value_t = 10)]
    pub notes_limit: usize,
}

#[derive(Args)]
pub struct ShowArgs {
    pub node: String,
    #[arg(long, default_value_t = 10)]
    pub notes_limit: usize,
}

#[derive(Args)]
pub struct TreeArgs {
    #[arg(long)]
    pub run: Option<String>,
    #[arg(long)]
    pub node: Option<String>,
    #[arg(long)]
    pub all: bool,
}

#[derive(Args)]
pub struct NextArgs {
    pub node: Option<String>,
    #[arg(long)]
    pub explain: bool,
}

#[derive(Args)]
pub struct ReportArgs {
    pub node: String,
    #[arg(long, conflicts_with_all = ["status", "summary", "output"], value_name = "FILE|-")]
    pub file: Option<PathBuf>,
    #[arg(long, requires = "summary", required_unless_present = "file")]
    pub status: Option<ReportStatus>,
    #[arg(long, requires = "status")]
    pub summary: Option<String>,
    #[arg(long, requires = "status")]
    pub output: Vec<String>,
    #[arg(long)]
    pub attempt: Option<u64>,
    #[arg(long)]
    pub contract_version: Option<u64>,
}

#[derive(Args)]
pub struct FailArgs {
    pub node: String,
    #[arg(long)]
    pub attempt: Option<u64>,
    #[arg(long)]
    pub target_attempt: Option<u64>,
    #[arg(long)]
    pub cascade: bool,
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Args)]
pub struct RetryArgs {
    pub node: String,
    #[arg(long)]
    pub attempt: Option<u64>,
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Args)]
pub struct CancelArgs {
    pub node: String,
    #[arg(long)]
    pub attempt: Option<u64>,
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Args)]
pub struct AmendArgs {
    pub node: String,
    #[arg(long)]
    pub expected_contract_version: Option<u64>,
    #[arg(long, value_name = "FILE|-")]
    pub contract: Option<PathBuf>,
    #[arg(long, value_name = "NODE_ID")]
    pub drop_after: Vec<String>,
    #[arg(long, value_name = "NODE_ID")]
    pub add_after: Vec<String>,
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct AskArgs {
    pub node: String,
    #[arg(long)]
    pub question: String,
    #[arg(long = "option")]
    pub options: Vec<String>,
    #[arg(long = "context-ref")]
    pub context_refs: Vec<String>,
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct AnswerArgs {
    pub ask_id: String,
    #[arg(long)]
    pub text: String,
    #[arg(long)]
    pub option: Option<String>,
    #[arg(long = "artifact")]
    pub artifacts: Vec<String>,
    #[arg(long)]
    pub rationale: Option<String>,
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct NoteAddArgs {
    pub node: String,
    #[arg(long)]
    pub content: String,
    #[arg(long, default_value = "run")]
    pub scope: NoteScope,
    #[arg(long)]
    pub topic: Option<String>,
    #[arg(long)]
    pub supersedes: Option<String>,
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct NoteListArgs {
    #[arg(long)]
    pub run: Option<String>,
    #[arg(long)]
    pub node: Option<String>,
    #[arg(long)]
    pub scope: Option<NoteScope>,
    #[arg(long)]
    pub topic: Option<String>,
    #[arg(long)]
    pub include_superseded: bool,
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
}
