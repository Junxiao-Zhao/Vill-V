use std::{fmt, io};

use rusqlite::ErrorCode;
use serde_json::{json, Value};

pub const ALL_ERROR_CODES: &[&str] = &[
    "ACTIVE_DESCENDANTS",
    "ACTIVE_RUN_EXISTS",
    "AMBIGUOUS_ACTIVE_RUN",
    "BUDGET_EXCEEDED",
    "CAPACITY_EXHAUSTED",
    "CONFLICT",
    "DATABASE_ERROR",
    "DEPENDENCY_CYCLE",
    "GUARDRAIL_VIOLATION",
    "INVALID_STATUS",
    "IO_ERROR",
    "NOT_FOUND",
    "NOT_READY",
    "RESOURCE_COOLDOWN",
    "RESOURCE_EXHAUSTED",
    "UNSUPPORTED_SCHEMA_VERSION",
    "USAGE_ERROR",
];

#[derive(Debug)]
pub enum VlvError {
    UsageError {
        message: String,
        details: Option<Value>,
    },
    RuleRejected {
        code: &'static str,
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

    pub fn rule_rejected(code: &'static str, message: impl Into<String>, details: Value) -> Self {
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
            Self::RuleRejected { code, .. } => code,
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
                "DATABASE_ERROR",
                format!("SQLite operation failed: {error}; inspect the state database"),
                details,
            ),
        }
    }
}

impl From<io::Error> for VlvError {
    fn from(error: io::Error) -> Self {
        Self::rule_rejected(
            "IO_ERROR",
            format!("filesystem operation failed: {error}; check the path and permissions"),
            json!({"io_error": error.to_string()}),
        )
    }
}
