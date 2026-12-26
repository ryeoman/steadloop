use crate::ids::{CheckpointId, ExecutionId, ProjectId, ProviderId, TaskId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Planner,
    Architect,
    Coder,
    Debugger,
    Reviewer,
    Tester,
    Researcher,
    Integrator,
}

impl fmt::Display for AgentRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{self:?}").to_lowercase());
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskComplexity {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EffortLevel {
    Low,
    #[default]
    Medium,
    High,
}

impl EffortLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            EffortLevel::Low => "low",
            EffortLevel::Medium => "medium",
            EffortLevel::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPolicy {
    #[default]
    Balanced,
    PreferClaude,
    PreferAntigravity,
    BestAvailable,
    LowestEstimatedCost,
    FailoverOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BillingMode {
    #[default]
    SubscriptionOnly,
    Hybrid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingPolicy {
    pub mode: BillingMode,
    pub allow_api_fallback: bool,
}

impl Default for BillingPolicy {
    fn default() -> Self {
        Self {
            mode: BillingMode::SubscriptionOnly,
            allow_api_fallback: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskState {
    Pending,
    Planning,
    Assigned,
    Running,
    Checkpointing,
    Handoff,
    ReviewRequired,
    Completed,
    Blocked,
    Cancelled,
    Failed,
}

impl TaskState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Cancelled | TaskState::Failed
        )
    }

    pub fn can_transition_to(&self, next: TaskState) -> bool {
        use TaskState::*;
        if *self == next {
            return true;
        }
        matches!(
            (self, next),
            (Pending, Planning | Assigned | Cancelled | Blocked)
                | (Planning, Assigned | Cancelled | Blocked | Failed)
                | (Assigned, Running | Handoff | Cancelled | Blocked | Failed)
                | (
                    Running,
                    Checkpointing | ReviewRequired | Cancelled | Failed | Blocked
                )
                | (Checkpointing, Handoff | Blocked | Failed | Cancelled)
                | (Handoff, Assigned | Blocked | Cancelled | Failed)
                | (Blocked, Pending | Handoff | Cancelled | Failed)
                | (
                    ReviewRequired,
                    Completed | Pending | Assigned | Failed | Cancelled
                )
        )
    }
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{self:?}"));
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderState {
    Available,
    Degraded,
    RateLimited,
    AuthRequired,
    Unavailable,
    #[default]
    Unknown,
}

impl fmt::Display for ProviderState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{self:?}"));
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FailureKind {
    RateLimit,
    AuthError,
    BillingError,
    TransientNetwork,
    CliCrash,
    Timeout,
    ModelUnavailable,
    ContextExhausted,
    ToolOrTaskFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExecutionStatus {
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskSpec {
    pub title: String,
    pub prompt: String,
    pub role: AgentRole,
    pub complexity: TaskComplexity,
    pub effort: EffortLevel,
    pub repo_path: PathBuf,
    pub base_branch: Option<String>,
    pub routing_policy: RoutingPolicy,
    pub idempotency_key: Option<String>,
    pub acceptance_criteria: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: TaskId,
    pub title: String,
    pub prompt: String,
    pub role: AgentRole,
    pub complexity: TaskComplexity,
    pub effort: EffortLevel,
    pub repo_path: PathBuf,
    pub base_branch: Option<String>,
    pub worktree_path: Option<PathBuf>,
    pub branch_name: Option<String>,
    pub routing_policy: RoutingPolicy,
    pub state: TaskState,
    pub assigned_provider: Option<ProviderId>,
    pub assigned_model: Option<String>,
    pub attempt_count: u32,
    pub handoff_count: u32,
    pub lease_owner: Option<String>,
    pub lease_pid: Option<u32>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub idempotency_key: Option<String>,
    pub acceptance_criteria: Vec<String>,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionRecord {
    pub id: ExecutionId,
    pub task_id: TaskId,
    pub provider: ProviderId,
    pub model: String,
    pub status: ExecutionStatus,
    pub failure_kind: Option<FailureKind>,
    pub output: String,
    pub changed_files: Vec<PathBuf>,
    pub duration_ms: u64,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: CheckpointId,
    pub task_id: TaskId,
    pub attempt_number: u32,
    pub previous_provider: Option<ProviderId>,
    pub previous_model: Option<String>,
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub base_commit_sha: String,
    pub git_status: String,
    pub changed_files: Vec<PathBuf>,
    pub diff_stat: String,
    pub diff_excerpt: String,
    pub completed_summary: String,
    pub remaining_work: String,
    pub failure_kind: Option<FailureKind>,
    pub error_summary: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderHealthRecord {
    pub provider: ProviderId,
    pub state: ProviderState,
    pub installed: bool,
    pub authenticated: bool,
    pub manually_disabled: bool,
    pub cooldown_until: Option<DateTime<Utc>>,
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
    pub last_checked_at: Option<DateTime<Utc>>,
}

impl ProviderHealthRecord {
    pub fn unknown(provider: ProviderId) -> Self {
        Self {
            provider,
            state: ProviderState::Unknown,
            installed: false,
            authenticated: false,
            manually_disabled: false,
            cooldown_until: None,
            consecutive_failures: 0,
            last_error: None,
            last_checked_at: None,
        }
    }

    pub fn is_routable_at(&self, now: DateTime<Utc>) -> bool {
        if self.manually_disabled {
            return false;
        }
        match self.state {
            ProviderState::Available | ProviderState::Degraded => true,
            ProviderState::RateLimited => self.cooldown_until.is_some_and(|until| now >= until),
            ProviderState::AuthRequired | ProviderState::Unavailable | ProviderState::Unknown => {
                false
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub id: ProjectId,
    pub name: String,
    pub repo_path: PathBuf,
    pub default_branch: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestSummary {
    pub passed: u32,
    pub failed: u32,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageMetadata {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentResult {
    pub execution_id: ExecutionId,
    pub provider: ProviderId,
    pub model: String,
    pub status: ExecutionStatus,
    pub output: String,
    pub changed_files: Vec<PathBuf>,
    pub test_results: Option<TestSummary>,
    pub error_kind: Option<FailureKind>,
    pub error_message: Option<String>,
    pub usage_metadata: Option<UsageMetadata>,
    pub duration_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_state_transitions_enforce_lifecycle() {
        assert!(TaskState::Pending.can_transition_to(TaskState::Assigned));
        assert!(TaskState::Running.can_transition_to(TaskState::Checkpointing));
        assert!(TaskState::Checkpointing.can_transition_to(TaskState::Handoff));
        assert!(TaskState::Handoff.can_transition_to(TaskState::Assigned));
        assert!(!TaskState::Completed.can_transition_to(TaskState::Running));
        assert!(!TaskState::Pending.can_transition_to(TaskState::Completed));
    }

    #[test]
    fn provider_routable_respects_cooldown_and_disabled() {
        let now = Utc::now();
        let mut h = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        h.state = ProviderState::RateLimited;
        h.cooldown_until = Some(now + chrono::Duration::seconds(60));
        assert!(!h.is_routable_at(now));
        assert!(h.is_routable_at(now + chrono::Duration::seconds(61)));

        h.state = ProviderState::Available;
        h.manually_disabled = true;
        assert!(!h.is_routable_at(now));
    }
}
