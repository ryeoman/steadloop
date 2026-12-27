import { invoke } from "@tauri-apps/api/core";
import type {
  Checkpoint,
  DaemonStatus,
  EnsureDaemonResult,
  ExecutionRecord,
  GitDirInfo,
  IntegrationCheck,
  IntegrationResult,
  IntegrationStrategy,
  LiveSessionSnapshot,
  ProjectRecord,
  ProviderHealthRecord,
  StreamStateSnapshot,
  TaskDetailResponse,
  TaskEventsResponse,
  TaskLogsResponse,
  TaskRecord,
  TaskSpec,
  UpdateInfo,
  WorktreeCleanupResult,
  WorktreeDiff,
} from "../types/steadloop";

export const api = {
  ensureDaemonRunning: () =>
    invoke<EnsureDaemonResult>("ensure_daemon_running"),
  getDaemonStatus: () => invoke<DaemonStatus>("get_daemon_status"),

  listProjects: () => invoke<ProjectRecord[]>("list_projects"),
  addProject: (name: string, repoPath: string, defaultBranch: string | null) =>
    invoke<ProjectRecord>("add_project", {
      name,
      repoPath,
      defaultBranch,
    }),
  removeProject: (id: string) => invoke<boolean>("remove_project", { id }),

  pickDirectory: () => invoke<string | null>("pick_directory"),
  inspectGitDir: (path: string) =>
    invoke<GitDirInfo>("inspect_git_dir", { path }),

  listTasks: () => invoke<TaskRecord[]>("list_tasks"),
  getTaskDetail: (id: string) =>
    invoke<TaskDetailResponse>("get_task_detail", { id }),
  getTaskCheckpoints: (id: string) =>
    invoke<Checkpoint[]>("get_task_checkpoints", { id }),
  getTaskDiff: (id: string) => invoke<WorktreeDiff>("get_task_diff", { id }),
  getTaskLogs: (id: string, offset: number) =>
    invoke<TaskLogsResponse>("get_task_logs", { id, offset }),
  getTaskEvents: (
    id: string,
    afterSeq: number,
    limit: number,
    waitMs: number,
  ) =>
    invoke<TaskEventsResponse>("get_task_events", {
      id,
      afterSeq,
      limit,
      waitMs,
    }),
  getAddedAgentResumeCommand: (provider: string, sessionId: string) =>
    invoke<string | null>("get_added_agent_resume_command", {
      provider,
      sessionId,
    }),
  listActiveSessions: () =>
    invoke<Record<string, LiveSessionSnapshot>>("list_active_sessions"),

  submitTask: (spec: TaskSpec) => invoke<TaskRecord>("submit_task", { spec }),
  pauseTask: (id: string) => invoke<TaskRecord>("pause_task", { id }),
  handoffTask: (id: string, target?: string | null, reason?: string | null) =>
    invoke<TaskRecord>("handoff_task", {
      id,
      target: target ?? null,
      reason: reason ?? null,
    }),
  resumeTask: (id: string) => invoke<TaskRecord>("resume_task", { id }),
  cancelTask: (id: string) => invoke<TaskRecord>("cancel_task", { id }),
  approveTask: (id: string) => invoke<TaskRecord>("approve_task", { id }),
  getTaskIntegrationCheck: (id: string) =>
    invoke<IntegrationCheck>("get_task_integration_check", { id }),
  integrateTask: (
    id: string,
    strategy: IntegrationStrategy,
    approveOnSuccess: boolean,
    commitMessage?: string | null,
  ) =>
    invoke<IntegrationResult>("integrate_task", {
      id,
      strategy,
      approveOnSuccess,
      commitMessage: commitMessage ?? null,
    }),
  cleanupTaskWorktree: (id: string, deleteBranch: boolean) =>
    invoke<WorktreeCleanupResult>("cleanup_task_worktree", {
      id,
      deleteBranch,
    }),
  requestChanges: (id: string, feedback: string) =>
    invoke<TaskRecord>("request_changes", { id, feedback }),
  followUpTask: (id: string, message: string) =>
    invoke<TaskRecord>("follow_up_task", { id, message }),

  listProviders: () => invoke<ProviderHealthRecord[]>("list_providers"),
  resetProviderHealth: (id: string) =>
    invoke<ProviderHealthRecord>("reset_provider_health", { id }),
  enableProvider: (id: string) => invoke<void>("enable_provider", { id }),
  disableProvider: (id: string) => invoke<void>("disable_provider", { id }),

  listExecutions: (taskId?: string) =>
    invoke<ExecutionRecord[]>("list_executions", {
      taskId: taskId ?? null,
    }),

  getStreamStatus: () => invoke<StreamStateSnapshot>("get_stream_status"),
  triggerStreamResync: () => invoke<void>("trigger_stream_resync"),

  checkForUpdates: (force: boolean) =>
    invoke<UpdateInfo>("check_for_updates", { force }),
  openExternalUrl: (url: string) =>
    invoke<void>("open_external_url", { url }),
};
