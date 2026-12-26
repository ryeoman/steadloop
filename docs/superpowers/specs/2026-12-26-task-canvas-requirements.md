# Steadloop — Spatial Task Canvas Requirements & Architecture

> **Agents change. Work continues.** — Evolving Steadloop Desktop GUI from a 3-pane task list into a Shep-inspired spatial continuity canvas.

## 1. Executive Summary

Steadloop is a local-first, provider-agnostic **agent continuity runtime** written in Rust. While `steadloop-gui` (Tauri v2 + React 18) currently provides a 3-pane Linear-style workspace (Sidebar → Task List → Task Inspector), developers running multiple parallel tasks across repositories and AI coding subscriptions (`claude`, `agy`, `codex`) need immediate spatial visibility into:

- Which **repositories** have active worktrees and what base branches they branch from.
- Which **tasks** are actively running, waiting on human review/unblock, or mid-handoff between providers.
- How **subscription capacity** and **cross-provider failover** are behaving in real time.

Inspired by **Shep** (`shep.bot`), this specification defines the **Product Requirements** and **System Architecture** for a spatial **Task Canvas** in `steadloop-gui`. Rather than cloning Shep's GitHub PR/CI automation, Steadloop adapts the spatial `RepoNode → TaskNode` graph to highlight Steadloop's core differentiator: **durable cross-provider continuity, live session observability, and isolated Git worktree safety.**

---

## 2. Product Vision, Goals, Non-Goals & Anti-Goals

### Goals
- **Spatial Clarity at Scale**: Visualize repositories as root anchor nodes and delegated tasks as isolated Git worktree nodes branching off them, making parallel execution immediately scannable.
- **Continuity-First Differentiation**: Surface provider ownership, live `SessionPhase` activity, heartbeat/stalled indicators, and cross-provider handoff lineage (`claude → agy · 1 handoff`) directly on canvas nodes and edges.
- **Zero-Friction Human Triage**: Provide a top **Fleet & Continuity Bar** with live status counters and a **`Triage (N)`** action that pans/zooms the camera straight to tasks needing review or unblock, paired with one-click contextual card CTAs (`Review Diff`, `Resume`).
- **Preserve Existing Workflows**: Keep `steadloopd`, CLI, and MCP contracts 100% backward-compatible, reuse the existing `TaskInspector` (`Session`, `Git Diff`, `Checkpoints`, `Prompt`) inside a slide-over `InspectorDrawer`, and retain a toggle back to the classic `List` view.

### Non-Goals
- **Not a GitHub PR/CI automation platform or cloud control plane**: Steadloop remains local-first continuity infrastructure (`docs/PRODUCT.md`), not a hosted SDLC/CI runner.
- **No silent API fallback**: Subscription-only billing policies (`allow_api_fallback = false`) remain strictly enforced.
- **No auto-merge**: Unreviewed worktree changes are never automatically merged into base branches.
- **No core engine rewrite**: `steadloop-runtime`, `steadloop-router`, `steadloop-worktree`, and `steadloop-storage` require only small, additive endpoints and fields.

### Anti-Goals
- Cluttered node cards that render raw JSON logs or full unified diffs inline.
- N+1 per-node polling that degrades `steadloopd` or UI responsiveness.
- Requiring users to manually position nodes before the canvas is usable.

---

## 3. Functional Requirements — Product Specification (PM)

### FR-1: Top Fleet & Continuity Bar
A persistent header bar spanning the top of the workspace:
- **Live Fleet Counters** (computed over **non-archived** tasks so archiving a terminal `FAILED` task clears it from active attention):
  - `Running`: count of non-archived tasks in `RUNNING`.
  - `Queued / Handoff`: count of non-archived tasks in `PENDING`, `PLANNING`, `ASSIGNED`, `CHECKPOINTING`, `HANDOFF`.
  - `Needs You`: count of non-archived tasks in `REVIEW_REQUIRED` or `BLOCKED`.
  - `Failed`: count of non-archived tasks in `FAILED`.
- **`Triage (N)` CTA**:
  - Highlighted whenever `Needs You > 0`; disabled/muted when `0`.
  - Clicking (or pressing `T`) smoothly pans and zooms the canvas to the next `REVIEW_REQUIRED` or `BLOCKED` `TaskNode` and opens `InspectorDrawer` to the relevant tab (`diff` for `REVIEW_REQUIRED`, `output` for `BLOCKED`). Repeated clicks cycle through all `Needs You` tasks.
