use std::{collections::BTreeMap, path::PathBuf, str::FromStr};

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
text_enum!(OnExhausted { PauseWait => "pause_wait", Escalate => "escalate" });
text_enum!(CooldownScope {
    Auto => "auto",
    Route => "route",
    QuotaGroup => "quota-group",
    Provider => "provider"
});
text_enum!(ResourceFilterMode { None => "none", Allowlist => "allowlist", Denylist => "denylist" });
text_enum!(ResourceHealth { Available => "available", Cooldown => "cooldown", Probing => "probing" });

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
    /// Maximum additional depth below this node, or the immutable run depth ceiling on init
    #[arg(long)]
    pub max_depth: Option<u32>,
    /// Maximum non-cancelled direct children, including done children
    #[arg(long)]
    pub max_children: Option<u32>,
    /// Maximum retries per node
    #[arg(long)]
    pub max_retries: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    #[serde(deserialize_with = "deserialize_nonblank_goal")]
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

fn deserialize_nonblank_goal<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    deserialize_nonblank(deserializer, "goal")
}

fn deserialize_nonblank_summary<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    deserialize_nonblank(deserializer, "summary")
}

fn deserialize_nonblank<'de, D: Deserializer<'de>>(
    deserializer: D,
    field: &str,
) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.trim().is_empty() {
        return Err(de::Error::custom(format!(
            "field `{field}` must be non-blank text"
        )));
    }
    Ok(text)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReportPayload {
    pub status: ReportStatus,
    #[serde(deserialize_with = "deserialize_nonblank_summary")]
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
    pub last_report: Option<ReportPayload>,
    pub last_report_attempt: Option<u64>,
    pub claimed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct AskRecord {
    #[serde(rename = "ask_id")]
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
    #[serde(rename = "note_id")]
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

#[derive(Debug, Serialize)]
pub struct NoteIndex {
    pub note_id: String,
    pub run_id: String,
    pub node_id: String,
    pub author_node_id: String,
    pub scope: NoteScope,
    pub topic: Option<String>,
    pub supersedes_note_id: Option<String>,
    pub created_at: String,
    pub superseded: bool,
}

#[derive(Args)]
pub struct InitArgs {
    /// Root goal, overriding the goal in --contract
    #[arg(long, required_unless_present = "contract")]
    pub goal: Option<String>,
    /// Workspace directory for the run (defaults to the current directory)
    #[arg(long)]
    pub workspace: Option<PathBuf>,
    #[command(flatten)]
    pub budget: BudgetSpec,
    /// Command to run after an ask is saved
    #[arg(long)]
    pub notify: Option<String>,
    /// Start a new run even if a non-terminal run already exists
    #[arg(long)]
    pub new_run: bool,
    /// Contract JSON file or '-' (reads stdin until EOF; deny_unknown_fields): {"goal":"..."} required; optional scope, acceptance, budget:{max_depth,max_children,max_retries}, inputs; --goal and --max-* override fields in this file
    #[arg(long, value_name = "FILE|-")]
    pub contract: Option<PathBuf>,
}

#[derive(Args)]
pub struct SpawnArgs {
    /// Active parent node ID
    pub parent: String,
    /// Child goal, supplied inline when --contract is absent
    #[arg(long, required_unless_present = "contract")]
    pub goal: Option<String>,
    /// Scope of work for the child
    #[arg(long)]
    pub scope: Option<String>,
    /// Conditions the child must satisfy before reporting done
    #[arg(long)]
    pub acceptance: Option<String>,
    #[command(flatten)]
    pub budget: BudgetSpec,
    /// Contract JSON file or '-' (reads stdin until EOF; deny_unknown_fields): {"goal":"..."} required; optional scope, acceptance, budget:{max_depth,max_children,max_retries}, inputs; mutually exclusive with inline contract fields
    #[arg(long, conflicts_with_all = ["goal", "scope", "acceptance", "max_depth", "max_children", "max_retries"], value_name = "FILE|-")]
    pub contract: Option<PathBuf>,
    /// Wait for this dependency node to complete (repeatable)
    #[arg(long, value_name = "NODE_ID")]
    pub after: Vec<String>,
    /// Parent-scoped idempotency key for this child
    #[arg(long)]
    pub key: Option<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct ResumeArgs {
    /// Child node ID to claim
    pub node: String,
    /// Expected attempt from this dispatch brief
    #[arg(long)]
    pub attempt: Option<u64>,
    /// Maximum applicable notes to include
    #[arg(long, default_value_t = 10)]
    pub notes_limit: usize,
}

#[derive(Args)]
pub struct ShowArgs {
    /// Node ID to inspect
    pub node: String,
    /// Include full note content, child reports, recent events, and subtree asks summary
    #[arg(long)]
    pub full: bool,
    /// Include the claim brief for a pending node (null for other statuses)
    #[arg(long)]
    pub brief: bool,
    /// Maximum applicable notes to include
    #[arg(long, default_value_t = 10)]
    pub notes_limit: usize,
}

#[derive(Args)]
pub struct TreeArgs {
    /// Show the specified run
    #[arg(long)]
    pub run: Option<String>,
    /// Show the subtree rooted at this node ID
    #[arg(long)]
    pub node: Option<String>,
    /// Include completed and cancelled runs (default: non-terminal runs with active or failed roots)
    #[arg(long)]
    pub all: bool,
}

#[derive(Args)]
pub struct NextArgs {
    /// Parent node ID (defaults to the root of the sole non-terminal run)
    pub node: Option<String>,
    /// Include blockers within the subtree and along external waits
    #[arg(long)]
    pub explain: bool,
}

#[derive(Args)]
pub struct ReportArgs {
    /// Node ID submitting its own report
    pub node: String,
    /// Report JSON file or '-' (reads stdin until EOF; deny_unknown_fields): {"status":"done|failed","summary":"..."} required; optional outputs, score, escalations, followups
    #[arg(long, conflicts_with_all = ["status", "summary", "output"], value_name = "FILE|-")]
    pub file: Option<PathBuf>,
    /// Report outcome when supplying a report inline
    #[arg(long, requires = "summary", required_unless_present = "file")]
    pub status: Option<ReportStatus>,
    /// Non-blank summary of the result
    #[arg(long, requires = "status")]
    pub summary: Option<String>,
    /// Output reference to attach to the report (repeatable)
    #[arg(long, requires = "status")]
    pub output: Vec<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
    /// Version of the contract fulfilled (required for non-root done reports)
    #[arg(long)]
    pub contract_version: Option<u64>,
}

#[derive(Args)]
pub struct FailArgs {
    /// Descendant node ID to mark failed
    pub node: String,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
    /// Expected attempt of the target execution, to reject stale failure callbacks
    #[arg(long)]
    pub target_attempt: Option<u64>,
    /// Cancel all pending, active, or failed descendants and their open asks
    #[arg(long)]
    pub cascade: bool,
    /// Reason for the failure
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Args)]
pub struct RetryArgs {
    /// Failed node ID; a child returns to pending with its attempt incremented (read via vlv next before redispatching)
    pub node: String,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
    /// Reason for retrying
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Args)]
pub struct CancelArgs {
    /// Node ID whose non-terminal subtree and open asks will be cancelled
    pub node: String,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
    /// Reason for cancellation
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(Args)]
pub struct AmendArgs {
    /// Node ID whose contract or dependencies will change
    pub node: String,
    /// Expected contract version for the amendment
    #[arg(long)]
    pub expected_contract_version: Option<u64>,
    /// Contract JSON file or '-' (reads stdin until EOF; deny_unknown_fields): {"goal":"..."} required; optional scope, acceptance, budget:{max_depth,max_children,max_retries}, inputs
    #[arg(long, value_name = "FILE|-")]
    pub contract: Option<PathBuf>,
    /// Remove an existing dependency on this node ID (repeatable)
    #[arg(long, value_name = "NODE_ID")]
    pub drop_after: Vec<String>,
    /// Add a dependency on this node ID (repeatable)
    #[arg(long, value_name = "NODE_ID")]
    pub add_after: Vec<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct AskArgs {
    /// Node ID requesting human input
    pub node: String,
    /// Non-blank question for the human
    #[arg(long)]
    pub question: String,
    /// Option to present to the human (repeatable)
    #[arg(long = "option")]
    pub options: Vec<String>,
    /// Supporting context reference (repeatable)
    #[arg(long = "context-ref")]
    pub context_refs: Vec<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct AnswerArgs {
    /// Open ask ID to answer
    pub ask_id: String,
    /// Non-blank human answer to record
    #[arg(long)]
    pub text: String,
    /// Label of the selected option (optional metadata)
    #[arg(long)]
    pub option: Option<String>,
    /// Artifact reference to attach to the answer (repeatable)
    #[arg(long = "artifact")]
    pub artifacts: Vec<String>,
    /// Reason for the answer
    #[arg(long)]
    pub rationale: Option<String>,
    /// Optional attempt of the acting root node
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct NoteAddArgs {
    /// Node ID on which to mount the note
    pub node: String,
    /// Non-blank note text
    #[arg(long)]
    pub content: String,
    /// Visibility of the note across the run or within the node subtree
    #[arg(long, default_value = "run")]
    pub scope: NoteScope,
    /// Topic used to filter shared notes
    #[arg(long)]
    pub topic: Option<String>,
    /// ID of a note on the same node and scope that this note replaces
    #[arg(long)]
    pub supersedes: Option<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct NoteListArgs {
    /// Run to inspect (defaults to the sole non-terminal run; required when several exist and --node is absent)
    #[arg(long)]
    pub run: Option<String>,
    /// List notes visible to this node ID; supply it to inspect subtree notes
    #[arg(long)]
    pub node: Option<String>,
    /// Filter by scope (without --node, only run-scoped notes are visible)
    #[arg(long)]
    pub scope: Option<NoteScope>,
    /// Filter notes by topic
    #[arg(long)]
    pub topic: Option<String>,
    /// Include notes that have been superseded
    #[arg(long)]
    pub include_superseded: bool,
    /// Maximum matching notes to return
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
}

#[derive(Args)]
pub struct TraceArgs {
    /// Run ID (find available runs with tree --all)
    #[arg(long)]
    pub run: String,
    /// Write a self-contained offline HTML report to a new file and emit a JSON receipt
    #[arg(long, value_name = "FILE")]
    pub html: Option<PathBuf>,
}

fn default_cost_factor() -> f64 {
    1.0
}

fn default_on_exhausted() -> OnExhausted {
    OnExhausted::PauseWait
}

fn non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

fn object_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(T);

    impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct ObjectVisitor<T>(std::marker::PhantomData<T>);

            impl<'de, T: Deserialize<'de>> de::Visitor<'de> for ObjectVisitor<T> {
                type Value = Object<T>;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a JSON object")
                }

                fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                    T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Object)
                }
            }

            deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
        }
    }

    BTreeMap::<String, Object<T>>::deserialize(deserializer).map(|map| {
        map.into_iter()
            .map(|(id, Object(value))| (id, value))
            .collect()
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourcePolicyInput {
    #[serde(default, deserialize_with = "non_null")]
    pub tier_order: Option<Vec<String>>,
    #[serde(default, deserialize_with = "object_map")]
    pub quota_groups: BTreeMap<String, QuotaGroupInput>,
    #[serde(default, deserialize_with = "object_map")]
    pub models: BTreeMap<String, RoutingModelInput>,
    #[serde(default, deserialize_with = "object_map")]
    pub roles: BTreeMap<String, RolePolicyInput>,
    #[serde(default, deserialize_with = "object_map")]
    pub slots: BTreeMap<String, SlotInput>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaGroupInput {
    #[serde(
        default,
        deserialize_with = "non_null",
        rename(serialize = "provider_id")
    )]
    pub provider: Option<String>,
    #[serde(default = "default_cost_factor")]
    pub weight: f64,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default, deserialize_with = "non_null")]
    pub effort_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingModelInput {
    #[serde(default, deserialize_with = "non_null")]
    pub tier: Option<String>,
    #[serde(default = "default_cost_factor")]
    pub cost_factor: f64,
    #[serde(default)]
    pub scarce: bool,
    #[serde(default, deserialize_with = "non_null")]
    pub allowed_roles: Option<Vec<String>>,
    #[serde(default, deserialize_with = "non_null")]
    pub disallowed_roles: Option<Vec<String>>,
    #[serde(deserialize_with = "object_map")]
    pub routes: BTreeMap<String, RouteInput>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum HostOptionValue {
    String(String),
    Bool(bool),
    Number(serde_json::Number),
}

impl<'de> Deserialize<'de> for HostOptionValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HostOptionVisitor;

        impl de::Visitor<'_> for HostOptionVisitor {
            type Value = HostOptionValue;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string, boolean, or finite number")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(HostOptionValue::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(HostOptionValue::Number(value.into()))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(HostOptionValue::Number(value.into()))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(value)
                    .map(HostOptionValue::Number)
                    .ok_or_else(|| E::invalid_value(de::Unexpected::Float(value), &self))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(HostOptionValue::String(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(HostOptionValue::String(value))
            }
        }

        deserializer.deserialize_any(HostOptionVisitor)
    }
}

