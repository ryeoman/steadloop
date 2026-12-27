use crate::models::BlockedReason;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SteadloopError {
    #[error("invalid state transition from {from} to {to}")]
    InvalidStateTransition { from: String, to: String },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("billing policy violation: {0}")]
    BillingPolicyViolation(String),

    #[error("recursion limit exceeded: depth {depth} >= max {max_depth}")]
    RecursionLimitExceeded { depth: u32, max_depth: u32 },

    #[error("no available provider: {0}")]
    NoAvailableProvider(String),

    #[error("no routable provider ({reason}): {message}")]
    NoRoutableProvider {
        reason: BlockedReason,
        message: String,
    },

    #[error("storage error: {0}")]
    Storage(String),

    #[error("worktree error: {0}")]
    Worktree(String),

    #[error("provider error: {0}")]
    Provider(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, SteadloopError>;
