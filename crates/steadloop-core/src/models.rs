use crate::ids::{CheckpointId, ExecutionId, ProjectId, ProviderId, TaskId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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

impl AgentRole {
    /// Whether a successful run is expected to leave file changes in the worktree.
    /// The other roles can deliver their result as text.
    pub fn expects_file_changes(&self) -> bool {
        match self {
            AgentRole::Coder | AgentRole::Debugger | AgentRole::Tester | AgentRole::Integrator => {
                true
            }
            AgentRole::Planner
            | AgentRole::Architect
            | AgentRole::Reviewer
            | AgentRole::Researcher => false,
        }
    }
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
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    CooldownWaiting,
    NoAvailableProvider,
    AuthRequired,
    NoInstalledProvider,
    DependencyFailed,
    MaxHandoffsReached,
    MissingWorktree,
    ManualPause,
    NoChanges,
    SetupFailed,
    DependencyConflict,
}

impl BlockedReason {
    pub fn is_auto_resumable(&self) -> bool {
        matches!(
            self,
            BlockedReason::CooldownWaiting | BlockedReason::NoAvailableProvider
        )
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            BlockedReason::CooldownWaiting => "cooldown_waiting",
            BlockedReason::NoAvailableProvider => "no_available_provider",
            BlockedReason::AuthRequired => "auth_required",
            BlockedReason::NoInstalledProvider => "no_installed_provider",
            BlockedReason::DependencyFailed => "dependency_failed",
            BlockedReason::MaxHandoffsReached => "max_handoffs_reached",
            BlockedReason::MissingWorktree => "missing_worktree",
            BlockedReason::ManualPause => "manual_pause",
            BlockedReason::NoChanges => "no_changes",
            BlockedReason::SetupFailed => "setup_failed",
            BlockedReason::DependencyConflict => "dependency_conflict",
        }
    }
}

impl fmt::Display for BlockedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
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
    #[serde(default)]
    pub blocked_reason: Option<BlockedReason>,
    #[serde(default)]
    pub cooldown_retry_count: u32,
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
    #[serde(default)]
    pub progress: CheckpointProgress,
    pub created_at: DateTime<Utc>,
}

/// How far the task got, for the next agent. See [`crate::progress_from_events`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CheckpointProgress {
    /// Steps that agents reported as finished, oldest first.
    pub completed_steps: Vec<String>,
    /// The last run of each distinct test command, oldest first.
    pub last_test_results: Vec<TestRun>,
    /// One entry per acceptance criterion, in the task's order.
    pub criteria: Vec<CriterionProgress>,
    /// The end of the last working agent's reply.
    pub last_message: Option<String>,
    /// The last time Steadloop itself ran the project's setup command to its end.
    pub last_setup: Option<CheckRun>,
    /// The last time Steadloop itself ran the project's check command to its end.
    pub last_check: Option<CheckRun>,
    /// How often the check command failed since the user's last message.
    pub failed_checks: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    Setup,
    Check,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    Passed,
    Failed,
    TimedOut,
    /// The shell could not start the command, so this says nothing about the work.
    CouldNotRun,
}

/// One of the project's own commands, run by Steadloop. Unlike a [`TestRun`], no agent had a hand
/// in reporting the result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub kind: CheckKind,
    pub command: String,
    pub outcome: CheckOutcome,
    pub exit_code: Option<i32>,
    pub summary: String,
    /// The end of the command's output.
    pub output: String,
    pub duration_ms: u64,
    pub attempt_number: u32,
    pub finished_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    Passed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub command: String,
    pub outcome: TestOutcome,
    pub counts: Option<TestSummary>,
    pub summary: String,
    pub provider: ProviderId,
    pub attempt_number: u32,
    /// An agent edited files after this run, so the result may be out of date.
    pub edited_since: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionState {
    Met,
    NotMet,
    Unreported,
}

