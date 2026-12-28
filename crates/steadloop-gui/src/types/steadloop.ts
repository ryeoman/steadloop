import type { TaskConflictInfo } from "../api/canvas";

export type AgentRole =
  | "planner"
  | "architect"
  | "coder"
  | "debugger"
  | "reviewer"
  | "tester"
  | "researcher"
  | "integrator";

export type TaskComplexity = "low" | "medium" | "high";
export type EffortLevel = "low" | "medium" | "high";

export type RoutingPolicy =
  | "balanced"
  | "prefer_claude"
  | "prefer_antigravity"
  | "best_available"
  | "lowest_estimated_cost"
  | "failover_only";

export type TaskState =
  | "PENDING"
  | "PLANNING"
  | "ASSIGNED"
  | "RUNNING"
  | "CHECKPOINTING"
  | "HANDOFF"
  | "REVIEW_REQUIRED"
  | "COMPLETED"
  | "BLOCKED"
  | "CANCELLED"
  | "FAILED";

export type BlockedReason =
  | "cooldown_waiting"
  | "no_available_provider"
  | "auth_required"
  | "no_installed_provider"
  | "dependency_failed"
  | "max_handoffs_reached"
  | "missing_worktree"
  | "manual_pause"
  | "no_changes"
  | "setup_failed"
  | "dependency_conflict";

export type ProviderState =
  | "AVAILABLE"
  | "DEGRADED"
  | "RATE_LIMITED"
  | "AUTH_REQUIRED"
  | "UNAVAILABLE"
  | "UNKNOWN";

export type ExecutionStatus =
  | "RUNNING"
  | "SUCCEEDED"
  | "FAILED"
  | "CANCELLED"
  | "TIMED_OUT";

export type SessionPhase =
  | "initializing"
  | "thinking"
  | "calling_tool"
  | "writing"
  | "waiting"
  | "checkpointing"
  | "completed"
  | "failed";

export interface UsageMetadata {
  input_tokens: number | null;
  output_tokens: number | null;
  cost_usd: number | null;
  notes: string | null;
}

export interface LiveSessionSnapshot {
  task_id: string;
  execution_id: string;
  attempt_number: number;
  provider: string;
  model: string;
  provider_session_id: string | null;
  pid: number | null;
  phase: SessionPhase;
  current_activity: string;
  started_at: string;
  last_event_at: string;
  tool_calls_count: number;
  last_seq: number;
  usage: UsageMetadata | null;
}

export type AgentEventKind =
  | {
      type: "session_started";
      model: string;
      provider_session_id: string | null;
      pid: number | null;
    }
  | { type: "phase_changed"; phase: SessionPhase; summary: string }
  | { type: "assistant_delta"; text: string; is_thinking: boolean }
  | { type: "assistant_message"; text: string }
  | { type: "user_message"; text: string }
  | {
      type: "tool_call_started";
      call_id: string | null;
      tool_name: string;
      input_summary: string;
      command?: string | null;
      file_path?: string | null;
      old_text?: string | null;
      new_text?: string | null;
      input_json?: string | null;
    }
  | {
      type: "tool_call_finished";
      call_id: string | null;
      tool_name: string;
      ok: boolean;
      output_summary: string;
      duration_ms: number | null;
      test_results?: TestSummary;
    }
  | {
      type: "usage_updated";
      input_tokens: number | null;
      output_tokens: number | null;
      cost_usd: number | null;
    }
  | {
      type: "handoff_triggered";
      from_provider: string;
      reason: string;
      failure_kind: string | null;
    }
  | {
      type: "session_finished";
      status: ExecutionStatus;
      duration_ms: number;
      error: string | null;
    }
  | { type: "check_started"; check: CheckKind; command: string }
  | { type: "check_finished"; run: CheckRun }
  | { type: "raw_line"; stream: "stdout" | "stderr"; text: string };

export interface AgentEvent {
  seq: number;
  task_id: string;
  execution_id: string;
  attempt_number: number;
  provider: string;
  timestamp: string;
  kind: AgentEventKind;
}

export interface TaskEventsResponse {
  events: AgentEvent[];
  last_seq: number;
  running: boolean;
  live_session: LiveSessionSnapshot | null;
}

export interface TaskSpec {
  title: string;
  prompt: string;
  role: AgentRole;
  complexity: TaskComplexity;
  effort: EffortLevel;
  repo_path: string;
  base_branch: string | null;
  routing_policy: RoutingPolicy;
  idempotency_key: string | null;
  acceptance_criteria: string[];
  depends_on?: string[];
}

export interface TaskRecord {
  id: string;
  title: string;
  prompt: string;
  role: AgentRole;
  complexity: TaskComplexity;
  effort: EffortLevel;
  repo_path: string;
  base_branch: string | null;
  worktree_path: string | null;
  branch_name: string | null;
  routing_policy: RoutingPolicy;
  state: TaskState;
  assigned_provider: string | null;
  assigned_model: string | null;
  attempt_count: number;
  handoff_count: number;
  last_error: string | null;
  acceptance_criteria: string[];
  created_at: string;
  updated_at: string;
  archived_at?: string | null;
  provider_lineage?: string[];
  depends_on?: string[];
  blocked_reason?: BlockedReason | null;
  cooldown_retry_count?: number;
}

export interface TestSummary {
  passed: number;
  failed: number;
  summary: string;
}

export interface TestRun {
  command: string;
  outcome: "passed" | "failed" | "unknown";
  counts: TestSummary | null;
  summary: string;
  provider: string;
  attempt_number: number;
  edited_since: boolean;
}

export interface CriterionProgress {
  criterion: string;
  state: "met" | "not_met" | "unreported";
  note: string | null;
  reported_by: string | null;
  attempt_number: number | null;
}

