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

export type ProviderState =
  | "AVAILABLE"
  | "DEGRADED"
  | "RATE_LIMITED"
  | "AUTH_REQUIRED"
  | "UNAVAILABLE"
  | "UNKNOWN";

export type ExecutionStatus =
  | "SUCCEEDED"
  | "FAILED"
  | "CANCELLED"
  | "TIMED_OUT";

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
  started_at: string;
  finished_at: string;
}

export interface ProjectRecord {
  id: string;
  name: string;
  repo_path: string;
  default_branch: string | null;
  created_at: string;
}

export interface DaemonStatus {
  healthy: boolean;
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
