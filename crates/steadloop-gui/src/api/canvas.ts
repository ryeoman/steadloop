import { invoke } from "@tauri-apps/api/core";
import type { TaskRecord } from "../types/steadloop";

export interface RepoSummary {
  path: string;
  folder_name: string;
  is_git_repo: boolean;
  current_branch: string | null;
  head_short_sha: string | null;
  head_subject: string | null;
  head_author: string | null;
  is_dirty: boolean;
}

export interface TaskConflictInfo {
  conflicting_task_ids: string[];
  overlapping_files: string[];
}

export const canvasApi = {
  archiveTask: (id: string) => invoke<TaskRecord>("archive_task", { id }),
  unarchiveTask: (id: string) => invoke<TaskRecord>("unarchive_task", { id }),
  getRepoSummary: (path: string) =>
    invoke<RepoSummary>("get_repo_summary", { path }),
  getTaskConflicts: () =>
    invoke<Record<string, TaskConflictInfo>>("get_task_conflicts"),
  openInTerminal: (path: string) =>
    invoke<void>("open_in_terminal", { path }),
  openInFinder: (path: string) => invoke<void>("open_in_finder", { path }),
  openInEditor: (path: string) => invoke<void>("open_in_editor", { path }),
};
