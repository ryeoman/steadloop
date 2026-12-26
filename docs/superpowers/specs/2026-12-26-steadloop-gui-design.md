# Steadloop Desktop GUI Design

> **Agents change. Work continues.** — Moving Steadloop's interactive control center from a terminal UI (`steadloop-tui`) to a native-feeling desktop application built on **Tauri v2** (Rust backend + TypeScript/React frontend).

## 1. Intent & Why

Steadloop is a local-first agent continuity runtime for AI coding tasks. While the CLI and MCP server serve automation and AI hosts, the interactive control center is where a developer writes detailed task prompts, picks target repositories, monitors live agent runs and provider handoffs, and reviews Git diffs.

The existing Ratatui-based `steadloop-tui` is too rigid for these workflows:
- **New Task creation is cramped**: Single-line text entry makes writing multi-line prompts painful, and there is no native folder/directory picker.
- **Reading-heavy workflows suffer**: Reviewing Git diffs, streaming execution logs, and handoff timelines inside fixed terminal panes is hard to scan and select.
- **Layout inflexibility**: Key-driven modal switching cannot match the clarity of a modern desktop workspace.

Replacing `steadloop-tui` with a **Tauri v2** desktop app keeps **Rust as the foundation** (reusing `steadloop-api` and `steadloop-core` directly) while unlocking modern UI/UX polish, native OS dialogs, crisp typography, and spacious layouts.

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **Fully replace `steadloop-tui`** as Steadloop's interactive control center.
- **Project-first 3-pane workspace (Option A)** inspired by Linear and Conductor: Projects & Providers sidebar → Task list → Live Inspector.
- **Spacious New Task Composer (`⌘N`)** featuring a native OS directory picker (`Browse Folder…`), saved-project quick selection, auto-detected Git base branch, and a wide, tall multi-line prompt editor.
- **First-class diff and log inspection** with tabs for `Live Output`, `Git Diff`, `Checkpoints`, and `Prompt`.
- **Seamless daemon & provider management**: Auto-connect/auto-start the local daemon on launch, and manage provider health (`claude`, `agy`, `codex`) inline without cluttering top-level navigation.
- **Dark-first developer aesthetic** with clean visual hierarchy, keyboard shortcuts (`⌘N`, `⌘Enter`, `⌘K`, `Esc`), and optional system light/dark adaptation.

### Non-Goals
- Rewriting the core architecture of `steadloop-runtime`, `steadloop-storage`, `steadloop-worktree`, `steadloop-router`, or `steadloop-api` (small, purely additive endpoints and helpers are in scope; existing CLI/MCP contracts remain backward-compatible).
- Building a cloud-hosted or browser-only web app.
- Maintaining `steadloop-tui` in parallel (it will be removed from the workspace).

### Anti-Goals
- A "debug panel" look with cramped inputs, raw unformatted JSON, or unstyled default widgets.
- Multi-step task creation wizards that slow down quick task submission.
- Silently falling back to paid API billing when subscription providers hit limits.

## 3. Architecture & Workspace Integration

### Crate & Directory Layout
- **New Tauri app**: `crates/steadloop-gui/`
  - `crates/steadloop-gui/src-tauri/`: Rust backend crate (`steadloop-gui`), added to the root Cargo workspace.
  - `crates/steadloop-gui/src/` (and `package.json`, `vite.config.ts`, `tsconfig.json`): TypeScript + React frontend.
- **Remove TUI crate**: Delete `crates/steadloop-tui` and remove it from root `Cargo.toml` and `crates/steadloop-cli/Cargo.toml`.
- **CLI integration**: Remove `steadloop tui` from `steadloop-cli` and optionally add `steadloop gui` (or `steadloop ui`) to launch the desktop app binary if present on `PATH` / `/Applications`.

### Targeted Additive Backend Changes (`steadloop-storage`, `steadloop-worktree`, `steadloop-runtime`, `steadloop-api`)
To preserve Steadloop's single-engine architecture ("one engine, multiple interfaces") without breaking existing CLI or MCP contracts, we add five targeted, backward-compatible capabilities:
1. **Checkpoint History (`GET /tasks/{id}/checkpoints`)**: Add `list_checkpoints(task_id)` in `steadloop-storage` and expose it via `steadloop-api` so the Inspector renders the full checkpoint and provider-handoff timeline.
2. **Untruncated Git Diff (`GET /tasks/{id}/diff`)**: Expose a full worktree diff endpoint (changed file list + complete unified diff, without the 4,000-char excerpt cap) via `steadloop-worktree` and `steadloop-api`.
3. **Live Output Streaming (`GET /tasks/{id}/logs`)**: Incrementally persist/stream provider stdout/stderr while a task is `Running` so the GUI displays real-time execution output rather than waiting until an attempt finishes.
4. **Approve Task (`POST /tasks/{id}/approve`)**: Explicit state transition `ReviewRequired -> Completed` in `steadloop-runtime` and `steadloop-api`.
5. **Request Changes (`POST /tasks/{id}/request-changes`)**: Explicit state transition `ReviewRequired -> Pending` with `{ feedback: String }` appended to the task context, immediately re-queuing the task for execution.

