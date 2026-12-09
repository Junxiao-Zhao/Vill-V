use std::{fmt, io};

use rusqlite::ErrorCode;
use serde_json::Value;

use crate::protocol::NextAction;

#[derive(Debug)]
pub enum VlvError {
    UsageError(String),
    RuleRejected {
        code: &'static str,
        message: String,
        details: Option<Value>,
        next_actions: Vec<NextAction>,
    },
    NotFound(String),
    Conflict(String),
}

impl VlvError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self::UsageError(message.into())
    }

    pub fn rule_rejected(code: &'static str, message: impl Into<String>) -> Self {
        Self::rule_rejected_with(code, message, None, Vec::new())
    }

    pub fn rule_rejected_with(
        code: &'static str,
        message: impl Into<String>,
        details: Option<Value>,
        next_actions: Vec<NextAction>,
    ) -> Self {
        Self::RuleRejected {
            code,
            message: message.into(),
            details,
            next_actions,
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::UsageError(_) => 2,
            Self::RuleRejected { .. } => 3,
            Self::NotFound(_) => 4,
            Self::Conflict(_) => 5,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::UsageError(_) => "USAGE_ERROR",
            Self::RuleRejected { code, .. } => code,
            Self::NotFound(_) => "NOT_FOUND",
            Self::Conflict(_) => "CONFLICT",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::UsageError(message)
            | Self::NotFound(message)
            | Self::Conflict(message)
            | Self::RuleRejected { message, .. } => message,
        }
    }

    pub fn details(&self) -> Option<&Value> {
        match self {
            Self::RuleRejected { details, .. } => details.as_ref(),
            _ => None,
        }
    }

    pub fn next_actions(&self) -> &[NextAction] {
        match self {
            Self::RuleRejected { next_actions, .. } => next_actions,
            _ => &[],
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
        use ErrorCode::{ConstraintViolation, DatabaseBusy, DatabaseLocked};
        let message = error.to_string();
        match error.sqlite_error_code() {
            Some(ConstraintViolation | DatabaseBusy | DatabaseLocked) => Self::conflict(message),
            _ if matches!(error, rusqlite::Error::QueryReturnedNoRows) => Self::not_found(message),
            _ => Self::rule_rejected("DATABASE_ERROR", message),
        }
    }
}

impl From<io::Error> for VlvError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::not_found(error.to_string()),
            io::ErrorKind::AlreadyExists => Self::conflict(error.to_string()),
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => {
                Self::usage(error.to_string())
            }
            _ => Self::rule_rejected("IO_ERROR", error.to_string()),
        }
    }
}