export type CheckKind = "setup" | "check";
export type CheckOutcome = "passed" | "failed" | "timed_out" | "could_not_run";

/** One of the project's own commands, run by Steadloop rather than by an agent. */
export interface CheckRun {
  kind: CheckKind;
  command: string;
  outcome: CheckOutcome;
  exit_code: number | null;
  summary: string;
  output: string;
  duration_ms: number;
  attempt_number: number;
  finished_at: string;
}

export interface CheckpointProgress {
  completed_steps: string[];
  last_test_results: TestRun[];
  criteria: CriterionProgress[];
  last_message: string | null;
}

export interface Checkpoint {
  id: string;
  task_id: string;
  attempt_number: number;
  previous_provider: string | null;
  previous_model: string | null;
  worktree_path: string;
  branch_name: string;
  base_commit_sha: string;
  git_status: string;
  changed_files: string[];
  diff_stat: string;
  diff_excerpt: string;
  completed_summary: string;
  remaining_work: string;
  failure_kind: string | null;
  error_summary: string | null;
  progress?: CheckpointProgress;
  created_at: string;
}

export interface WorktreeSnapshot {
  worktree_path: string;
  branch_name: string;
  base_commit_sha: string;
  status_porcelain: string;
  changed_files: string[];
  diff_stat: string;
  diff_excerpt: string;
}

export interface WorktreeDiff {
  worktree_path: string;
  branch_name: string;
  status_porcelain: string;
  changed_files: string[];
  diff_stat: string;
  full_diff: string;
}

export interface TaskDetailResponse {
  task: TaskRecord;
  latest_checkpoint: Checkpoint | null;
  worktree_snapshot: WorktreeSnapshot | null;
  live_session: LiveSessionSnapshot | null;
  progress?: CheckpointProgress | null;
  check_command?: string | null;
  check?: CheckRun | null;
}

export interface TaskLogsResponse {
  content: string;
  offset: number;
  running: boolean;
}

export interface ProviderHealthRecord {
  provider: string;
  state: ProviderState;
  installed: boolean;
  authenticated: boolean;
  manually_disabled: boolean;
  cooldown_until: string | null;
  consecutive_failures: number;
  last_error: string | null;
  last_checked_at: string | null;
}

export interface ExecutionRecord {
  id: string;
  task_id: string;
  provider: string;
  model: string;
  status: ExecutionStatus;
  failure_kind: string | null;
  output: string;
  changed_files: string[];
  duration_ms: number;
  attempt_number: number;
  provider_session_id: string | null;
  pid: number | null;
  started_at: string;
  finished_at: string | null;
}

export interface ProjectRecord {
  id: string;
  name: string;
  repo_path: string;
  default_branch: string | null;
  created_at: string;
  run_command?: string | null;
  setup_command?: string | null;
  check_command?: string | null;
  /** Files that git ignores but tasks need, such as .env. */
  copy_files?: string[];
}

export interface DaemonStatus {
  healthy: boolean;
  version?: string;
  pid: number;
  total_tasks: number;
  active_tasks: number;
  blocked_tasks: number;
  providers: ProviderHealthRecord[];
}

export interface EnsureDaemonResult {
  online: boolean;
  cli_found: boolean;
  cli_path: string | null;
  message: string | null;
}

export interface GitDirInfo {
  path: string;
  folder_name: string;
  is_git_repo: boolean;
  current_branch: string | null;
  branches: string[];
}

export type ThemeMode = "dark" | "light" | "system";

export type UpdateCheckState =
  | "up_to_date"
  | "update_available"
  | "disabled"
  | "failed";

export type InstallChannel =
  | "app_bundle"
  | "homebrew"
  | "cargo"
  | "standalone";

export interface UpdateInfo {
  state: UpdateCheckState;
  current_version: string;
  latest_version: string | null;
  update_available: boolean;
  release_url: string | null;
  gui_download_url: string | null;
  cli_download_url: string | null;
  release_notes: string | null;
  published_at: string | null;
  install_channel: InstallChannel;
  upgrade_hint: string;
  checked_at: string;
  from_cache: boolean;
  error: string | null;
}

export type StreamMode =
  | "connecting"
  | "live"
  | "reconnecting"
  | "polling_fallback"
  | "offline";

export interface StreamStateSnapshot {
  mode: StreamMode;
  attempt: number;
  reason: string | null;
  epoch: string | null;
  last_event_seq: number;
  last_frame_at: string | null;
  last_sync_at: string | null;
  next_retry_at: string | null;
  last_error: string | null;
}

export interface SyncSnapshot {
  epoch: string;
  stream_seq: number;
  server_version: string;
  tasks: TaskRecord[];
  projects: ProjectRecord[];
  providers: ProviderHealthRecord[];
  active_sessions: Record<string, LiveSessionSnapshot>;
  conflicts: Record<string, TaskConflictInfo>;
}

export type IntegrationStrategy =
  | "merge_ff_only"
  | "merge_no_ff"
  | "export_patch";

export interface IntegrationCheck {
  base_branch: string;
  task_branch: string;
  ahead_count: number;
  behind_count: number;
  repo_dirty: boolean;
  worktree_dirty: boolean;
  uncommitted_files: string[];
  has_conflicts: boolean;
  conflict_files: string[];
  can_ff: boolean;
  can_merge: boolean;
  warnings: string[];
}

export interface IntegrationResult {
  strategy: IntegrationStrategy;
  merged: boolean;
  approved: boolean;
  commit_sha: string | null;
  patch: string | null;
  message: string;
}

export interface WorktreeCleanupResult {
  removed_worktree: boolean;
  deleted_branch: boolean;
  branch_name: string | null;
}