### Rust Backend (`steadloop-gui`) Responsibilities
The Tauri Rust backend acts as the local bridge between the React UI and Steadloop's core engine:
1. **API & Config**: Loads Steadloop's local config (daemon bind address and bearer auth token) and holds a `steadloop_api::ApiClient`.
2. **Daemon Auto-Connect / Auto-Start** *(engineering call)*: On app launch (and via a manual reconnect/restart action), checks `ApiClient::health()`. If offline, locates the `steadloop` CLI binary by searching `PATH` plus standard macOS install locations (`~/.cargo/bin`, `/opt/homebrew/bin`, `/usr/local/bin`) and spawns a detached `steadloop daemon start` so the daemon stays persistent even when the GUI closes. If the binary cannot be found, surfaces an actionable inline setup banner in the Daemon status popover.
3. **Native OS Dialogs**: Uses `tauri-plugin-dialog` for native directory selection (`pick_directory`) when creating tasks or adding projects.
4. **Git Metadata Helper**: Inspects a picked directory (e.g., current/default branch name) so the New Task Composer can pre-fill `base_branch`.
5. **Tauri Commands**: Exposes typed async commands to the frontend:
   - `get_daemon_status`, `ensure_daemon_running`
   - `list_projects`, `add_project`, `remove_project`, `pick_directory`, `inspect_git_dir`
   - `list_tasks`, `get_task_detail`, `get_task_checkpoints`, `get_task_diff`, `get_task_logs`, `submit_task`, `resume_task`, `cancel_task`, `approve_task`, `request_changes`
   - `list_providers`, `enable_provider`, `disable_provider`
   - `list_executions`

## 4. UI/UX & Screen Specifications

### 4.1 Main Workspace (3-Pane Layout)
1. **Left Sidebar (~220px, resizable or fixed)**:
   - **Header**: Steadloop brand + live Daemon status indicator (`● Online` / `○ Connecting` / `● Offline` with click-to-start).
   - **Primary CTA**: `+ New Task (⌘N)` button.
   - **Projects**: `All Projects` plus each registered project (`📁 steadloop`, `📁 api-gateway`, etc.) and `+ Add Folder…` action. Selecting a project filters the Task List and sets the default directory for `+ New Task`.
   - **Providers (bottom pinned)**: Compact status pills for `claude`, `agy`, `codex` showing live health (`healthy`, `degraded`, `rate-limited`, `disabled`). Clicking opens the **Providers & Execution History** modal/drawer.
2. **Middle Pane — Task List (~280–320px)**:
   - Header with task count and state filter (`All`, `Active`, `Review Required`, `Blocked`, `Completed`).
   - Task cards showing: Title, state badge (`Running`, `Handoff`, `Review Required`, `Blocked`, `Completed`, `Failed`), active/assigned provider, and relative timestamp.
   - Selecting a task loads its full detail in the Right Pane.
3. **Right Pane — Live Inspector (flexible width)**:
   - **Task Header**: Title, project path, worktree branch/path, assigned role/effort, and state-specific contextual actions:
     - `Running` / `Assigned` / `Handoff` / `Pending`: **Cancel**
     - `Blocked`: **Resume** (and **Cancel**)
     - `ReviewRequired`: **Approve & Complete** and **Request Changes** (opens a lightweight inline feedback box to re-run)
   - **Tabbed Content**:
     - **Live Output**: Real-time streaming/polled execution logs with timestamps, provider handoff markers, and monospace readability.
     - **Git Diff**: Clean, syntax-highlighted full diff view of changes in the task's worktree (file list + unified/split diff).
     - **Checkpoints**: Full timeline of checkpoints and provider handoffs (why a handoff occurred, remaining work summary).
     - **Prompt**: Full original prompt, acceptance criteria, and routing configuration.

### 4.2 New Task Composer (`⌘N`)
Opened as a spacious centered modal (up to ~760px wide) so prompt writing never feels cramped:
1. **Project Directory**:
   - Selector showing saved projects (pre-selected from the active sidebar project).
   - Native **`Browse Folder…`** button opening the OS folder picker. Picking an unregistered folder automatically populates the path (and optionally registers it as a project).
   - Auto-detected Git base branch badge/selector (e.g. `git: main ▾`).
2. **Title**: Full-width text input.
3. **Prompt**: Wide, tall, multi-line Markdown-friendly editor spanning the full modal width, with comfortable line height and vertical growth/scrolling.
4. **Compact Controls Bar**:
   - Dropdowns/pills for **Role** (`Coder`, `Planner`, `Reviewer`, `Tester`), **Effort** (`Low`, `Medium`, `High`), **Complexity** (`Low`, `Medium`, `High`), and **Routing Policy** (`Balanced`, etc.).
   - Collapsible **+ Acceptance Criteria** list for structured criteria items.
5. **Submit**: `Create & Run (⌘Enter)` button, submitting `TaskSpec` via `ApiClient::submit_task` and immediately selecting the new task in the Live Inspector.

### 4.3 Providers & Execution History Modal
Accessible from the sidebar's Provider pills:
- Lists each provider (`claude`, `agy`, `codex`) with subscription/health status, rate-limit cooldown info, and an **Enable / Disable** toggle.
- Includes a searchable/filterable **Execution History** table across all tasks for auditing runs and handoffs.

### 4.4 Theme & Visual Direction
- **Dark-first** developer palette (deep slate backgrounds, crisp borders, high-contrast sans-serif UI text paired with monospace for paths, branches, diffs, and logs).
- Optional **System / Light / Dark** toggle in settings/header.

## 5. What's Left to the Builder

The implementation plan should settle the following details without needing further product input:
- Frontend library choices (e.g. Tailwind CSS, Lucide icons, diff rendering library, Markdown preview/editor component).
- Exact polling interval (e.g. 1–2s when tasks are active, slower when idle) or future SSE upgrade path.
- Tauri bundle configuration (`tauri.conf.json`, app identifier, window defaults, macOS `.app` bundling, and `.gitignore` updates for `node_modules`, `dist`, and `.superpowers/`).
