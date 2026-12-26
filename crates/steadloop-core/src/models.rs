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
                | (Completed | Failed | Cancelled, Pending)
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
    Running,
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
    #[serde(default)]
    pub depends_on: Vec<TaskId>,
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
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub provider_lineage: Vec<ProviderId>,
    #[serde(default)]
    pub depends_on: Vec<TaskId>,
}

fn default_attempt_number() -> u32 {
    1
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
    #[serde(default = "default_attempt_number")]
    pub attempt_number: u32,
    #[serde(default)]
    pub provider_session_id: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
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
    #[serde(default)]
    pub run_command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestSummary {
    pub passed: u32,
    pub failed: u32,
    pub summary: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageMetadata {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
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
    #[serde(default)]
    pub provider_session_id: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPhase {
    Initializing,
    Thinking,
    CallingTool,
    Writing,
    Waiting,
    Checkpointing,
    Completed,
    Failed,
}

impl fmt::Display for SessionPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{self:?}").to_lowercase());
        write!(f, "{s}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEventKind {
    SessionStarted {
        model: String,
        provider_session_id: Option<String>,
        pid: Option<u32>,
    },
    PhaseChanged {
        phase: SessionPhase,
        summary: String,
    },
    AssistantDelta {
        text: String,
        is_thinking: bool,
    },
    AssistantMessage {
        text: String,
    },
    UserMessage {
        text: String,
    },
    ToolCallStarted {
        call_id: Option<String>,
        tool_name: String,
        input_summary: String,
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        file_path: Option<String>,
        #[serde(default)]
        old_text: Option<String>,
        #[serde(default)]
        new_text: Option<String>,
        #[serde(default)]
        input_json: Option<String>,
    },
    ToolCallFinished {
        call_id: Option<String>,
        tool_name: String,
        ok: bool,
        output_summary: String,
        duration_ms: Option<u64>,
    },
    UsageUpdated {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        cost_usd: Option<f64>,
    },
    HandoffTriggered {
        from_provider: ProviderId,
        reason: String,
        failure_kind: Option<FailureKind>,
    },
    SessionFinished {
        status: ExecutionStatus,
        duration_ms: u64,
        error: Option<String>,
    },
    RawLine {
        stream: OutputStream,
        text: String,
    },
}

impl AgentEventKind {
    pub fn kind_name(&self) -> &'static str {
        match self {
            AgentEventKind::SessionStarted { .. } => "session_started",
            AgentEventKind::PhaseChanged { .. } => "phase_changed",
            AgentEventKind::AssistantDelta { .. } => "assistant_delta",
            AgentEventKind::AssistantMessage { .. } => "assistant_message",
            AgentEventKind::UserMessage { .. } => "user_message",
            AgentEventKind::ToolCallStarted { .. } => "tool_call_started",
            AgentEventKind::ToolCallFinished { .. } => "tool_call_finished",
            AgentEventKind::UsageUpdated { .. } => "usage_updated",
            AgentEventKind::HandoffTriggered { .. } => "handoff_triggered",
            AgentEventKind::SessionFinished { .. } => "session_finished",
            AgentEventKind::RawLine { .. } => "raw_line",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEvent {
    pub seq: u64,
    pub task_id: TaskId,
    pub execution_id: ExecutionId,
    pub attempt_number: u32,
    pub provider: ProviderId,
    pub timestamp: DateTime<Utc>,
    pub kind: AgentEventKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSessionSnapshot {
    pub task_id: TaskId,
    pub execution_id: ExecutionId,
    pub attempt_number: u32,
    pub provider: ProviderId,
    pub model: String,
    pub provider_session_id: Option<String>,
    pub pid: Option<u32>,
    pub phase: SessionPhase,
    pub current_activity: String,
    pub started_at: DateTime<Utc>,
    pub last_event_at: DateTime<Utc>,
    pub tool_calls_count: u32,
    pub last_seq: u64,
    pub usage: Option<UsageMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateCheckState {
    UpToDate,
    UpdateAvailable,
    Disabled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallChannel {
    AppBundle,
    Homebrew,
    Cargo,
    Standalone,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub state: UpdateCheckState,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub release_url: Option<String>,
    pub gui_download_url: Option<String>,
    pub cli_download_url: Option<String>,
    pub release_notes: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub install_channel: InstallChannel,
    pub upgrade_hint: String,
    pub checked_at: DateTime<Utc>,
    pub from_cache: bool,
    pub error: Option<String>,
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