/// What an agent claimed about one acceptance criterion. Steadloop does not verify the claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriterionProgress {
    pub criterion: String,
    pub state: CriterionState,
    pub note: Option<String>,
    pub reported_by: Option<ProviderId>,
    pub attempt_number: Option<u32>,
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
    /// Prepares a new worktree before the first agent starts, such as `npm ci`.
    #[serde(default)]
    pub setup_command: Option<String>,
    /// Decides whether finished work is good enough for review, such as `npm test`.
    #[serde(default)]
    pub check_command: Option<String>,
    /// Files that git ignores but tasks need, such as `.env`, relative to the repository.
    #[serde(default)]
    pub copy_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// When the usage limit that stopped this run ends, if the CLI said so.
    #[serde(default)]
    pub limit_resets_at: Option<DateTime<Utc>>,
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
        /// Test totals found in the full output, which `output_summary` cuts short.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_results: Option<TestSummary>,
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
    /// Steadloop, not the agent, started one of the project's commands.
    CheckStarted {
        check: CheckKind,
        command: String,
    },
    CheckFinished {
        run: CheckRun,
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
            AgentEventKind::CheckStarted { .. } => "check_started",
            AgentEventKind::CheckFinished { .. } => "check_finished",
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskConflictInfo {
    pub conflicting_task_ids: Vec<String>,
    pub overlapping_files: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncReason {
    EpochChanged,
    BufferEvicted,
    Lagged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResyncRequired {
    pub epoch: String,
    pub current_seq: u64,
    pub reason: ResyncReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamHello {
    pub epoch: String,
    pub current_seq: u64,
    pub server_version: String,
    pub replay_count: usize,
    pub requires_resync: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum StreamPayload {
    AgentEvent(AgentEvent),
    TaskUpdated(TaskRecord),
    ProjectUpdated(ProjectRecord),
    ProjectRemoved { id: String, repo_path: PathBuf },
    ProviderHealthUpdated(Vec<ProviderHealthRecord>),
    ConflictsUpdated(HashMap<String, TaskConflictInfo>),
    ResyncRequired(ResyncRequired),
}

impl StreamPayload {
    pub fn event_name(&self) -> &'static str {
        match self {
            StreamPayload::AgentEvent(_) => "agent_event",
            StreamPayload::TaskUpdated(_) => "task_updated",
            StreamPayload::ProjectUpdated(_) => "project_updated",
            StreamPayload::ProjectRemoved { .. } => "project_removed",
            StreamPayload::ProviderHealthUpdated(_) => "provider_health_updated",
            StreamPayload::ConflictsUpdated(_) => "conflicts_updated",
            StreamPayload::ResyncRequired(_) => "resync_required",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamEnvelope {
    pub epoch: String,
    pub seq: u64,
    pub payload: StreamPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncSnapshot {
    pub epoch: String,
    pub stream_seq: u64,
    pub server_version: String,
    pub tasks: Vec<TaskRecord>,
    pub projects: Vec<ProjectRecord>,
    pub providers: Vec<ProviderHealthRecord>,
    pub active_sessions: HashMap<String, LiveSessionSnapshot>,
    pub conflicts: HashMap<String, TaskConflictInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StreamMode {
    #[default]
    Connecting,
    Live,
    Reconnecting,
    PollingFallback,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamStateSnapshot {
    pub mode: StreamMode,
    pub attempt: u32,
    pub reason: Option<String>,
    pub epoch: Option<String>,
    pub last_event_seq: u64,
    pub last_frame_at: Option<DateTime<Utc>>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub next_retry_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

impl Default for StreamStateSnapshot {
    fn default() -> Self {
        Self {
            mode: StreamMode::Connecting,
            attempt: 0,
            reason: None,
            epoch: None,
            last_event_seq: 0,
            last_frame_at: None,
            last_sync_at: None,
            next_retry_at: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationStrategy {
    MergeFfOnly,
    #[default]
    MergeNoFf,
    ExportPatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationCheck {
    pub base_branch: String,
    pub task_branch: String,
    pub ahead_count: u32,
    pub behind_count: u32,
    pub repo_dirty: bool,
    pub worktree_dirty: bool,
    pub uncommitted_files: Vec<String>,
    pub has_conflicts: bool,
    pub conflict_files: Vec<String>,
    pub can_ff: bool,
    pub can_merge: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationResult {
    pub strategy: IntegrationStrategy,
    pub merged: bool,
    pub approved: bool,
    pub commit_sha: Option<String>,
    pub patch: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCleanupResult {
    pub removed_worktree: bool,
    pub deleted_branch: bool,
    pub branch_name: Option<String>,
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

    #[test]
    fn blocked_reason_auto_resumable_classification() {
        assert!(BlockedReason::CooldownWaiting.is_auto_resumable());
        assert!(BlockedReason::NoAvailableProvider.is_auto_resumable());
        for r in [
            BlockedReason::AuthRequired,
            BlockedReason::NoInstalledProvider,
            BlockedReason::DependencyFailed,
            BlockedReason::MaxHandoffsReached,
            BlockedReason::MissingWorktree,
            BlockedReason::ManualPause,
            BlockedReason::NoChanges,
        ] {
            assert!(!r.is_auto_resumable());
        }
    }

    #[test]
    fn stream_payload_round_trips_agent_event_and_task_updated() {
        let now = Utc::now();
        let task = TaskRecord {
            id: TaskId::new(),
            title: "t".into(),
            prompt: "p".into(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Medium,
            effort: EffortLevel::Medium,
            repo_path: PathBuf::from("/tmp/repo"),
            base_branch: None,
            worktree_path: None,
            branch_name: None,
            routing_policy: RoutingPolicy::Balanced,
            state: TaskState::Pending,
            assigned_provider: None,
            assigned_model: None,
            attempt_count: 0,
            handoff_count: 0,
            lease_owner: None,
            lease_pid: None,
            lease_expires_at: None,
            idempotency_key: None,
            acceptance_criteria: vec![],
            last_error: None,
            created_at: now,
            updated_at: now,
            archived_at: None,
            provider_lineage: vec![],
            depends_on: vec![],
            blocked_reason: Some(BlockedReason::CooldownWaiting),
            cooldown_retry_count: 2,
        };
        let task_env = StreamEnvelope {
            epoch: "ep-1".into(),
            seq: 5,
            payload: StreamPayload::TaskUpdated(task.clone()),
        };
        let task_decoded: StreamEnvelope =
            serde_json::from_str(&serde_json::to_string(&task_env).unwrap()).unwrap();
        assert_eq!(task_decoded.seq, 5);
        assert!(matches!(
            task_decoded.payload,
            StreamPayload::TaskUpdated(ref tr)
                if tr.id == task.id
                    && tr.blocked_reason == Some(BlockedReason::CooldownWaiting)
                    && tr.cooldown_retry_count == 2
        ));

        let agent_ev = AgentEvent {
            seq: 3,
            task_id: task.id.clone(),
            execution_id: ExecutionId::new(),
            attempt_number: 1,
            provider: ProviderId::ClaudeCode,
            timestamp: now,
            kind: AgentEventKind::AssistantDelta {
                text: "hi".into(),
                is_thinking: false,
            },
        };
        let ev_env = StreamEnvelope {
            epoch: "ep-1".into(),
            seq: 6,
            payload: StreamPayload::AgentEvent(agent_ev),
        };
        let ev_decoded: StreamEnvelope =
            serde_json::from_str(&serde_json::to_string(&ev_env).unwrap()).unwrap();
        assert_eq!(ev_decoded.seq, 6);
        assert!(matches!(ev_decoded.payload, StreamPayload::AgentEvent(_)));

        let env = StreamEnvelope {
            epoch: "ep-1".into(),
            seq: 7,
            payload: StreamPayload::ResyncRequired(ResyncRequired {
                epoch: "ep-1".into(),
                current_seq: 7,
                reason: ResyncReason::Lagged,
            }),
        };
        let json = serde_json::to_string(&env).unwrap();
        let decoded: StreamEnvelope = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.seq, 7);
    }

    #[test]
    fn legacy_task_record_json_deserializes_with_default_v06_fields() {
        let mut value = serde_json::to_value(TaskRecord {
            id: TaskId::new(),
            title: "t".into(),
            prompt: "p".into(),
            role: AgentRole::Coder,
            complexity: TaskComplexity::Low,
            effort: EffortLevel::Low,
            repo_path: PathBuf::from("."),
            base_branch: None,
            worktree_path: None,
            branch_name: None,
            routing_policy: RoutingPolicy::Balanced,
            state: TaskState::Blocked,
            assigned_provider: None,
            assigned_model: None,
            attempt_count: 1,
            handoff_count: 0,
            lease_owner: None,
            lease_pid: None,
            lease_expires_at: None,
            idempotency_key: None,
            acceptance_criteria: vec![],
            last_error: Some("old".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            archived_at: None,
            provider_lineage: vec![],
            depends_on: vec![],
            blocked_reason: None,
            cooldown_retry_count: 0,
        })
        .unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("blocked_reason");
        obj.remove("cooldown_retry_count");

        let decoded: TaskRecord = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.blocked_reason, None);
        assert_eq!(decoded.cooldown_retry_count, 0);
    }

    #[test]
    fn integration_models_round_trip_serde() {
        let strategy = IntegrationStrategy::MergeFfOnly;
        assert_eq!(
            serde_json::to_string(&strategy).unwrap(),
            "\"merge_ff_only\""
        );
        assert_eq!(
            serde_json::to_string(&IntegrationStrategy::MergeNoFf).unwrap(),
            "\"merge_no_ff\""
        );
        assert_eq!(
            serde_json::to_string(&IntegrationStrategy::ExportPatch).unwrap(),
            "\"export_patch\""
        );

        let check = IntegrationCheck {
            base_branch: "main".into(),
            task_branch: "steadloop/t1".into(),
            ahead_count: 2,
            behind_count: 0,
            repo_dirty: false,
            worktree_dirty: true,
            uncommitted_files: vec!["src/lib.rs".into()],
            has_conflicts: false,
            conflict_files: vec![],
            can_ff: true,
            can_merge: true,
            warnings: vec!["Worktree has uncommitted changes".into()],
        };
        let decoded_check: IntegrationCheck =
            serde_json::from_str(&serde_json::to_string(&check).unwrap()).unwrap();
        assert_eq!(decoded_check, check);

        let res = IntegrationResult {
            strategy: IntegrationStrategy::MergeNoFf,
            merged: true,
            approved: true,
            commit_sha: Some("abc1234".into()),
            patch: None,
            message: "Merged".into(),
        };
        let decoded_res: IntegrationResult =
            serde_json::from_str(&serde_json::to_string(&res).unwrap()).unwrap();
        assert_eq!(decoded_res, res);

        let cleanup = WorktreeCleanupResult {
            removed_worktree: true,
            deleted_branch: true,
            branch_name: Some("steadloop/t1".into()),
        };
        let decoded_cleanup: WorktreeCleanupResult =
            serde_json::from_str(&serde_json::to_string(&cleanup).unwrap()).unwrap();
        assert_eq!(decoded_cleanup, cleanup);
    }
}
