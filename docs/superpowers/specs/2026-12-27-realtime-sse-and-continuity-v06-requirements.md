# Steadloop v0.6.0 — Real-Time SSE Pipeline & Core Continuity Requirements

> **Agents change. Work continues.** — Replacing GUI polling with a resilient daemon SSE stream and closing the highest-value continuity gaps left in v0.5.0.

**Status:** Finalized for Implementation Planning  
**Date:** 2026-12-27  
**Baseline:** `v0.5.0` (commit `7b04e31`)  
**Scope:** Part 1 (`steadloop-gui` real-time SSE pipeline) and Part 2 (`F2.1`, `F2.2`, and `F2.5` for `v0.6.0`; `F2.3` for `v0.6.1`)

---

## 1. Executive Summary

Steadloop `v0.5.0` shipped the Spatial Task Canvas, task dependency DAG (`depends_on`), Worktree Conflict Radar (`/tasks/conflicts`), opt-in `RepoNode` local run bar, and an initial daemon SSE endpoint (`GET /events/stream`). However, `steadloop-gui` still polls the daemon every 1.5s–5s in `App.tsx` and runs three additional polling loops in `TaskInspector.tsx`. Meanwhile, inspecting the `v0.5.0` implementation reveals three concrete gaps against Steadloop's mission (*"Agents change. Work continues."*):

1. **The SSE endpoint cannot yet guarantee zero missed transitions.** `handle_events_stream` in `crates/steadloop-api/src/lib.rs` only forwards `AgentEvent` records from a 512-slot `broadcast::channel`, silently drops events on `RecvError::Lagged`, omits SSE `id:` fields and `Last-Event-ID` replay, and never broadcasts task, project, provider health, or conflict mutations.
2. **Cooldown recovery and startup recovery are not automated.** `handle_daemon` in `crates/steadloop-cli/src/main.rs` calls `reconcile_on_startup()` once and starts HTTP serving, without dispatching recovered `HANDOFF` tasks or waking tasks blocked by expired provider rate-limit cooldowns.
3. **In-flight cancellation is not wired to the child process.** `RuntimeEngine::execute_loop` in `crates/steadloop-runtime/src/lib.rs` creates and immediately drops `_cancel_tx` (`let (_cancel_tx, cancel_rx) = watch::channel(false);`), so cancelling a task only flips SQLite state while the spawned provider CLI keeps running and consuming quota. There is also no way to pause and checkpoint a running task or intentionally switch its provider mid-flight.

This specification defines complete functional and architectural requirements to solve (1) in full and deliver (2), (3), and opt-in native desktop attention notifications (`F2.5`) together as the `v0.6.0` milestone, while scoping guided worktree integration (`F2.3`) as `v0.6.1` and deferring `F2.4` to `v0.7+`.

---

## 2. Product Goals, Non-Goals, and Anti-Goals

### Goals
- **Real-Time, Lossless UI Sync:** Deliver task state changes, provider cooldown updates, project changes, conflict updates, and live session events to `steadloop-gui` over `GET /events/stream` with zero missed transitions across lag, network drop, sleep/wake, or daemon restart.
- **Keep Secrets Out of the Webview:** Maintain the daemon `Authorization: Bearer <token>` strictly inside Rust (`GuiState { client: ApiClient }`), never exposing it to React or browser `EventSource`.
- **Automatic Recovery When Capacity Returns:** Honor the Scenario 4 promise in `docs/PRODUCT.md` by automatically dispatching recovered `HANDOFF` tasks, newly unblocked DAG dependents, and tasks whose provider cooldown expired.
- **Intentional Mid-Flight Continuity:** Let developers cancel, pause-and-checkpoint, or switch a running task to another routable provider without losing partial Git worktree changes or leaving orphan child processes behind.
- **Backward Compatibility:** Keep existing `GET /events/stream` consumers filtering `event: agent_event`, CLI flags, MCP tools, and existing `config.toml` files working without breaking changes.

### Non-Goals
- **No Cloud Control Plane or PR/CI Automation:** Steadloop stays local-first continuity infrastructure (`docs/PRODUCT.md`).
- **No Silent API Fallback:** `billing.mode = "subscription_only"` and `allow_api_fallback = false` remain strictly enforced, including on manual provider switches.
- **No Auto-Merge:** Unreviewed worktree changes are never automatically merged into a base branch.
- **No Webview Direct HTTP Access:** React communicates only through typed Tauri commands and events.

### Anti-Goals
- Polling timers running alongside a healthy live SSE stream for daemon state that SSE already pushes.
- Retrying human-actionable `BLOCKED` tasks (such as failed upstream dependencies, missing worktrees, or manual pauses) in the autonomous recovery loop.
- Recomputing `git status` across every worktree on every streaming assistant token delta.
- Spawning duplicate SSE connections on React StrictMode double-mounts, Vite HMR, or window reloads.

---

## 3. Architecture Evaluation (Part 1 — SSE Delivery)

Three shapes were evaluated for connecting `steadloop-gui` to `GET /events/stream`:

| Shape | Description | Outcome |
| :--- | :--- | :--- |
| **A. Direct Webview SSE** | Pass `api_bind` and `auth_token` to React and stream with `fetch`. | **Rejected.** Leaks the daemon bearer token to the webview, duplicates auth and config logic outside `steadloop-api`, and breaks on token rotation. |
| **B. AgentEvent-Only Bridge** | Forward v0.5.0's `AgentEvent` stream through Tauri while keeping `list_tasks` / `status` / `conflicts` polling. | **Rejected.** Does not eliminate polling, misses CLI/MCP/archive/provider mutations, and silently drops lagged events. |
| **C. Unified EventHub + `ApiClient` Stream + Tauri Background Supervisor** | Upgrade `/events/stream` to emit typed domain and agent events with monotonic `epoch:seq` cursors and bounded replay; host the SSE parser in `steadloop-api::ApiClient`; run one singleton background listener in `steadloop-gui/src-tauri/src/stream.rs`. | **Chosen.** One state owner per layer, zero token exposure, zero missed transitions, clean reuse by CLI/other clients, and automatic fallback to polling on legacy daemons or disconnects. |

### High-Level Data Flow

```mermaid
flowchart LR
    subgraph Daemon["steadloopd"]
        Storage["Storage (SQLite)"]
        Engine["RuntimeEngine + Scheduler"]
        Hub["EventHub (epoch, seq, 2048 ring, broadcast)"]
        API["steadloop-api (GET /events/stream + REST)"]
    end

    subgraph Tauri["steadloop-gui/src-tauri"]
        Client["ApiClient::subscribe_stream"]
        Worker["stream.rs (singleton supervisor, backoff, coalescer)"]
        Bridge["Tauri Commands + Emitter"]
    end

    subgraph Webview["React UI"]
        App["App.tsx (fleet/canvas store)"]
        Inspector["TaskInspector.tsx"]
        Bar["TopFleetBar.tsx"]
    end

    Engine --> Storage
    Storage --> Hub
    Engine --> Hub
    Hub --> API
    API -->|SSE + Bearer token| Client
    Client --> Worker
    Worker -->|snapshot/resync REST| Client
    Worker -->|steadloop://events| Bridge
    Bridge --> App
    App --> Inspector
    App --> Bar
```

