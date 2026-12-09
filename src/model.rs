use std::{collections::BTreeMap, fmt, path::PathBuf, str::FromStr};

use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};

use crate::error::VlvError;

macro_rules! text_enum {
    ($name:ident { $($variant:ident => $text:literal),+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }

        text_enum!(@impl $name { $($variant => $text),+ });
    };
    (@impl $name:ident { $($variant:ident => $text:literal),+ }) => {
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
                    _ => Err(VlvError::usage(format!("invalid {}: {text}", stringify!($name)))),
                }
            }
        }
    };
}

text_enum!(NodeKind { Thread => "thread", Worker => "worker" });
text_enum!(NodeStatus {
    Pending => "pending", Running => "running", Blocked => "blocked",
    Failed => "failed", Done => "done", Cancelled => "cancelled"
});
text_enum!(AmendBy { Parent => "parent", Human => "human" });
text_enum!(ReportStatus { Done => "done", Failed => "failed", Blocked => "blocked" });
text_enum!(DecisionScope { SelfScope => "self", ParentContract => "parent_contract", Global => "global" });

impl fmt::Display for DecisionScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Markdown,
}

text_enum!(@impl ExportFormat { Json => "json", Markdown => "markdown" });

impl NodeStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

impl From<ReportStatus> for NodeStatus {
    fn from(status: ReportStatus) -> Self {
        match status {
            ReportStatus::Done => Self::Done,
            ReportStatus::Failed => Self::Failed,
            ReportStatus::Blocked => Self::Blocked,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GatherPolicy {
    #[default]
    All,
    Pick(u32),
}

impl GatherPolicy {
    pub fn to_db_string(self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Pick(count) => format!("pick:{count}"),
        }
    }
}

pub fn parse_gather(text: &str) -> Result<GatherPolicy, VlvError> {
    if text == "all" {
        return Ok(GatherPolicy::All);
    }
    text.strip_prefix("pick:")
        .and_then(|count| count.parse::<u32>().ok())
        .filter(|&count| count > 0)
        .map(GatherPolicy::Pick)
        .ok_or_else(|| VlvError::usage("gather must be all or pick:<positive integer>"))
}

impl FromStr for GatherPolicy {
    type Err = VlvError;

    fn from_str(text: &str) -> Result<Self, VlvError> {
        parse_gather(text)
    }
}

impl Serialize for GatherPolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_db_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScopeSpec {
    Text(String),
    Structured {
        description: String,
        paths: Vec<String>,
    },
}

impl ScopeSpec {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text)
            | Self::Structured {
                description: text, ..
            } => text,
        }
    }

    pub fn paths(&self) -> &[String] {
        match self {
            Self::Text(_) => &[],
            Self::Structured { paths, .. } => paths,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BudgetSpec {
    pub max_depth: Option<u32>,
    pub max_children: Option<u32>,
    #[serde(default)]
    pub max_rounds: BTreeMap<String, u32>,
    #[serde(flatten, deserialize_with = "deserialize_budget_extra")]
    pub extra: BTreeMap<String, Value>,
}

fn deserialize_budget_extra<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Value>, D::Error> {
    let extra = BTreeMap::<String, Value>::deserialize(deserializer)?;
    for (key, value) in &extra {
        if key.starts_with("max_rounds.") {
            u32::deserialize(value).map_err(|err| de::Error::custom(format!("{key}: {err}")))?;
        }
    }
    Ok(extra)
}

impl BudgetSpec {
    pub fn effective_max_rounds(&self, loop_name: &str) -> Option<u32> {
        self.max_rounds.get(loop_name).copied().or_else(|| {
            self.extra
                .get(&format!("max_rounds.{loop_name}"))
                .map(|value| {
                    u32::deserialize(value)
                        .expect("flat round limit must be an unsigned 32-bit integer")
                })
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contract {
    #[serde(deserialize_with = "deserialize_goal")]
    pub goal: String,
    pub scope: ScopeSpec,
    pub acceptance: String,
    #[serde(default)]
    pub budget: BudgetSpec,
    pub report: Option<String>,
    pub pattern: Option<String>,
    pub role: Option<String>,
    #[serde(default)]
    pub differ_from: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<Value>,
}

fn deserialize_goal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let goal = String::deserialize(deserializer)?;
    if goal.trim().is_empty() {
        return Err(de::Error::custom("contract goal must not be empty"));
    }
    Ok(goal)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportPayload {
    pub status: ReportStatus,
    pub summary: String,
    #[serde(default)]
    pub outputs: Vec<Value>,
    pub score: Option<Value>,
    #[serde(default)]
    pub escalations: Vec<Value>,
    #[serde(default)]
    pub followups: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    pub id: String,
    pub root_node_id: String,
    pub workspace: PathBuf,
    pub notify_cmd: Option<String>,
    pub roles: BTreeMap<String, String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeRecord {
    pub id: String,
    pub run_id: String,
    pub parent_id: Option<String>,
    pub depth: u32,
    pub kind: NodeKind,
    pub role: Option<String>,
    pub actual_model: Option<String>,
    pub status: NodeStatus,
    pub gather: GatherPolicy,
    pub round_loop: Option<String>,
    pub round_index: Option<u32>,
    pub idempotency_key: Option<String>,
    #[serde(skip)]
    pub spawn_fingerprint: String,
    pub contract: Contract,
    pub contract_version: u32,
    pub handle: Option<String>,
    pub workspace: PathBuf,
    pub claimed_at: Option<String>,
    pub picked: bool,
    pub last_report: Option<ReportPayload>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AskSummary {
    pub id: String,
    pub node_id: String,
    pub question: String,
    pub options: Vec<Value>,
    pub context_refs: Vec<Value>,
    pub blocking: bool,
    pub created_at: String,
}

pub fn canonical_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let ordered: BTreeMap<_, _> = map
                .iter()
                .map(|(key, value)| (key.clone(), canonical_json_value(value)))
                .collect();
            Value::Object(ordered.into_iter().collect())
        }
        Value::Array(values) => Value::Array(values.iter().map(canonical_json_value).collect()),
        _ => value.clone(),
    }
}

pub fn canonical_spawn_fingerprint(
    kind: NodeKind,
    role: Option<&str>,
    gather: GatherPolicy,
    round_loop: Option<&str>,
    after_sorted: &[String],
    contract: &Contract,
) -> String {
    canonical_json_value(&json!({
        "kind": kind, "role": role, "gather": gather, "round_loop": round_loop,
        "after": after_sorted, "contract": contract,
    }))
    .to_string()
}

pub struct InitArgs {
    pub goal: String,
    pub workspace: Option<PathBuf>,
    pub roles: Option<PathBuf>,
    pub notify: Option<String>,
    pub contract: Option<PathBuf>,
    pub new_run: bool,
}

pub struct SpawnArgs {
    pub parent_id: String,
    pub kind: NodeKind,
    pub role: Option<String>,
    pub after: Vec<String>,
    pub gather: GatherPolicy,
    pub round_loop: Option<String>,
    pub contract: PathBuf,
    pub key: Option<String>,
}

pub struct ResumeArgs {
    pub node_id: String,
    pub handle: Option<String>,
    pub model: Option<String>,
    pub notes_limit: usize,
}

pub struct BindArgs {
    pub node_id: String,
    pub handle: String,
}

pub struct LocateArgs {
    pub workspace: Option<PathBuf>,
    pub handle: Option<String>,
    pub all: bool,
    pub limit: usize,
}

pub struct NextArgs {
    pub node_id: Option<String>,
    pub explain: bool,
}

pub struct EventArgs {
    pub node_id: String,
    pub event_type: String,
    pub data: Option<String>,
}

pub struct ReportArgs {
    pub node_id: String,
    pub file: Option<PathBuf>,
    pub status: Option<ReportStatus>,
    pub summary: Option<String>,
}

pub struct RetryArgs {
    pub node_id: String,
    pub reason: Option<String>,
}

pub struct PickArgs {
    pub container_id: String,
    pub child_id: String,
}

pub struct CancelArgs {
    pub node_id: String,
    pub reason: Option<String>,
}

pub struct AmendArgs {
    pub node_id: String,
    pub contract: PathBuf,
    pub by: AmendBy,
}

pub struct AskArgs {
    pub node_id: String,
    pub question: String,
    pub options: Vec<String>,
    pub context_refs: Vec<String>,
    pub non_blocking: bool,
}

pub struct AnswerArgs {
    pub ask_id: String,
    pub text: String,
    pub option: Option<String>,
    pub artifacts: Vec<String>,
    pub scope: DecisionScope,
    pub rationale: Option<String>,
}

pub struct DecideArgs {
    pub node_id: String,
    pub summary: String,
    pub scope: DecisionScope,
    pub rationale: Option<String>,
    pub artifacts: Vec<String>,
}

pub struct NoteAddArgs {
    pub node_id: String,
    pub content: String,
    pub scope: String,
    pub supersedes: Option<String>,
}

pub struct NoteListArgs {
    pub run_id: Option<String>,
    pub node_id: Option<String>,
    pub scope: Option<String>,
    pub include_superseded: bool,
    pub limit: usize,
}

pub struct LeaseArgs {
    pub node_id: String,
    pub resource: String,
    pub capacity: Option<u32>,
    pub ttl: Option<u64>,
}

pub struct ReleaseArgs {
    pub node_id: String,
    pub resource: String,
}

pub struct WaitArgs {
    pub node_id: String,
    pub since: i64,
    pub timeout: u64,
    pub limit: usize,
}

pub struct TreeArgs {
    pub run_id: Option<String>,
    pub node_id: Option<String>,
}

pub struct InboxArgs {
    pub run_id: Option<String>,
    pub node_id: Option<String>,
    pub all: bool,
}

pub struct ExportArgs {
    pub run_id: Option<String>,
    pub format: ExportFormat,
    pub out: Option<PathBuf>,
}