pub type HostOptions = BTreeMap<String, HostOptionValue>;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteInput {
    pub capacity: u32,
    #[serde(default, deserialize_with = "non_null")]
    pub dispatch_model: Option<String>,
    #[serde(default, deserialize_with = "non_null")]
    pub cost_factor: Option<f64>,
    #[serde(default, deserialize_with = "non_null")]
    pub scarce: Option<bool>,
    #[serde(default)]
    pub options: HostOptions,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotInput {
    pub capacity: u32,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RolePolicyInput {
    #[serde(default, deserialize_with = "non_null")]
    pub min_tier: Option<String>,
    pub prefer: Vec<Vec<String>>,
    #[serde(default, deserialize_with = "non_null")]
    pub recommended_effort: Option<String>,
    #[serde(default)]
    pub allow_scarce: bool,
    #[serde(default)]
    pub overrides: BTreeMap<String, HostOptions>,
    #[serde(default = "default_on_exhausted")]
    pub on_exhausted: OnExhausted,
}

#[derive(Args)]
pub struct ResourceSetArgs {
    /// Resource policy JSON file or '-' (reads stdin until EOF; optional tier_order, quota_groups, models, roles, slots; options/overrides accept strings, booleans, or finite numbers; deny_unknown_fields)
    #[arg(long, value_name = "FILE|-")]
    pub file: PathBuf,
    /// Target run ID (defaults to the actor's run)
    #[arg(long)]
    pub run: Option<String>,
    /// Clear existing cooldown/probing states when replacing policy
    #[arg(long)]
    pub reset_health: bool,
    /// Optional attempt of the acting root node
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct ResourceStatusArgs {
    /// Run to inspect (defaults to the sole non-terminal run)
    #[arg(long)]
    pub run: Option<String>,
    /// Filter by model route ID
    #[arg(long)]
    pub route: Option<String>,
    /// Filter by slot ID
    #[arg(long)]
    pub slot: Option<String>,
    /// Filter by lease holder node ID
    #[arg(long)]
    pub node: Option<String>,
}

#[derive(Args)]
pub struct ResourceAcquireArgs {
    /// Model routing role (requires --for outside a preview)
    #[arg(long, required_unless_present = "slot")]
    pub role: Option<String>,
    /// Exclude an exact route ID (repeatable)
    #[arg(long, requires = "role", value_name = "ROUTE_ID")]
    pub exclude: Vec<String>,
    /// Exclude every route for matching logical or dispatch model IDs (repeatable)
    #[arg(long, requires = "role", value_name = "TOKEN")]
    pub exclude_model: Vec<String>,
    /// Acquire a non-model slot atomically with the rest of the request (repeatable)
    #[arg(long, value_name = "SLOT_ID")]
    pub slot: Vec<String>,
    /// Lease holder node ID (defaults to --as for slots alone)
    #[arg(long = "for", value_name = "NODE_ID")]
    pub for_node: Option<String>,
    /// Preview current eligibility and capacity without leasing
    #[arg(long, conflicts_with_all = ["for_node", "wait", "attempt"])]
    pub dry_run: bool,
    /// Run to inspect or assert for this request
    #[arg(long)]
    pub run: Option<String>,
    /// Wait up to 15 minutes for transient contention
    #[arg(long)]
    pub wait: bool,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct ResourceReleaseArgs {
    /// Release the holder's model route lease
    #[arg(long, required_unless_present_any = ["all", "slot"])]
    pub model: bool,
    /// Release leases for these non-model slots (repeatable)
    #[arg(long, value_name = "SLOT_ID")]
    pub slot: Vec<String>,
    /// Release all leases held by the holder node
    #[arg(long, conflicts_with_all = ["model", "slot"])]
    pub all: bool,
    /// Lease holder node ID (defaults to --as actor)
    #[arg(long = "for", value_name = "NODE_ID")]
    pub for_node: Option<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct ResourceCooldownArgs {
    /// Target model route ID, quota group, or provider ID
    pub target: String,
    /// Cooldown scope resolution mode
    #[arg(long, default_value = "auto")]
    pub scope: CooldownScope,
    /// Future RFC3339 timestamp with timezone until which cooldown applies
    #[arg(long, conflicts_with = "for_duration", value_name = "RFC3339")]
    pub until: Option<String>,
    /// Positive composite duration (e.g. 90s, 30m, 2h22m, 1d12h)
    #[arg(long = "for", conflicts_with = "until", value_name = "DURATION")]
    pub for_duration: Option<String>,
    /// Non-blank reason for the cooldown
    #[arg(long)]
    pub reason: String,
    /// Optional evidence or error snippet
    #[arg(long)]
    pub evidence: Option<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}

#[derive(Args)]
pub struct ResourceRecoverArgs {
    /// Target model route ID, quota group, or provider ID
    pub target: String,
    /// Cooldown scope resolution mode
    #[arg(long, default_value = "auto")]
    pub scope: CooldownScope,
    /// Optional reason for recovery
    #[arg(long)]
    pub reason: Option<String>,
    /// Attempt returned by the acting node's own resume (required for non-root actors)
    #[arg(long)]
    pub attempt: Option<u64>,
}