---

## 4. Part 1 Requirements — Real-Time SSE Pipeline (`steadloop-gui`)

### 4.1 Functional Requirements

#### `FR-SSE-1`: Complete Domain and Agent Event Coverage
`steadloopd` must publish every state-changing event through a single `EventHub`, regardless of whether the change originated from HTTP, CLI, MCP, or background runtime tasks. All direct `state.engine.storage.*` mutation calls in `crates/steadloop-api/src/lib.rs` (`handle_archive_task`, `handle_unarchive_task`, `handle_add_project`, `handle_remove_project`, `handle_set_project_run_command`) must route through `RuntimeEngine` so no mutation bypasses `EventHub`.

Required SSE event types:

| SSE `event:` Name | Payload Summary | Emission Trigger |
| :--- | :--- | :--- |
| `hello` | `{ epoch, current_seq, server_version, replay_count, requires_resync }` | Sent once immediately after stream subscription. |
| `agent_event` | Existing `AgentEvent` JSON (backward-compatible) | Session start, phase, deltas, messages, tool calls, usage, handoff, session finish. |
| `task_updated` | Full `TaskRecord` JSON | Task created, transitioned, worktree assigned, feedback appended, archived, unarchived, or auto-resumed. |
| `project_updated` | Full `ProjectRecord` JSON | Project added or `run_command` changed. |
| `project_removed` | `{ id, repo_path }` | Project deleted. |
| `provider_health_updated` | `Vec<ProviderHealthRecord>` | Provider health refresh, cooldown start/expiry transition, manual enable/disable. |
| `conflicts_updated` | `HashMap<String, TaskConflictInfo>` | Recomputed when a task enters/leaves `CHECKPOINTING`, `HANDOFF`, `REVIEW_REQUIRED`, `BLOCKED`, `COMPLETED`, `FAILED`, `CANCELLED`, is archived/unarchived, or debounced (`>= 2s`) after file-mutating tool completion. Never on `assistant_delta`. |
| `resync_required` | `{ epoch, current_seq, reason }` (`"epoch_changed" \| "buffer_evicted" \| "lagged"`) | Client requested an unknown epoch or evicted sequence, or fell behind the broadcast channel. |

#### `FR-SSE-2`: Zero Missed Transitions Protocol
1. **Epoch and Monotonic Cursor:** On startup, `EventHub` generates a random `epoch` (UUID v4) and initializes `next_seq = 1`. Every published event gets a strictly increasing `seq` (`u64`) and an SSE frame ID formatted as `id: <epoch>:<seq>`.
2. **Strict Commit-to-Emit Ordering:** For `task_updated` and `project_updated` mutations, `RuntimeEngine` assigns `seq` and enqueues the envelope into `EventHub` strictly in commit order using a dedicated serialization lock around the commit-and-emit step (or an equivalent monotonic `rev` column incremented inside the SQLite transaction). An older mutation must never overwrite a newer `TaskRecord` on the client.
3. **Bounded Replay Buffer:** `EventHub` keeps the last `N = 2048` envelopes (configurable via `sse_ring_buffer_size`) in a `VecDeque`.
4. **Subscribe-Before-Replay:** `handle_events_stream` subscribes to the broadcast channel **before** reading the replay buffer, deduplicates by `seq`, and sends events in strictly increasing `seq` order.
5. **Three Connect Cases:**
   - **Fresh connect (no `Last-Event-ID` or `?after_id=`):** Server sends `hello` with `requires_resync: true`. Client executes an atomic snapshot sync while buffering incoming events with `seq > snapshot_watermark`, then replays buffered events in order.
   - **Seamless reconnect (matching `epoch`, `last_seq` still in ring buffer or equal to `current_seq`):** Server sends `hello` with `requires_resync: false`, replays `(last_seq + 1)..=current_seq`, then streams live. No full snapshot fetch is required.
   - **Gap reconnect (different `epoch`, `last_seq > current_seq`, or `last_seq` evicted below oldest buffered `seq`):** Server sends `hello` followed by `resync_required` (`epoch_changed` or `buffer_evicted`). Client clears its cursor, takes a full snapshot sync with `watermark`, and applies only buffered live events with `seq > watermark`.
6. **Consistent Snapshot Watermark:** `GET /sync/snapshot` (new thin endpoint, or `stream_seq` added to existing reads) captures `stream_seq = event_hub.current_seq()` inside the same critical section right before reading `tasks`, `projects`, `providers`, `active_sessions`, and `conflicts` from storage/runtime. Any mutation committed after that read necessarily emits `seq > stream_seq`.
7. **No Silent Lag Drop:** On `RecvError::Lagged(skipped)`, the SSE handler must immediately emit `resync_required` (`reason: "lagged"`), advance its cursor to `current_seq`, and continue streaming. Never silently `continue`.

