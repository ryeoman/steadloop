# Steadloop Desktop GUI (Tauri v2) Implementation Plan

**Goal:** Fully replace `steadloop-tui` with a Rust-backed Tauri v2 desktop application (`crates/steadloop-gui`) featuring a 3-pane project-first workspace, a spacious New Task Composer with native folder picker and wide multi-line prompt editor, live output streaming, full Git diff and checkpoint inspection, and complete `ReviewRequired` approve/request-changes workflows.

**Spec:** [2026-12-26-steadloop-gui-design.md](../specs/2026-12-26-steadloop-gui-design.md)

## Steps
1. **Backend — `ReviewRequired` Transitions & Checkpoints History**: Allow `ReviewRequired -> Pending`, add `list_checkpoints` and `append_task_feedback` in `steadloop-storage`, and add `approve_task` / `request_changes` in `steadloop-runtime`.
2. **Backend — Untruncated Worktree Diff & Live Task Log Streaming**: Add `WorktreeDiff` / `full_diff` in `steadloop-worktree`, incremental `log_path` streaming in `steadloop-providers`, and `task_log_path` / `read_task_logs` in `steadloop-runtime`.
3. **Backend — `steadloop-api` Routes & `ApiClient` Methods**: Expose `GET /tasks/{id}/checkpoints`, `GET /tasks/{id}/diff`, `GET /tasks/{id}/logs`, `POST /tasks/{id}/approve`, and `POST /tasks/{id}/request-changes`.
4. **Remove `steadloop-tui` & Update `steadloop-cli`**: Remove `crates/steadloop-tui` from the workspace and replace `steadloop tui` with `steadloop gui`.
5. **Scaffold `crates/steadloop-gui`**: Set up Tauri v2 Rust backend (`src-tauri`) with `tauri-plugin-dialog`, daemon auto-start/connect, Git directory inspection, and typed Tauri commands, plus Vite + React + TypeScript frontend.
6. **Build Frontend UI/UX**: Implement `Sidebar`, `TaskList`, `TaskInspector` (Live Output, Git Diff, Checkpoints, Prompt), `NewTaskModal` (native folder picker + wide prompt editor), and `ProvidersModal`.
7. **Verify & Document**: Update `README.md`, run `cargo test --workspace`, TypeScript check, Vite build, and `cargo build -p steadloop-gui`.