- **Live Provider Capacity Strip**:
  - Compact status pills for each configured provider (`claude`, `agy`, `codex`) showing health state (`AVAILABLE`, `RATE_LIMITED` with live remaining cooldown timer, `AUTH_REQUIRED`, `DEGRADED`, `DISABLED`) and active running task count (e.g., `claude · 2 active`).
  - Clicking any provider pill opens `ProvidersModal`.
- **View Switcher & Daemon Pill**:
  - Segmented toggle between `Canvas` (default) and `List` (classic 3-pane view).
  - Persistent Daemon status pill (`Online` / `Starting` / `Offline` with click-to-reconnect).

**Acceptance Criteria**:
- Fleet counters match the current `tasks` state within one poll cycle.
- Clicking `Triage (N)` cycles through every `REVIEW_REQUIRED` / `BLOCKED` task in deterministic order without losing user pan/zoom responsiveness.

---

### FR-2: Collapsible Left Sessions & Projects Sidebar
- **Project-Grouped Task Tree**:
  - Lists all registered projects (`All Projects` + each project folder) with collapsible child task rows showing a state dot, truncated title, and live activity indicator when `RUNNING`.
  - Clicking a project row centers/focuses that `RepoNode` on the canvas (or filters to that project).
  - Clicking a task row smoothly pans/zooms the canvas to that `TaskNode` and opens `InspectorDrawer`.
- **Quick Actions & Footer**:
  - `+ New Task (⌘N)`, `+ Add Folder…`, search/filter input, and a sidebar collapse/expand toggle.
  - Bottom utility bar preserving theme switcher (`dark` / `light` / `system`) and update check/modal trigger.

**Acceptance Criteria**:
- Collapsing the sidebar expands the canvas viewport cleanly without clipping floating toolbars or drawers.
- Filtering by search query updates both the sidebar tree and highlights/filters matching canvas nodes.

---

### FR-3: Repository Root Node (`RepoNode`)
Represents a Git repository on the canvas as the parent anchor for its delegated tasks:
- **Header & Git Metadata**:
  - Repository name, base/current branch badge (e.g., `main`), latest `HEAD` commit short SHA + subject + author, and a subtle `dirty` indicator if the main working tree has uncommitted changes.
- **Inline Quick-Action Bar**:
  - Open in Editor (`</>`), Open in Terminal (`>_`), Open in Finder/File Manager, and Refresh Git metadata.
- **Primary Node CTA**:
  - Prominent **`+ New`** button directly on the `RepoNode` that opens `NewTaskModal` pre-scoped to that repository's `repo_path` and detected `base_branch`.
- **Collapse/Expand Toggle**:
  - Allows folding/unfolding all child `TaskNode`s belonging to that repository on multi-repo canvases (showing a collapsed count badge, e.g., `4 tasks`).

**Acceptance Criteria**:
- Clicking `+ New` on a `RepoNode` pre-populates `repo_path` and `base_branch` in `NewTaskModal`.
- Quick-action buttons open the exact repository directory safely without shell interpolation.

---

### FR-4: Task / Worktree Node (`TaskNode`)
Represents an individual Steadloop task and its isolated Git worktree (`steadloop/<task-id>`):
- **Color-Coded Left Accent Border**:
  - **Amber**: `REVIEW_REQUIRED`, `BLOCKED` (human attention required)
  - **Cyan / Indigo**: `RUNNING`, `ASSIGNED`, `PLANNING` (active execution)
  - **Violet (pulsing)**: `CHECKPOINTING`, `HANDOFF` (continuity transition in progress)
  - **Emerald**: `COMPLETED`
  - **Red**: `FAILED`
  - **Slate / Muted**: `PENDING`, `CANCELLED`
- **Node Header**:
  - Role icon (`coder`, `planner`, `architect`, `reviewer`, `tester`, `debugger`, `researcher`, `integrator`), Task Title, and State badge + status dot.
- **Continuity & Live Activity Body**:
  - When idle/terminal: concise 2-line prompt summary.
  - When `RUNNING`: live `LiveSessionSnapshot.current_activity`, `SessionPhase` badge, elapsed timer, and a `Stalled` warning badge if `last_event_at` is older than 60s.
  - **Continuity Lineage Pill**: Displays `TaskRecord.provider_lineage` directly from `GET /tasks` (zero N+1 checkpoint queries), showing active/last provider and model plus the handoff chain when `handoff_count > 0` (e.g., `claude ➔ agy · 1 handoff`), making cross-provider continuity visible directly on the canvas.