#### `FR-SSE-3`: Singleton Tauri Background SSE Listener
- Host SSE HTTP streaming and frame parsing in `crates/steadloop-api` via `ApiClient::subscribe_stream(last_event_id: Option<&str>)` (enabling `reqwest`'s `stream` feature and reusing `futures-util`, which `steadloop-api` already depends on).
- Add `crates/steadloop-gui/src-tauri/src/stream.rs`, spawned once in `tauri::Builder::default().setup(...)` and managed via `GuiState`.
- Keep the listener strictly singleton per desktop process. React StrictMode double-mounts, Vite HMR, and window reloads must not open extra daemon streams; instead, React calls `get_stream_snapshot` / `get_stream_status` on mount and subscribes to Tauri events with proper `unlisten` cleanup.
- Cancel the listener task cleanly on `RunEvent::Exit`.
- Add a `trigger_stream_resync` Tauri command so manual refresh (`Cmd/Ctrl+R` or reconnect click) forces an immediate SSE reconnect or snapshot reconciliation.
- Tauri emits typed events to the frontend using `AppHandle::emit` (supported by `core:default` in `crates/steadloop-gui/src-tauri/capabilities/default.json`; no new plugin capabilities required).

#### `FR-SSE-4`: Reconnect, Backoff, Keepalive, and HTTP Error Handling
- **Server Keepalive:** Configure Axum `Sse::keep_alive` explicitly with `KeepAlive::new().interval(Duration::from_secs(15)).text("keepalive")` so the interval is contractual, not an implicit library default.
- **Client Read-Idle Watchdog:** Reset a `45s` timer (`3x` keepalive) on every received SSE frame or comment line. If `45s` elapse with no bytes, treat the socket as half-open (for example, after laptop sleep/wake), abort it, and reconnect.
- **Exponential Backoff with Jitter:** Start at `250ms`, multiply by `2x`, cap at `15s`, apply multiplicative jitter in `[0.75, 1.25]`. Reset backoff to `250ms` only after a stream stays healthy for at least `5s` (prevents tight reset loops on flapping connections).
- **Auth Errors (`401 Unauthorized`):** Reload `auth.token` from `SteadloopConfig::ensure_auth_token()` once in case `steadloopd` rotated it, retry immediately once, then enter `polling_fallback` (`reason: "auth_failed"`) with a `30s` probe interval and surface a clear banner.
- **Legacy Daemon (`404 Not Found` / `405 Method Not Allowed`, missing `epoch` in `hello`, or `3s` `hello` handshake timeout):** Note that `v0.5.0`'s `GET /events/stream` returns `200 OK` with silent keepalives and no `hello` event. If HTTP `200 OK` yields no valid `hello { epoch, ... }` frame within `3s`, enter `polling_fallback` (`reason: "stream_unsupported"`) immediately with a non-blocking hint to restart/upgrade the daemon; re-probe SSE every `60s` or whenever daemon reconnect completes.
- **Connection Refused / Timeout / `5xx`:** Check `GET /health`. If `/health` fails, transition to `offline` while keeping backoff running. If `/health` succeeds, transition to `reconnecting` and promote to `polling_fallback` (`reason: "repeated_disconnects"`) once consecutive failures reach `2` or elapsed outage exceeds `2s`.

#### `FR-SSE-5`: Connection State Machine and Polling Fallback

```mermaid
stateDiagram-v2
    [*] --> connecting
    connecting --> live : "hello + replay/snapshot ok"
    connecting --> reconnecting : "transient error"
    connecting --> polling_fallback : "404/405 or 401 after reload"
    connecting --> offline : "/health unreachable"
    live --> reconnecting : "EOF / watchdog 45s / socket error"
    reconnecting --> live : "reconnect + replay/snapshot ok"
    reconnecting --> polling_fallback : ">= 2 failures or > 2s outage"
    reconnecting --> offline : "/health unreachable"
    polling_fallback --> live : "background SSE probe + snapshot ok"
    polling_fallback --> offline : "/health unreachable"
    offline --> connecting : "/health recovers"
```

Exposed state payload (`steadloop://stream-state` event and `get_stream_status` command):
- `mode`: `"connecting" | "live" | "reconnecting" | "polling_fallback" | "offline"`
- `attempt`: `u32`
- `reason`: `Option<"daemon_unreachable" | "stream_unsupported" | "auth_failed" | "repeated_disconnects" | "lagged" | "epoch_changed">`
- `epoch`: `Option<String>`
- `last_event_seq`: `u64`
- `last_frame_at`: `Option<String>` (RFC 3339)
- `last_sync_at`: `Option<String>` (RFC 3339)
- `next_retry_at`: `Option<String>` (RFC 3339)
- `last_error`: `Option<String>`

Fallback behavior:
- While `mode === "live"`, stop `App.tsx`'s `1.5s / 5s` `refreshAll` loop and `TaskInspector.tsx`'s `getTaskEvents` and `load` polling timers. Keep `refreshRepoSummaries` on a `30s` timer plus user-triggered refresh and task completion hooks (external Git state in the user's repo changes outside `steadloopd`).
- While `mode === "polling_fallback"` (or `reconnecting` past `2s`), run the existing `1.5s` active / `5s` idle poll automatically so UI freshness never degrades.
- The moment SSE returns to `live` and finishes snapshot/replay sync, cancel all fallback poll timers immediately.

#### `FR-SSE-6`: Coalescing, `TaskInspector`, and Timer Hygiene
- **IPC Burst Coalescing in `stream.rs`:**
  - Emit `task_updated`, `project_updated`, `project_removed`, `provider_health_updated`, `conflicts_updated`, `stream-state`, and `snapshot` immediately (`0ms` delay).
  - Buffer high-frequency `agent_event` deltas (especially `assistant_delta` and `raw_line`) and flush as a single `steadloop://agent-events` batch every `50ms` or when `50` events accumulate, whichever comes first.
- **`TaskInspector.tsx` Integration:**
  - Maintain a `Map<string, number>` (or per-task `useRef` cursor) tracking the highest seen `AgentEvent.seq` per task. **Fix the v0.5.0 bug** where changing `task.state` resets `cursor = 0` and re-fetches full task event history.
  - On drawer open (or `resync_required`), execute catch-up pagination via `get_task_events(id, after_seq = maxKnownSeq, limit = 500, wait_ms = 0)` until fewer than `500` events return, deduplicating by `ev.seq`.
  - While `live`, ingest subsequent `agent_event` items directly from the shared Tauri stream filtered by `task_id`, instead of running a dedicated long-poll loop.
  - Refresh `get_task_diff` on drawer open, on manual refresh, and debounced (`500ms`) on `tool_call_finished` or `task_updated` state change for the open task (retaining slow `6s` polling only in `polling_fallback`).
  - Keep `get_task_logs` polling only when the **Raw** view tab is open and active (or during `polling_fallback`).
- **Live Session Projection:** Maintain `activeSessions` in `App.tsx` incrementally from `agent_event` batches (matching `apply_event_to_snapshot` semantics, clearing on `session_finished` or non-running `task_updated`) and reconcile authoritatively from `GET /sync/snapshot`.
- **Cooldown Countdown Tick:** In `TopFleetBar.tsx`, run a lightweight `1s` local clock tick **only while at least one enabled provider has `cooldown_until > now`** so cooldown timers continue counting down smoothly with polling disabled.

#### `FR-SSE-7`: Backward Compatibility
- Keep `event: agent_event` emitting the exact serialized `AgentEvent` struct as its `data:` payload.
- New SSE event names (`hello`, `task_updated`, `project_updated`, `project_removed`, `provider_health_updated`, `conflicts_updated`, `resync_required`) and the `id: <epoch>:<seq>` field are strictly additive per the W3C SSE spec.
- Existing `GET /tasks`, `GET /projects`, `GET /status`, `GET /sessions/active`, and `GET /tasks/conflicts` endpoints remain unchanged.

#### `FR-SSE-8`: Connection Mode Indicator
Update the daemon status pill in `TopFleetBar.tsx` to reflect real transport mode:
- `Live` (green dot) when `mode === "live"`
- `Polling` (amber dot) when `mode === "polling_fallback"`
- `Reconnecting` (pulsing amber dot) when `mode === "reconnecting"` or `"connecting"`
- `Offline` (red/amber dot) when `mode === "offline"`
- Clicking the pill triggers `connectDaemon` (if offline) or `trigger_stream_resync` (if live/polling).
- Tooltip displays mode, epoch short ID, last sync timestamp, fallback reason, and next retry timer if applicable.

### 4.2 Wire Protocol & Key Types

#### SSE Frame Examples
```text
id: 7d2f9b10-...:0
event: hello
data: {"epoch":"7d2f9b10-...","current_seq":42,"server_version":"0.6.0","replay_count":0,"requires_resync":true}

id: 7d2f9b10-...:43
event: task_updated
data: {"id":"...","state":"RUNNING",...}

id: 7d2f9b10-...:44
event: agent_event
data: {"seq":12,"task_id":"...",...}

id: 7d2f9b10-...:45
event: resync_required
data: {"epoch":"7d2f9b10-...","current_seq":45,"reason":"lagged"}

: keepalive
```

#### Core Rust Types (Sketch)
```rust
// crates/steadloop-core/src/models.rs (new types)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamEnvelope {
    pub epoch: String,
    pub seq: u64,
    pub payload: StreamPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum StreamPayload {
    AgentEvent(AgentEvent),
    TaskUpdated(TaskRecord),
    ProjectUpdated(ProjectRecord),
    ProjectRemoved { id: String, repo_path: PathBuf },
    ProviderHealthUpdated(Vec<ProviderHealthRecord>),
    ConflictsUpdated(HashMap<String, TaskConflictInfo>), // move TaskConflictInfo to steadloop-core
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
```

#### Tauri Event Channels
- `steadloop://stream-state` → `StreamStateSnapshot`
- `steadloop://snapshot` → `SyncSnapshot`
- `steadloop://task-updated` → `TaskRecord`
- `steadloop://project-updated` → `ProjectRecord`
- `steadloop://project-removed` → `{ id: string; repo_path: string }`
- `steadloop://provider-health` → `ProviderHealthRecord[]`
- `steadloop://conflicts-updated` → `Record<string, TaskConflictInfo>`
- `steadloop://agent-events` → `AgentEvent[]` (batched per `50ms` / `50` items)
- `steadloop://resync-required` → `{ epoch: string; current_seq: number; reason: string }`

---

## 5. Part 2 — Next High-Value Continuity Features (Proposal & Scoping)

Each candidate feature was evaluated against Steadloop's core mission (*"Agents change. Work continues."*), verified `v0.5.0` code gaps, leverage with the new SSE pipeline, and scope discipline:

| Priority | Feature | Mission Fit | Verified v0.5.0 Gap | Target |
| :--- | :--- | :--- | :--- | :--- |
| **P0** | **F2.1: Autonomous Cooldown Recovery & Durable Scheduler Loop** | Directly fulfills Scenario 4 (`docs/PRODUCT.md`) and `docs/EXECUTION-LIFECYCLE.md` §6. | `handle_daemon` never dispatches recovered `HANDOFF` tasks after `reconcile_on_startup()`; expired cooldowns never wake `BLOCKED` tasks; `dispatch_ready_dependents` only runs inside `handle_approve_task`. | **Commit: v0.6.0** |
| **P0** | **F2.2: Real Mid-Flight Cancellation, Pause & Checkpoint, and Manual "Hand Off Now"** | Turns *"Agents change. Work continues."* into a first-class user control, not only a failure fallback. | `execute_loop` drops `_cancel_tx`; cancelling leaves the CLI process running. `run_command_with_cancel` calls `child.kill()` without process-group cleanup or `SIGTERM` grace. No manual pause or provider switch exists. | **Commit: v0.6.0** |
| **P1** | **F2.3: Guided Worktree Integration & Cleanup (No Auto-Merge)** | Closes the loop from isolated worktree back to the base branch safely. | `Approve & Complete` only marks SQLite `COMPLETED`, leaving edits in `.steadloop/worktrees/<task-id>` with no conflict preview, merge helper, or cleanup command. | **Scoped: v0.6.1** |
| **P1** | **F2.5: Opt-In Native Desktop Attention Notifications** | Reduces time-to-triage when the canvas is backgrounded. | No OS notification when a task enters `REVIEW_REQUIRED`, human-gated `BLOCKED`, or `FAILED`. | **Commit: v0.6.0** |
| **P2** | **F2.4: Structured Checkpoint Verification Ledger** | Improves handoff prompt fidelity between providers. | `completed_summary` and `remaining_work` in `Checkpoint` are static strings. | **Deferred: v0.7+** |

### 5.1 `F2.1` — Autonomous Cooldown Recovery & Durable Scheduler Loop (v0.6.0, P0)

#### Problem
In `v0.5.0`, when a daemon crashes mid-task and restarts, `reconcile_on_startup()` moves orphaned tasks to `HANDOFF` and stops there. When all providers hit rate limits, tasks move to `BLOCKED` and sit idle forever even after `cooldown_until` passes.

#### Requirements
1. **Typed `BlockedReason` and Sticky Auth/Billing States (`FR-SCHED-1`):**
   Add `#[serde(default)] pub blocked_reason: Option<BlockedReason>` to `TaskRecord` and nullable column `blocked_reason TEXT` to `tasks`:
   - **Auto-resumable (shown in `Waiting (K)`):**
     - `CooldownWaiting` — wake when the earliest future `cooldown_until <= now` and a health check confirms routability.
     - `NoAvailableProvider` — transient unavailability (for example, `DEGRADED` exclusion or provider temporarily transitioning); wakes on `provider_health_updated` when any enabled, installed provider becomes routable (never blind-loops while no provider is routable).
   - **Human-gated (shown in `Needs You` / `Triage (N)`, NEVER auto-resumed):**
     - `AuthRequired` — authentication expired or failed. **Critical v0.5.0 bug fix:** `ClaudeCodeAdapter::health()`, `AntigravityAdapter::health()`, and `CodexAdapter::health()` only run `which_exists` today, and `RuntimeEngine::refresh_provider_health()` overwrites `AuthRequired` and `BillingError` (`Unavailable`) back to `Available`. In `v0.6.0`, `refresh_provider_health()` must preserve sticky `AuthRequired` and `BillingError` (`Unavailable`), `consecutive_failures`, and `last_error` across sweeps until the user explicitly triggers a provider re-check/enable (`POST /providers/{id}/enable` or a new `POST /providers/{id}/reset-health`).
     - `NoInstalledProvider` — no enabled provider CLI binary is installed (or all providers are `manually_disabled` or `BillingError` / `Unavailable`).
     - `DependencyFailed` — upstream task ended `FAILED` or `CANCELLED`.
     - `MaxHandoffsReached` — task hit `config.max_handoffs` (or `max_cooldown_resumes`).
     - `MissingWorktree` — orphaned task lost its worktree directory.
     - `ManualPause` — user explicitly paused and checkpointed the task via `F2.2`.
   - **Precedence in `TaskRouter::select_provider`:** When `available` is empty, return a structured error variant carrying the exact `BlockedReason` (computed over non-excluded, non-`manually_disabled` providers first):
     1. If any enabled, installed provider is `RateLimited` with a future `cooldown_until` → `CooldownWaiting` (with earliest `cooldown_until`).
     2. Else if any enabled, installed provider is `AuthRequired` → `AuthRequired` (human-gated until user resets/re-enables after re-authenticating).
     3. Else → `NoInstalledProvider` (when all providers are disabled, uninstalled, or `Unavailable`) or `NoAvailableProvider` (when otherwise temporarily excluded during a single attempt).
   Clear `blocked_reason` automatically whenever a task leaves `BLOCKED`. For legacy rows where `blocked_reason IS NULL` and `state = BLOCKED`, treat them as human-gated (safe default, no surprise retries on upgrade).

2. **Durable Scheduler Task (`FR-SCHED-2`):**
   Run a singleton `SchedulerLoop` background Tokio task started in `steadloopd` (`daemon run`). It wakes via `tokio::sync::Notify` plus a dynamic sleep to the nearest `cooldown_until` (clamped by `scheduler_sweep_secs = 30`). Wake triggers:
   - Immediately after `reconcile_on_startup()` completes on boot.
   - When `cooldown_until` expires (triggers `refresh_provider_health()` before dispatching).
   - When `provider_health_updated` moves any provider to routable (for example, manual re-enable or successful re-auth check).
   - When any task transitions to `COMPLETED` (dispatches ready DAG dependents).
   - When a task is submitted, resumed, or enters `HANDOFF`.
   - Every `30s` safety sweep.

3. **Dispatch Policy and Concurrency Control (`FR-SCHED-3`):**
   - Scan eligible tasks in deterministic FIFO order (`created_at ASC`): `HANDOFF`, `PENDING` whose `check_dependencies` is `Ready`, and `BLOCKED` whose `blocked_reason` is auto-resumable (only when at least one enabled provider is routable now).
   - Enforce a shared `tokio::sync::Semaphore` sized by `config.max_concurrent_tasks` (default `4`, minimum `1`).
   - Rely on `Storage::acquire_lease` to guarantee at most one active execution lease per task, even if a manual HTTP call races the scheduler sweep.
   - Transition auto-resumed `BLOCKED` tasks back to `PENDING` (clearing `blocked_reason` and recording an audit event `task_auto_resumed`) and emit `task_updated` over `EventHub`.
   - **Retry-Storm Guard & `handoff_count` Semantics:**
     - Parsing provider-specific `Retry-After` headers is **out of scope** for `v0.6.0`; rate-limit cooldowns continue using `config.rate_limit_cooldown_secs` (with a `30s` floor if unset).
     - Automatic **cooldown-wait bounces** increment a separate nullable/default-0 column `cooldown_retry_count` (bounded by `config.max_cooldown_resumes = 12`) instead of exhausting `max_handoffs` across normal subscription rate-limit waves. Reset `cooldown_retry_count` when a task makes worktree progress (`changed_files` increases) or completes an attempt cleanly.
     - **Manual `resume_task` and manual `handoff_task` (`F2.2`):** Explicitly bypass the `max_handoffs` gate for the requested run (resetting `cooldown_retry_count = 0`, and leaving `handoff_count` intact for audit history without blocking the user's explicit override).

4. **GUI & Status Surfacing (`FR-SCHED-4`):**
   - `TaskNode` and `TaskInspector` display a distinct badge for `blocked_reason`:
     - Auto-resumable (`CooldownWaiting`, `NoAvailableProvider`): `"Waiting for cooldown"` / `"Waiting for provider"` with live countdown (reusing `TopFleetBar`'s shared tick).
     - Human-gated (`AuthRequired`, `NoInstalledProvider`, `ManualPause`, `MaxHandoffsReached`, `DependencyFailed`, `MissingWorktree`, or legacy `NULL`): explicit label (`"Auth required"`, `"No provider"`, `"Paused"`, `"Max handoffs"`, `"Upstream failed"`, `"Missing worktree"`) with a primary action button (`Resume`, `Inspect Providers`, or `Inspect`).
   - `TopFleetBar` keeps all human-gated `BLOCKED` tasks (including `AuthRequired` and `NoInstalledProvider`) in `Needs You` (`Triage (N)`), and shows a subtle muted secondary chip `Waiting (K)` strictly for `CooldownWaiting` and `NoAvailableProvider` tasks that can self-heal without manual provider changes.

5. **Graceful Daemon Shutdown (`FR-SCHED-5` — Two-Phase Bounded Drain → Checkpoint & Preempt):**
   Modeled on Temporal's `graceful_shutdown_period` / `WorkerStopTimeout` and `launchd`'s `20s` `ExitTimeOut`, shutdown balances clean completion of short runs with fast, predictable exit for long runs:
   - Wire `axum::serve(...).with_graceful_shutdown(...)` to `SIGINT` / `SIGTERM`.
   - **Phase 1 — Bounded Drain (`config.shutdown_drain_secs`, default `15s`):** On the first `SIGINT` / `SIGTERM`, stop `SchedulerLoop` from dispatching new tasks, emit a `daemon_shutting_down` notice on `EventHub`, and allow currently `RUNNING` provider subprocesses up to `shutdown_drain_secs` (`15s`) to finish cleanly. Exit immediately once all active runs settle.
   - **Phase 2 — Preempt & Checkpoint (`config.cancel_grace_secs`, default `3s`):** If any run is still active when `shutdown_drain_secs` expires — or immediately upon a second `SIGINT` / `SIGTERM` or `steadloop daemon stop --now` — send process-group `SIGTERM` → wait `cancel_grace_secs` (`3s`) → `SIGKILL` to all remaining `active_runs`, checkpoint intact partial worktrees to `HANDOFF` (without penalizing provider health or incrementing `handoff_count`), record interrupted executions as `ExecutionStatus::Failed` (`"daemon shutting down"`), and remove `steadloopd.pid` only right before process exit.
   - **Stop & GUI Upgrade Wait:** Keep GUI auto-upgrade's existing `active_tasks > 0` defer guard in `crates/steadloop-gui/src-tauri/src/daemon.rs`, add `--now` to `steadloop daemon stop` to skip Phase 1, and update `DaemonAction::Stop` (`crates/steadloop-cli/src/main.rs`) and `daemon.rs` to poll PID exit up to `shutdown_drain_secs + cancel_grace_secs + 5s` (replacing the current blind `300ms` sleep) before cleaning up PID files or starting a new daemon binary.

---

### 5.2 `F2.2` — Real Cancellation, Pause & Checkpoint, and Manual Provider Switch (v0.6.0, P0)

#### Problem
Today, `cancel_task` does not stop the running CLI process. Furthermore, developers have no control to gracefully pause a running task before closing their laptop or to manually move a stuck/slow task from `claude` to `agy` (or `codex`) while keeping all partial worktree changes.

#### Requirements
1. **Live Process Control Registry (`FR-CTRL-1`):**
   Replace the dropped `let (_cancel_tx, cancel_rx) = watch::channel(false);` in `RuntimeEngine::execute_loop` with:
   ```rust
   #[derive(Debug, Clone)]
   pub enum PreemptionIntent {
       Cancel,
       PauseAndCheckpoint,
       HandoffTo {
           target_provider: Option<ProviderId>,
           reason: String,
       },
   }

   struct ActiveRunControl {
       execution_id: ExecutionId,
       cancel_tx: watch::Sender<bool>,
       intent: Arc<Mutex<Option<PreemptionIntent>>>,
   }
   ```
   Stored on `RuntimeEngine` as `active_runs: Arc<RwLock<HashMap<TaskId, ActiveRunControl>>>`, inserted before `provider.execute(...)` and removed reliably in a drop guard / exit path of `execute_loop`.

2. **Safe Process-Group Termination (`FR-CTRL-2`):**
   Upgrade `run_command_with_cancel` in `crates/steadloop-providers/src/lib.rs`:
   - Wait on `cancel_rx.wait_for(|cancelled| *cancelled)` instead of `cancel_rx.changed()` so dropping the sender never fires a false cancellation.
   - On Unix, spawn the provider CLI in its own process group (`process_group(0)`).
   - On cancellation, send `SIGTERM` to the entire process group (`-pgid`), wait up to `config.cancel_grace_secs` (default `3s`) so active tools flush cleanly and release git locks, and then escalate to `SIGKILL` (`-pgid`) if still alive.
   - Reap stdout/stderr tasks cleanly before returning so `inspect_worktree` never races a still-writing subprocess.

3. **Intent-Aware Post-Stop Transitions (`FR-CTRL-3`):**
   When `provider.execute(...)` returns after preemption:
   - **`Cancel`:** Mark the `ExecutionRecord` as `ExecutionStatus::Cancelled`. Ensure task state is `CANCELLED` with `last_error = "cancelled by user"`. Do NOT write a handoff checkpoint or overwrite `CANCELLED` with `REVIEW_REQUIRED` even if the process exited `0` just before `SIGTERM` arrived.
   - **`PauseAndCheckpoint`:** Inspect the intact Git worktree (never discard edits), save a `Checkpoint` with `completed_summary = "Paused manually by user."` and `failure_kind = None`, transition `RUNNING -> CHECKPOINTING -> BLOCKED` with `blocked_reason = Some(BlockedReason::ManualPause)`, emit `HandoffTriggered` or `SessionFinished(Cancelled)` and `task_updated`. Do NOT penalize the provider's health or increment `consecutive_failures`.
   - **`HandoffTo { target_provider, reason }`:** Inspect the intact Git worktree, save a `Checkpoint` preserving the reason, transition `RUNNING -> CHECKPOINTING -> HANDOFF` (incrementing `handoff_count` for audit history, while bypassing the `max_handoffs` block check for this one manual override per `FR-SCHED-3`), emit `HandoffTriggered`, and pass a one-shot `preferred_provider_override: Option<ProviderId>` (while excluding the source provider if `target_provider` is `None` and another provider is routable). **Strict guard:** reject `target_provider` with `409 Conflict` if it is `manually_disabled` or not `is_routable_at(now)`, and never bypass `subscription_only` billing policy. Do NOT penalize the source provider's health for a manual switch.
   - **Pre-launch race:** If `cancel`, `pause`, or `handoff` arrives while a task is `PENDING` / `ASSIGNED` before the subprocess starts, apply the transition immediately in SQLite without spawning a provider CLI.

4. **API, CLI, and MCP Surface (`FR-CTRL-4`):**
   - `POST /tasks/{id}/pause` → returns updated `TaskRecord` (`200 OK` if `RUNNING`/`ASSIGNED`/`PENDING`, `409 Conflict` if terminal or `REVIEW_REQUIRED`).
   - `POST /tasks/{id}/handoff` with JSON `{ "target_provider": "antigravity" | null, "reason": "optional note" }` → returns `TaskRecord` (`202 Accepted` or `200 OK`; `409 Conflict` if not running/paused/blocked or if target provider is unavailable/disabled).
   - CLI: `steadloop tasks pause <id>` and `steadloop tasks handoff <id> [--to <provider>] [--reason <text>]`.
   - MCP (`steadloop-mcp`): Add `steadloop_pause_task` and `steadloop_handoff_task` tools (raising the tool count from `11` to `13`).
   - Tauri commands: `pause_task(id)` and `handoff_task(id, targetProvider, reason)`.

5. **GUI Controls (`FR-CTRL-5`):**
   - In `TaskInspector` header (when `RUNNING`): replace single `Stop` button with `Pause`, `Switch Provider…` (popover listing routable providers + optional reason note), and `Stop`.
   - On `TaskNode` footer (when `RUNNING`): compact quick-action icons for Pause and Switch Provider alongside Session Timeline.
   - When `BLOCKED` with `ManualPause`: show primary **`Resume`** and secondary **`Switch Provider…`**.

---

### 5.3 `F2.3` — Guided Worktree Integration & Cleanup (Scoped for `v0.6.1`, P1)

Kept out of `v0.6.0` to protect delivery focus, but finalized now so `v0.6.0` changes do not fight it:
- **`GET /tasks/{id}/integration-check`:** Mandatory read-only preflight reporting base branch name, commits ahead/behind, dirty status of the main repository, uncommitted file count in the task worktree, and whether a dry-run merge (`git merge-tree` or equivalent) has conflicts.
- **`POST /tasks/{id}/integrate`:** Explicit human-only endpoint supporting both local merges (`merge_ff_only`, `merge_no_ff`) and zero-mutation `export_patch`. Refuses local merge with `409 Conflict` if the main repo is dirty, task is not `REVIEW_REQUIRED` / `COMPLETED`, or dry-run conflicts exist. Automatically approves `REVIEW_REQUIRED -> COMPLETED` on clean integration only when the user opts in via UI checkbox.
- **`POST /tasks/{id}/worktree/cleanup`:** Removes `.steadloop/worktrees/<task-id>` (and optionally deletes branch `steadloop/<task-id>`) strictly for terminal tasks (`COMPLETED`, `FAILED`, `CANCELLED`).
- Never executes automatically when an agent finishes.

---

### 5.4 `F2.5` — Opt-In Native Desktop Attention Notifications (`v0.6.0`, P1)

- **Dependencies & Permissions:** Add `tauri-plugin-notification` (`v2`) to `crates/steadloop-gui/src-tauri/Cargo.toml`, register `.plugin(tauri_plugin_notification::init())` in `crates/steadloop-gui/src-tauri/src/lib.rs`, grant `"notification:default"` in `crates/steadloop-gui/src-tauri/capabilities/default.json`, and add `@tauri-apps/plugin-notification` to `crates/steadloop-gui/package.json`.
- **Trigger Rules (`FR-NOTIF-1`):** Driven directly by `steadloop://task-updated` transitions. Fire **only** on edge transitions (`previous.state !== next.state`) into:
  - `REVIEW_REQUIRED`
  - Human-gated `BLOCKED` (`AuthRequired`, `NoInstalledProvider`, `DependencyFailed`, `MaxHandoffsReached`, `MissingWorktree`, or legacy `NULL` — **not** `ManualPause` and **not** auto-resumable `CooldownWaiting` / `NoAvailableProvider`)
  - `FAILED`
  Never fire during initial `SyncSnapshot` hydration or reconnect resyncs.
- **Noise & Permission Guard (`FR-NOTIF-2`):** Strictly opt-in via a toggle in the GUI footer/settings (`localStorage` key `steadloop.notifications.enabled`, default `false`). Request OS permission via `requestPermission()` only when the user enables the toggle. Suppress notifications while the Steadloop window is focused (`!document.hidden && document.hasFocus()`).
- **Payload:** Concise title + body (`"Review Ready: <task.title>"`, `"Action Needed: <task.title> (<reason>)"`, `"Task Failed: <task.title>"`), never including raw prompts or secrets.

---

### 5.5 Deferred Backlog (`v0.7+`)
- **`F2.4` — Structured Checkpoint Verification Ledger:** Capture structured `last_test_results` and per-acceptance-criterion status inside `Checkpoint` so the receiving provider gets exact pass/fail state instead of a generic summary string. *(Implemented after v0.6; see `docs/EXECUTION-LIFECYCLE.md` §4.)*

---

## 6. Configuration, Security, Performance, and Observability

### 6.1 Additive Config Fields (`crates/steadloop-core/src/config.rs`)
All new fields use `#[serde(default = ...)]` for full backward compatibility with existing `config.toml` files:

| Field | Default | Purpose |
| :--- | :--- | :--- |
| `max_concurrent_tasks` | `4` | Upper bound on parallel tasks dispatched by `SchedulerLoop`. |
| `max_cooldown_resumes` | `12` | Upper bound on automatic cooldown-wait resumptions before blocking for human review. |
| `scheduler_sweep_secs` | `30` | Maximum sleep interval between durable scheduler sweeps. |
| `sse_ring_buffer_size` | `2048` | Bounded in-memory event replay window in `EventHub`. |
| `sse_keepalive_secs` | `15` | SSE keepalive comment interval sent by `steadloopd`. |
| `shutdown_drain_secs` | `15` | Bounded Phase 1 drain window on `SIGINT` / `SIGTERM` before preempting active runs. |
| `cancel_grace_secs` | `3` | Delay between process-group `SIGTERM` and `SIGKILL` on preemption and shutdown. |

### 6.2 Security & Safety Invariants
- Bearer token remains confined to Rust (`steadloop-api::ApiClient`); never emitted to the webview or logged.
- `401` token reload reads only `config.auth_token_path` inside `STEADLOOP_HOME`.
- Manual `handoff` honors `billing.mode = "subscription_only"`, `allow_api_fallback = false`, and `manually_disabled`.
- Recursion guard (`STEADLOOP_DELEGATION_DEPTH`) remains unchanged.
- All OS process termination targets only the process group ID of the child spawned by `steadloopd` for that `ExecutionId`.

### 6.3 Performance Targets
- **State-transition latency:** `task_updated` appears in `steadloop-gui` in `< 100ms` p95 on loopback when `mode === "live"`.
- **Idle overhead:** Zero REST polling requests per minute for tasks/projects/sessions/events while `mode === "live"` (only 1 SSE keepalive comment every `15s` and `30s` local `repo_summary` refresh).
- **IPC budget:** Max ~20 `steadloop://agent-events` emits/sec under heavy multi-agent streaming (`50ms` coalescing window).
- **Memory bound:** `EventHub` retains at most `2048` envelopes (with existing `MAX_EVENT_FIELD_BYTES = 16_384` sanitization).
- **Git worktree overhead:** Zero `git status` calls triggered by `assistant_delta` events.

### 6.4 Observability & Diagnostics
- Structured `tracing` logs for: SSE connect/disconnect/replay/resync (with `epoch`, `last_seq`, `reason`), scheduler auto-resumes (with `task_id`, `blocked_reason`), and preemption lifecycle (`Cancel` / `PauseAndCheckpoint` / `HandoffTo`, `SIGTERM` vs `SIGKILL`, duration to exit).
- Existing `audit_logs` table records `task_auto_resumed`, `task_paused`, and `task_manual_handoff`.
- Expose `stream_mode`, `sse_epoch`, `sse_seq`, and `active_run_count` in `GET /status` (optional additive fields) for `steadloop doctor` diagnostics.

---

## 7. Verification Strategy & Acceptance Criteria

### Part 1 — Real-Time SSE Pipeline
- [ ] **Full event coverage:** Creating, transitioning, approving, cancelling, archiving, unarchiving a task, adding/removing a project, changing `run_command`, and toggling a provider immediately push updates to `steadloop-gui` over SSE with zero polling active.
- [ ] **Zero missed transitions on reconnect:** Interrupting SSE briefly (while mutations remain within the 2048-event ring buffer) replays every missed event in order with no snapshot needed and no duplicate/stale overwrite.
- [ ] **Eviction, lag, and epoch recovery:** Overflowing the broadcast channel triggers `resync_required` (`lagged`); requesting an old cursor triggers `buffer_evicted`; restarting `steadloopd` triggers `epoch_changed`. In all three cases, the GUI converges to exact SQLite state without manual reload.
- [ ] **Backoff and watchdog:** Killing a socket without FIN triggers reconnect after `45s` idle watchdog; repeated failures back off exponentially (`250ms` to `15s` with jitter) and do not reset until healthy for `5s`.
- [ ] **Legacy daemon & polling fallback:** Connecting to a daemon returning `404` on `/events/stream` (or `2+` stream errors) activates `polling_fallback` automatically, shows `Polling` in `TopFleetBar`, probes SSE in the background, and cancels fallback timers once SSE recovers.
- [ ] **Token isolation & single stream:** No bearer token appears in webview IPC payloads or `localStorage`; StrictMode/HMR/window reload never opens duplicate daemon SSE connections.
- [ ] **Inspector correctness:** Opening `TaskInspector` on a running task catches up prior events once, consumes live batched events, never resets `cursor = 0` on `task.state` change, and refreshes diff on `tool_call_finished` (debounced) rather than polling every `2s`.
- [ ] **Cooldown tick:** Provider cooldown countdowns tick down every `1s` in `TopFleetBar` while `mode === "live"`.

### Part 2 — Continuity Features (`F2.1` & `F2.2`)
- [ ] **Startup recovery auto-dispatch:** Killing `steadloopd` mid-task and restarting recovers the orphaned task to `HANDOFF`, and `SchedulerLoop` automatically dispatches it to an available provider without human intervention.
- [ ] **Cooldown auto-resume:** Using `MockProvider`, when all providers hit `RATE_LIMITED` with a short `cooldown_until`, tasks move to `BLOCKED` (`blocked_reason = CooldownWaiting`), remain preserved, show `Waiting` (not `Needs You`) in `TopFleetBar`, and automatically resume once cooldown expires and health passes.
- [ ] **Human-gated blocks never auto-retry:** Tasks blocked with `AuthRequired`, `NoInstalledProvider`, `DependencyFailed`, `MaxHandoffsReached`, `MissingWorktree`, `ManualPause`, or legacy `NULL` are never auto-dispatched by `SchedulerLoop`, and `refresh_provider_health()` preserves sticky `AuthRequired` / `BillingError` states until explicit user reset/enable.
- [ ] **Cooldown bounce cap & manual override:** Repeated rate-limit cooldown waves increment `cooldown_retry_count` (bounded by `max_cooldown_resumes`) rather than exhausting `max_handoffs`; manual `resume_task` and `handoff_task` execute even when `handoff_count >= max_handoffs`.
- [ ] **Graceful shutdown & upgrade wait:** Sending `SIGTERM` to `steadloopd` drains fast-finishing runs cleanly within `shutdown_drain_secs` (`15s`); runs still active after `shutdown_drain_secs` (or on `daemon stop --now` / second signal) are stopped via process-group `SIGTERM`/`SIGKILL`, checkpointed to `HANDOFF`, and `steadloopd.pid` is removed after exit. `daemon stop` and GUI auto-upgrade wait for PID exit before launching the replacement daemon.
- [ ] **Opt-in desktop notifications (`F2.5`):** Disabled by default (`steadloop.notifications.enabled = false`); when enabled and unfocused, fires only on edge transitions into `REVIEW_REQUIRED`, human-gated `BLOCKED`, or `FAILED`, and stays silent during `SyncSnapshot` hydration, `CooldownWaiting`, and `ManualPause`.
- [ ] **Single-lease race safety:** Concurrent scheduler ticks and manual `resume_task` calls cannot execute the same task twice simultaneously.
- [ ] **Real process cancellation:** Calling `POST /tasks/{id}/cancel` sends `SIGTERM` to the spawned CLI process group (escalating to `SIGKILL` after `cancel_grace_secs`), stops subprocess output/edits, marks `ExecutionStatus::Cancelled`, and never transitions to `REVIEW_REQUIRED`.
- [ ] **Pause & Checkpoint:** Calling `POST /tasks/{id}/pause` saves partial worktree changes into a `Checkpoint`, transitions to `BLOCKED` (`ManualPause`) without degrading provider health, and resuming continues from that checkpoint.
- [ ] **Manual provider switch:** Calling `POST /tasks/{id}/handoff` with a valid routable `target_provider` preserves the partial diff in a checkpoint and restarts execution on the requested provider without degrading the previous provider's health. Disabled, rate-limited, or unauthenticated targets return `409 Conflict`.
- [ ] **Cross-suite pass:** `cargo test --workspace` and `npm --prefix crates/steadloop-gui run build` pass cleanly.

---

## 8. Phased Delivery Order (Verifiable Units)

Each slice ships independently with tests before starting the next:

1. **Slice 1 — `EventHub` & `GET /events/stream` Upgrade (`steadloop-core`, `steadloop-storage`, `steadloop-runtime`, `steadloop-api`):** Add `StreamEnvelope`, `SyncSnapshot`, `EventHub` with ring buffer and `Last-Event-ID` replay, `GET /sync/snapshot`, route all API mutations through `RuntimeEngine`, emit `resync_required` on lag/eviction/epoch change, and add `ApiClient::subscribe_stream`.
2. **Slice 2 — Tauri Background SSE Listener (`steadloop-gui/src-tauri`):** Add `stream.rs` with singleton lifecycle, backoff/jitter, `45s` watchdog, `401`/`404` handling, `50ms` `agent_event` coalescing, `polling_fallback` state machine, and Tauri commands (`get_stream_status`, `trigger_stream_resync`).
3. **Slice 3 — React SSE Integration & Notifications (`steadloop-gui/src`, `F2.5`):** Wire `App.tsx`, `TopFleetBar.tsx` (transport pill + `1s` cooldown tick), `TaskInspector.tsx` (catch-up pagination, cursor-reset bug fix, debounced diff refresh), and opt-in `tauri-plugin-notification` edge alerts; disable daemon state polling when `mode === "live"`.
4. **Slice 4 — `BlockedReason`, Durable `SchedulerLoop`, & Bounded Drain Shutdown (`F2.1`):** Add SQLite column/enum, background wakeup scheduler in `steadloopd`, two-phase bounded drain → checkpoint & preempt shutdown (`--now` flag + PID-exit wait), and `Waiting` vs `Needs You` UI badges.
5. **Slice 5 — Real Cancellation, Pause & Checkpoint, and Manual Handoff (`F2.2`):** Wire `active_runs` registry, Unix process-group `SIGTERM`/`SIGKILL` grace in `steadloop-providers`, `/pause` and `/handoff` API + CLI + MCP tools + GUI controls.
6. **Slice 6 (`v0.6.1`) — Guided Worktree Integration & Cleanup (`F2.3`):** Add `integration-check`, human-triggered `integrate` (`merge_ff_only`, `merge_no_ff`, `export_patch`), and terminal-only `worktree/cleanup`.

---

## 9. Finalized Milestone Decisions

1. **Combined `v0.6.0` Scope:** Ship Part 1 (Real-Time SSE Pipeline) together with `F2.1` (Autonomous Cooldown Recovery & Durable Scheduler Loop), `F2.2` (Real Cancellation, Pause & Checkpoint, Manual Switch), and `F2.5` (Opt-In Native Desktop Attention Notifications).
2. **Legacy `BLOCKED` Rows on Upgrade (`blocked_reason = NULL`):** Keep them human-gated rather than inferring from `last_error` text. This guarantees zero surprise retries on upgrade for tasks a user previously left blocked, while all new `v0.6.0` blocks carry an explicit `BlockedReason`.
3. **Sticky `AuthRequired` & `BillingError` in `v0.6.0`:** Keep `AuthRequired` and `BillingError` sticky across `refresh_provider_health()` and human-gated in `SchedulerLoop` (cleared via `POST /providers/{id}/enable` or `POST /providers/{id}/reset-health`). Because current provider `health()` adapters only run `which_exists`, this eliminates infinite retry loops without adding quota-consuming or fragile CLI auth probes in `v0.6.0`.
4. **Two-Phase Bounded Drain → Checkpoint & Preempt Shutdown:** On `SIGINT` / `SIGTERM`, stop new dispatches and drain active runs up to `shutdown_drain_secs` (`15s`), then preempt remaining runs (`SIGTERM` → `cancel_grace_secs` `3s` → `SIGKILL`) and checkpoint intact worktrees to `HANDOFF` (with `daemon stop --now` to skip draining). This avoids cutting off tasks seconds from completion while bounding `launchd`/CLI stop latency well below `execution_timeout_secs` (`900s`).
5. **`F2.3` (`v0.6.1`) Guided Worktree Integration:** Support both local merges (`merge_ff_only`, `merge_no_ff`) and zero-mutation `export_patch` behind a mandatory read-only `integration-check` preflight, refusing with `409 Conflict` if the base repo is dirty or conflicts exist.
6. **Opt-In Desktop Notifications (`F2.5`) in `v0.6.0`:** Include `tauri-plugin-notification` in `v0.6.0` (disabled by default, unfocused edge transitions only).
7. **Core Architectural Calls:** Single-daemon `EventHub` with `2048`-event `epoch:seq` ring buffer; full-record `task_updated`/`project_updated` payloads; separate `cooldown_retry_count` (`max_cooldown_resumes = 12`) + manual bypass of `max_handoffs`; `Waiting (K)` separated from `Triage (N)`; and `F2.4` deferred to `v0.7+`.
