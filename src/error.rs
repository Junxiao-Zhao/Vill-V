use std::{fmt, io};

use rusqlite::ErrorCode;
use serde_json::{json, Value};

macro_rules! define_rule_codes {
    ($( $variant:ident => $name:literal ),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum RuleCode {
            $( $variant, )+
        }

        impl RuleCode {
            pub const ALL: &'static [Self] = &[ $( Self::$variant, )+ ];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )+
                }
            }
        }
    };
}

define_rule_codes! {
    ActiveDescendants => "ACTIVE_DESCENDANTS",
    ActiveRunExists => "ACTIVE_RUN_EXISTS",
    AmbiguousActiveRun => "AMBIGUOUS_ACTIVE_RUN",
    BudgetExceeded => "BUDGET_EXCEEDED",
    CapacityExhausted => "CAPACITY_EXHAUSTED",
    DatabaseError => "DATABASE_ERROR",
    DependencyCycle => "DEPENDENCY_CYCLE",
    GuardrailViolation => "GUARDRAIL_VIOLATION",
    InvalidStatus => "INVALID_STATUS",
    IoError => "IO_ERROR",
    NotReady => "NOT_READY",
    ResourceExhausted => "RESOURCE_EXHAUSTED",
    UnsupportedSchemaVersion => "UNSUPPORTED_SCHEMA_VERSION",
}

pub fn all_error_codes() -> Vec<&'static str> {
    let mut codes: Vec<&'static str> = RuleCode::ALL.iter().map(|c| c.as_str()).collect();
    codes.extend(["USAGE_ERROR", "NOT_FOUND", "CONFLICT"]);
    codes.sort_unstable();
    codes
}

#[derive(Debug)]
pub enum VlvError {
    UsageError {
        message: String,
        details: Option<Value>,
    },
    RuleRejected {
        code: RuleCode,
        message: String,
        details: Option<Value>,
    },
    NotFound {
        message: String,
        details: Option<Value>,
    },
    Conflict {
        message: String,
        details: Option<Value>,
    },
}

impl VlvError {
    pub fn usage(message: impl Into<String>, details: Value) -> Self {
        Self::UsageError {
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn rule_rejected(code: RuleCode, message: impl Into<String>, details: Value) -> Self {
        Self::RuleRejected {
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn not_found(message: impl Into<String>, details: Value) -> Self {
        Self::NotFound {
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn conflict(message: impl Into<String>, details: Value) -> Self {
        Self::Conflict {
            message: message.into(),
            details: Some(details),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::UsageError { .. } => 2,
            Self::RuleRejected { .. } => 3,
            Self::NotFound { .. } => 4,
            Self::Conflict { .. } => 5,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::UsageError { .. } => "USAGE_ERROR",
            Self::RuleRejected { code, .. } => code.as_str(),
            Self::NotFound { .. } => "NOT_FOUND",
            Self::Conflict { .. } => "CONFLICT",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::UsageError { message, .. }
            | Self::NotFound { message, .. }
            | Self::Conflict { message, .. }
            | Self::RuleRejected { message, .. } => message,
        }
    }

    pub(crate) fn insert_detail(&mut self, key: &str, value: Value) {
        let details = match self {
            Self::UsageError { details, .. }
            | Self::NotFound { details, .. }
            | Self::Conflict { details, .. }
            | Self::RuleRejected { details, .. } => details,
        };
        details.get_or_insert_with(|| json!({}))[key] = value;
    }

    pub fn details(&self) -> Option<&Value> {
        match self {
            Self::UsageError { details, .. }
            | Self::NotFound { details, .. }
            | Self::Conflict { details, .. }
            | Self::RuleRejected { details, .. } => details.as_ref(),
        }
    }
}

impl fmt::Display for VlvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for VlvError {}

impl From<rusqlite::Error> for VlvError {
    fn from(error: rusqlite::Error) -> Self {
        let details = json!({"sqlite_error": error.to_string()});
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::conflict(
                format!("database is busy: {error}; retry after the other writer finishes"),
                details,
            ),
            _ => Self::rule_rejected(
                RuleCode::DatabaseError,
                format!("SQLite operation failed: {error}; inspect the state database"),
                details,
            ),
        }
    }
}

impl From<io::Error> for VlvError {
    fn from(error: io::Error) -> Self {
        Self::rule_rejected(
            RuleCode::IoError,
            format!("filesystem operation failed: {error}; check the path and permissions"),
            json!({"io_error": error.to_string()}),
        )
    }
}