- **Node Footer & Contextual CTA**:
  - Short task ID / worktree branch label, quick-icon buttons (Checkpoints count/history, Session Timeline, Open Worktree in Terminal/Finder, Archive), and one **Primary Contextual CTA**:
    - `REVIEW_REQUIRED` → **`Review Diff`** (opens `InspectorDrawer` on `diff` tab)
    - `BLOCKED` → **`Resume`** (calls `POST /tasks/{id}/resume` or opens `InspectorDrawer` on `output` tab)
    - `RUNNING` → **`Streaming…`** (opens `InspectorDrawer` on `output` tab)
    - `CHECKPOINTING` / `HANDOFF` → **`Handing Off…`**
    - `COMPLETED` → **`Completed`** badge
    - `FAILED` / `CANCELLED` → **`Inspect`** (opens `InspectorDrawer`) + **`Clone & Retry`** (opens `NewTaskModal` pre-filled with the task's spec fields to submit a fresh task, preserving immutable terminal audit history in accordance with `TaskState::can_transition_to`)

**Acceptance Criteria**:
- Clicking a `TaskNode` body selects it and opens `InspectorDrawer`; clicking a specific quick-icon or contextual CTA opens `InspectorDrawer` directly to the corresponding tab.
- `Compact` density mode hides the 2-line summary body while preserving header, continuity lineage pill, and primary CTA.

---

### FR-5: Animated Continuity Edges (`ContinuityEdge`)
Smooth Bezier curves connecting a `RepoNode` right handle to each child `TaskNode` left handle:
- **`RUNNING`**: Animated flowing dashed stroke in cyan/indigo.
- **`CHECKPOINTING` / `HANDOFF`**: Pulsing violet/amber stroke with an inline midpoint pill (`handoff #N`).
- **`REVIEW_REQUIRED`**: Solid amber/blue highlight stroke.
- **`COMPLETED`**: Subtle solid emerald/muted stroke.
- **`BLOCKED` / `FAILED`**: Dashed amber/red warning stroke.
- **Accessibility**: Respects `prefers-reduced-motion: reduce` by rendering static strokes without dash animation.

---

### FR-6: Canvas Controls Toolbar
Floating toolbar in the top-right corner of the canvas (below the Fleet Bar):
- **Density Toggle**: `Default` | `Compact` card sizing.
- **`Show Archived` Toggle**: Controls visibility of archived tasks (off by default).
- **Viewport Controls**: Zoom In (`+`), Zoom Out (`-`), Fit View (`F`), and Reset / Auto-Layout (clears manual drag offsets and re-runs deterministic layout).

---

### FR-7: Slide-Over Task Inspector Drawer (`InspectorDrawer`)
- Opens from the right edge of the canvas (480–640px wide, resizable, `Esc` to close) **without unmounting the canvas or resetting pan/zoom**.
- Wraps the existing `TaskInspector` component (`Session` Timeline/Raw, `Git Diff`, `Checkpoints`, `Prompt`) with an `initialTab` prop so contextual CTAs land on the right tab immediately.
- Supports all existing task actions (`Approve & Complete`, `Request Changes`, `Resume`, `Cancel`) plus `Archive` / `Unarchive`.

---

### FR-8: Task Archiving Lifecycle
- Only **terminal** tasks (`COMPLETED`, `CANCELLED`, `FAILED` — i.e. `task.state.is_terminal()`) can be archived from the `TaskNode` footer or `InspectorDrawer`; attempting to archive an active/non-terminal task returns `409 Conflict`.
- Archived tasks remain persisted in SQLite (`archived_at` timestamp) for full audit and execution history, and are excluded from the default canvas and Fleet Bar counters unless `Show Archived` is enabled.
- Archived tasks can be unarchived at any time via `POST /tasks/{id}/unarchive` (idempotent `200 OK`) when `Show Archived` is on.

---

### FR-9: Multi-Project Canvas & Unregistered Repo Handling
- All registered projects render as vertically stacked `RepoNode → TaskNode[]` trees (or filtered to a single project when selected in the sidebar).
- Repository paths are normalized (canonicalized with trailing separators stripped) before grouping tasks under `RepoNode`s so duplicate repo anchors cannot occur (e.g., `/repo/` vs `/repo`).
- Tasks submitted via CLI or MCP whose normalized `repo_path` is not in the `projects` table are grouped under a virtual/unregistered `RepoNode` with a one-click **`Pin Project`** action so no in-flight or historical task is ever hidden.

---

### FR-10: UX Edge States & Spatial Search
- **Empty Workspace (0 projects, 0 tasks)**: Render a centered onboarding card on the canvas with **`Add Repository Folder`** and **`New Task (⌘N)`** CTAs.
- **Empty Repository (0 visible tasks)**: `RepoNode` renders with a subtle empty hint and `+ New` affordance, plus a hint badge when tasks exist but are hidden by `Show Archived = off` or an active search query.
- **Daemon Offline**: Display a non-blocking top banner with a **`Start / Reconnect Daemon`** action; if prior state was loaded, keep the last-known canvas visible in read-only mode.
- **All Providers Unavailable / Cooldown**: Display an inline **Continuity Paused** indicator in the Fleet Bar showing the earliest `cooldown_until` countdown and confirming that queued tasks, checkpoints, and worktrees remain safely preserved (`docs/PRODUCT.md` Scenario 4).
- **Search & Scale Behavior**: Typing in the sidebar search box highlights matching `TaskNode`s/`RepoNode`s and dims non-matching nodes (preserving spatial memory instead of jarring layout jumps), paired with a one-click clear-filter pill.

---

### FR-11: Phase 2 Creative Continuity Extensions (Post-MVP)
Explicitly scoped for Phase 2 after Canvas MVP ships:
- **Task Dependency Chains (`Task → Task` DAG Edges)**: Support `depends_on: Vec<TaskId>` so a `coder` task can visually branch into a downstream `tester` or `reviewer` task on the canvas, gated by the `steadloop-runtime` scheduler.
- **Worktree File-Overlap Conflict Indicator**: Compare `changed_files` across active worktrees in the same repository and display a conflict warning badge on overlapping `TaskNode`s before human merge.
- **Opt-In Local Run Bar on `RepoNode`**: Optional user-configured local dev/preview command on `RepoNode` (strictly user-initiated, never auto-executed by agents).

---

## 4. System Architecture & Technical Design (Architect)

### 4.1 High-Level Component & Data Flow

```mermaid
flowchart LR
    Daemon["steadloopd / steadloop-api (SQLite + Worktrees)"]
    Bridge["steadloop-gui/src-tauri (Tauri v2 Commands + Git/OS Helpers)"]
    Store["React App State (Tasks, Projects, Providers, LiveSessions)"]

    Daemon --> Bridge
    Bridge --> Store

    Store --> Fleet["TopFleetBar (Counters, Triage, Provider Strip)"]
    Store --> Sidebar["SessionSidebar (Project/Task Tree)"]
    Store --> Canvas["TaskCanvas (@xyflow/react)"]
    Store --> Drawer["InspectorDrawer (TaskInspector)"]

    Canvas --> Repo["RepoNode"]
    Canvas --> Task["TaskNode"]
    Canvas --> Edge["ContinuityEdge"]
    Canvas --> Toolbar["CanvasToolbar"]
```

### 4.2 State Ownership & Architectural Boundaries

| State Category | Owner | Persistence | Notes |
| :--- | :--- | :--- | :--- |
| Tasks, `archived_at`, Projects, Checkpoints, Executions, ProviderHealth | `steadloopd` | SQLite (`steadloop-storage`) | Single source of truth across CLI, MCP, and GUI. |
| `LiveSessionSnapshot` & `AgentEvent` stream | `steadloop-runtime` | In-memory + SQLite `execution_events` | Polled via `listActiveSessions` and `getTaskEvents`. |
| Node drag offsets, viewport `{ x, y, zoom }`, collapsed repos | `steadloop-gui` | `localStorage` | Presentation-only; `Reset Layout` clears drag offsets. |
| `viewMode` (`canvas` \| `list`), `density`, `showArchived`, sidebar state | `steadloop-gui` | `localStorage` | Instant local UI preference. |

### 4.3 Deterministic Auto-Layout
- **Phase 1**: Left-to-right hierarchical tree layout (`canvas/layout.ts`) positioning each `RepoNode` at column `x = 0` and its child `TaskNode`s at `x = 380` stacked vertically with deterministic spacing (`default` vs `compact`), stacking multiple projects vertically with generous group padding.
- **Manual Override**: Users can drag any node; custom positions are stored in `localStorage` keyed by node ID and merged over auto-layout until `Reset Layout` is clicked.
- **Phase 2**: Upgrade `layout.ts` to `@dagrejs/dagre` (or ELK) when `Task → Task` dependency edges (`depends_on`) are introduced.

### 4.4 Frontend Architecture (`crates/steadloop-gui`)
- **New Dependency**: `@xyflow/react` (MIT license, React 18 compatible).
- **Planned Component Layout** under `crates/steadloop-gui/src/components/`:
  - `TopFleetBar.tsx` — Fleet counters, `Triage (N)`, live provider capacity strip, `Canvas | List` switcher, Daemon pill.
  - `canvas/TaskCanvas.tsx` — `@xyflow/react` wrapper, `<Background />`, `<MiniMap />` (optional/collapsible), triage camera controller (`fitView` / `setCenter`), keyboard shortcuts (`T`, `F`, `Esc`).
  - `canvas/RepoNode.tsx` — Memoized custom node (`React.memo`) for repository anchor + quick actions + `+ New`.
  - `canvas/TaskNode.tsx` — Memoized custom node (`React.memo`) for task/worktree card, continuity lineage pill, live activity, and contextual CTA.
  - `canvas/ContinuityEdge.tsx` — Custom Bezier edge with state-driven stroke styling and `handoff #N` midpoint pill.
  - `canvas/CanvasToolbar.tsx` — Floating density, `Show Archived`, zoom, fit-view, and reset-layout controls.
  - `canvas/layout.ts` — Deterministic tree layout + `localStorage` position merging.
  - `InspectorDrawer.tsx` — Slide-over drawer wrapping `TaskInspector.tsx` (extended with `initialTab` and archive/unarchive actions).
  - `Sidebar.tsx` — Enhanced with collapsible project-to-task tree and sidebar collapse toggle.
  - `App.tsx` — Hosts `TopFleetBar`, `viewMode` (`canvas` | `list`) switcher, `InspectorDrawer`, and existing modals (`NewTaskModal`, `ProvidersModal`, `UpdateModal`).

### 4.5 Targeted Additive Backend & Tauri Bridge Changes

#### Phase 1 (Minimal & Backward-Compatible)
1. **Core Model (`crates/steadloop-core/src/models.rs`)**:
   - Add `#[serde(default)] pub archived_at: Option<DateTime<Utc>>` and `#[serde(default)] pub provider_lineage: Vec<ProviderId>` to `TaskRecord`.
2. **Storage (`crates/steadloop-storage/src/lib.rs`)**:
   - Additive SQLite migrations:
     - `ALTER TABLE tasks ADD COLUMN archived_at TEXT;`
     - `ALTER TABLE tasks ADD COLUMN provider_lineage_json TEXT NOT NULL DEFAULT '[]';`
   - Update `provider_lineage_json` atomically on task assignment/handoff whenever the assigned provider changes (recording consecutive provider transitions, e.g., `["claude", "agy"]`).
   - Add `set_task_archived(&self, task_id: &TaskId, archived_at: Option<DateTime<Utc>>) -> Result<TaskRecord>` and extend `list_tasks` with an optional `include_archived: bool` filter.
3. **Daemon HTTP API (`crates/steadloop-api/src/lib.rs`)**:
   - Add `POST /tasks/{id}/archive` (returns `200 OK` with updated `TaskRecord` if `task.state.is_terminal()`, `409 Conflict` if non-terminal, `404 Not Found` if unknown) and `POST /tasks/{id}/unarchive` (idempotent `200 OK`).
   - Support `?include_archived=true|false` on `GET /tasks` (default `true` so CLI and MCP callers remain 100% unchanged).
4. **Tauri Bridge (`crates/steadloop-gui/src-tauri/src/git.rs` & `lib.rs`)**:
   - Expose `archive_task(id)` and `unarchive_task(id)` commands.
   - Extend `GitDirInfo` (or add `RepoSummary` alongside it) via `get_repo_summary(path)`:
     ```rust
     pub struct RepoSummary {
         pub path: String,
         pub folder_name: String,
         pub is_git_repo: bool,
         pub current_branch: Option<String>,
         pub head_short_sha: Option<String>,
         pub head_subject: Option<String>,
         pub head_author: Option<String>,
         pub is_dirty: bool,
     }
     ```
   - Add `open_in_terminal(path)`, `open_in_finder(path)`, and `open_in_editor(path)` commands.

#### Phase 2 (Post-MVP)
- `task_dependencies` table (`task_id`, `depends_on_task_id`) + scheduler gating in `steadloop-runtime`.
- Worktree file-overlap conflict endpoint (`GET /projects/{id}/conflicts`).
- Optional SSE push stream (`GET /events/stream`) to replace polling at higher task concurrency.

### 4.6 Performance & Polling Strategy
- **Zero N+1 Polling**: Continue using a single batched poll (`getDaemonStatus`, `listProjects`, `listTasks`, `listActiveSessions`) every `1.5s` when tasks are active and `5s` when idle.
- **Scoped Detail Fetching**: `getTaskDetail`, `getTaskDiff`, `getTaskCheckpoints`, and `getTaskEvents` are fetched **only** for the single task currently open in `InspectorDrawer`.
- **Cached Repo Summaries**: `get_repo_summary` is cached per `repo_path` in the frontend and refreshed every 15–30s or on explicit user refresh.
- **Render Isolation**: Custom `RepoNode`, `TaskNode`, and `ContinuityEdge` components are wrapped in `React.memo` with narrow props so live elapsed timers or session updates only re-render affected nodes.

### 4.7 Security, Safety & Accessibility
- **Safe OS Openers**:
  - `open_in_terminal`, `open_in_finder`, and `open_in_editor` must canonicalize `path`, verify it is an existing directory matching a registered project `repo_path` or a known task `worktree_path` (rejecting any other path with an error), and invoke OS binaries directly via `std::process::Command` argument arrays (never `sh -c` or shell string interpolation).
  - Cross-platform behavior: macOS uses `open -a Terminal <path>`, `open <path>`, and editor detection (`code`, `cursor`, `zed`, or `open -b com.microsoft.VSCode`); Linux uses `xdg-open` / detected terminal/editor binaries, surfacing a graceful error toast if no editor binary is found.
- **Invariants Preserved**: Subscription-only billing guard (`allow_api_fallback = false`), isolated Git worktree execution, and no auto-merge remain untouched.
- **Keyboard & Accessibility**:
  - Shortcuts: `⌘N` (New Task), `T` (Triage next), `F` (Fit View), `Esc` (Close Drawer/Modal).
  - ARIA labels on canvas controls, fleet counters, and node CTAs; high-contrast `tokens.css` variables for dark/light themes; `prefers-reduced-motion` support on animated edges.

---

## 5. Phased Delivery Roadmap & Acceptance Criteria

### Phase 1 — Canvas MVP
1. **Backend & Tauri Bridge**: Add `archived_at` to `steadloop-core` / `steadloop-storage` / `steadloop-api`, plus `get_repo_summary` and allowlisted `open_in_*` Tauri commands.
2. **Canvas Core**: Install `@xyflow/react`; implement `layout.ts`, `RepoNode`, `TaskNode`, `ContinuityEdge`, `CanvasToolbar`, and `TaskCanvas`.
3. **Workspace Shell**: Implement `TopFleetBar`, `InspectorDrawer` (wrapping `TaskInspector` with `initialTab`), collapsible project-task `Sidebar`, and `Canvas | List` view switcher in `App.tsx`.

### Phase 2 — DAG & Conflict Intelligence
1. **Task Dependency Chains**: `depends_on` model/storage/runtime scheduling + `Task → Task` canvas edges.
2. **Worktree Conflict Radar**: Cross-worktree `changed_files` overlap detection and warning badges.
3. **SSE Push Stream**: Optional `/events/stream` upgrade for instant canvas updates.

### Phase 1 Verification Checklist
- [ ] `RepoNode` renders branch, HEAD commit summary/author, dirty indicator, quick-action buttons, and `+ New` button, with normalized `repo_path` grouping.
- [ ] `TaskNode` renders state-colored accent border, role icon, live `SessionPhase`/activity when running, `Stalled` warning after 60s without events, `provider_lineage` pill on handoffs (zero N+1 calls), and contextual CTA (`Review Diff`, `Resume`, `Inspect` + `Clone & Retry`).
- [ ] `Triage (N)` pans/zooms to the next `REVIEW_REQUIRED` or `BLOCKED` node and opens `InspectorDrawer` on the matching tab.
- [ ] Archiving a terminal task hides it from the default canvas and Fleet Bar counters; toggling `Show Archived` reveals it with an `Unarchive` action; attempting `POST /tasks/{id}/archive` on a non-terminal task returns `409 Conflict`.
- [ ] Empty workspace, empty repository, daemon offline, and all-providers-paused (`Continuity Paused` cooldown countdown) states render cleanly.
- [ ] `open_in_terminal`, `open_in_finder`, and `open_in_editor` reject non-allowlisted paths.
- [ ] `Canvas | List` toggle switches cleanly without losing selected task or daemon connection.
- [ ] `cargo test` (core/storage/api/gui) and `npm run build` (`tsc --noEmit && vite build`) pass cleanly.
