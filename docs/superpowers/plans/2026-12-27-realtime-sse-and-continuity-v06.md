# Steadloop v0.6.0 — Real-Time SSE Pipeline & Core Continuity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver `v0.6.0`: a lossless, resilient real-time SSE pipeline from `steadloopd` through a singleton Tauri background worker to `steadloop-gui` (with polling fallback), paired with autonomous cooldown/startup recovery (`F2.1`), real process-group cancellation/pause/manual handoff (`F2.2`), and opt-in native desktop attention notifications (`F2.5`).

**Architecture:** `steadloopd` routes all domain mutations and agent events through a single `EventHub` (`epoch:seq` cursor + 2048-item replay ring buffer + `broadcast::channel(1024)`) and runs a durable `SchedulerLoop` with two-phase bounded drain shutdown. `steadloop-api::ApiClient` owns the authenticated SSE stream parser so `steadloop-gui/src-tauri/src/stream.rs` remains a thin singleton supervisor emitting coalesced Tauri events to React.

**Tech Stack:** Rust 2024 workspace (`axum 0.8`, `tokio 1`, `reqwest 0.12` + `stream`, `rusqlite 0.32`, `libc 0.2`), Tauri v2 (`tauri-plugin-notification`), React 18 + TypeScript 5.7 (`@xyflow/react`, `@tauri-apps/plugin-notification`).

**Spec:** [2026-12-27-realtime-sse-and-continuity-v06-requirements.md](file:///Users/aozora/steadloop/docs/superpowers/specs/2026-12-27-realtime-sse-and-continuity-v06-requirements.md)

## Global Constraints

- `Authorization: Bearer <token>` stays in Rust (`steadloop-api::ApiClient`); never expose it to the webview or `localStorage`.
- Subscription-only billing guard (`billing.mode = "subscription_only"`, `allow_api_fallback = false`) and no auto-merge remain strictly enforced, including on manual `handoff_task`.
- Backward compatibility: `event: agent_event` emits the exact `AgentEvent` JSON payload; existing `config.toml` files deserialize cleanly via `#[serde(default = ...)]`; legacy `BLOCKED` rows (`blocked_reason = NULL`) stay human-gated.
- Exact config defaults: `max_concurrent_tasks = 4`, `max_cooldown_resumes = 12`, `scheduler_sweep_secs = 30`, `sse_ring_buffer_size = 2048`, `sse_keepalive_secs = 15`, `shutdown_drain_secs = 15`, `cancel_grace_secs = 3`.
- Exact SSE client timings: backoff `250ms` base, `2x` multiplier, `15s` cap, `[0.75, 1.25]` jitter, `5s` healthy reset; `45s` read-idle watchdog; `3s` `hello` handshake timeout for legacy `v0.5.0` daemons; `polling_fallback` promotion after `>= 2` consecutive failures or `> 2s` outage; `50ms` or `50`-event `agent_event` coalescing window; `30s`–`60s` background SSE probe in `polling_fallback`.
- Opt-in desktop notifications (`steadloop.notifications.enabled`, default `false`), suppressed when focused, firing only on edge transitions into `REVIEW_REQUIRED`, human-gated `BLOCKED` (excluding `ManualPause`), or `FAILED`.

## Review Focus

1. **Cancel vs exit-0 race:** `POST /tasks/{id}/cancel` arrives just as the provider CLI exits `0` — task must remain `CANCELLED` with `ExecutionStatus::Cancelled`, never `REVIEW_REQUIRED` (pinned in Task 6).
2. **Legacy `v0.5.0` silent `200 OK` SSE:** Daemon returns `200 OK` with keepalives and no `hello` frame — `3s` `hello` timeout must transition to `polling_fallback` (`stream_unsupported`) (pinned in Task 8).
3. **Lag/eviction while `TaskInspector` is open:** Burst deltas overflow `broadcast::channel` — `resync_required` (`lagged`) triggers catch-up without resetting `cursor = 0` or duplicating events (pinned in Tasks 5 & 9).
4. **Mixed provider health across sweeps:** `RateLimited` + sticky `AuthRequired` + `manually_disabled` across `refresh_provider_health()` — sticky `AuthRequired`/`BillingError` preserved, router returns `CooldownWaiting` precedence, scheduler wakes only at cooldown expiry (pinned in Tasks 3, 4 & 7).
5. **Interrupted Phase 1 drain:** Second `SIGINT`/`SIGTERM` or `steadloop daemon stop --now` during `15s` drain — cuts drain short immediately, kills process group (`SIGTERM` → `3s` → `SIGKILL`), checkpoints intact worktree to `HANDOFF`, removes `steadloopd.pid` right before exit (pinned in Task 7).

---

## File Structure

- `Cargo.toml` — enable `"stream"` on workspace `reqwest`.
- `crates/steadloop-core/src/models.rs`, `error.rs`, `config.rs` — `BlockedReason`, `TaskConflictInfo`, SSE stream/snapshot types, `NoRoutableProvider`, 7 additive `SteadloopConfig` fields.
- `crates/steadloop-storage/src/lib.rs` — `blocked_reason` and `cooldown_retry_count` columns, auto-clear on leaving `BLOCKED`, scheduler query helpers.
- `crates/steadloop-router/src/lib.rs` — `select_provider_with_override` with `BlockedReason` precedence.
- `crates/steadloop-providers/Cargo.toml`, `src/lib.rs` — `libc` (Unix), `cancel_rx.wait_for(|v| *v)`, `process_group(0)`, `SIGTERM` → `cancel_grace_secs` → `SIGKILL`.
- `crates/steadloop-runtime/src/event_hub.rs` (new), `scheduler.rs` (new), `src/lib.rs` — `EventHub`, `SchedulerLoop`, `active_runs` registry, sticky health fix, mutation wrappers, `pause_task`, `handoff_task`, bounded drain shutdown.
- `crates/steadloop-api/src/sse_client.rs` (new), `src/lib.rs` — `/sync/snapshot`, `/providers/{id}/reset-health`, `/tasks/{id}/pause`, `/tasks/{id}/handoff`, upgraded `/events/stream`, `ApiClient::subscribe_stream` & control methods.
- `crates/steadloop-cli/src/main.rs` — `daemon stop --now` + PID-exit wait, two-phase `daemon run` shutdown, `tasks pause`, `tasks handoff`, `providers reset-health`.
- `crates/steadloop-mcp/src/lib.rs` — `steadloop_pause_task`, `steadloop_handoff_task`.
- `crates/steadloop-gui/src-tauri/Cargo.toml`, `capabilities/default.json`, `src/daemon.rs`, `src/stream.rs` (new), `src/lib.rs` — singleton SSE supervisor, `tauri-plugin-notification`, PID-exit upgrade wait, Tauri commands.
- `crates/steadloop-gui/package.json`, `src/types/steadloop.ts`, `src/api/client.ts`, `src/hooks/useSteadloopStream.ts` (new), `src/utils/notifications.ts` (new), `src/App.tsx`, `src/components/canvas/TopFleetBar.tsx`, `src/components/TaskInspector.tsx`, `src/components/canvas/TaskNode.tsx`, `src/components/ProvidersModal.tsx`, `src/components/Sidebar.tsx`.

---

### Task 1: Core Models, Error Variants, and Config Defaults (`steadloop-core`)

**Files:**
- Modify: `crates/steadloop-core/src/models.rs`
- Modify: `crates/steadloop-core/src/error.rs`
- Modify: `crates/steadloop-core/src/config.rs`

**Interfaces:**
- Produces:
  - `BlockedReason` (`CooldownWaiting`, `NoAvailableProvider`, `AuthRequired`, `NoInstalledProvider`, `DependencyFailed`, `MaxHandoffsReached`, `MissingWorktree`, `ManualPause`) with `pub fn is_auto_resumable(&self) -> bool`
  - `TaskRecord::{blocked_reason: Option<BlockedReason>, cooldown_retry_count: u32}`
  - `TaskConflictInfo`, `StreamEnvelope`, `StreamPayload`, `StreamHello`, `ResyncReason`, `ResyncRequired`, `SyncSnapshot`, `StreamMode`, `StreamStateSnapshot`
  - `SteadloopError::NoRoutableProvider { reason: BlockedReason, message: String }`
  - `SteadloopConfig::{max_concurrent_tasks, max_cooldown_resumes, scheduler_sweep_secs, sse_ring_buffer_size, sse_keepalive_secs, shutdown_drain_secs, cancel_grace_secs}`

- [ ] **Step 1: Write failing tests in `crates/steadloop-core/src/models.rs` and `crates/steadloop-core/src/config.rs`**

```rust
// models.rs tests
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
    ] {
        assert!(!r.is_auto_resumable());
    }
}

#[test]
fn stream_payload_round_trips_agent_event_and_task_updated() {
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

// config.rs test
#[test]
fn legacy_config_toml_deserializes_with_v06_defaults() {
    let raw = r#"
        home_dir = "/tmp/sl"
        db_path = "/tmp/sl/steadloop.db"
        api_bind = "127.0.0.1:47821"
        auth_token_path = "/tmp/sl/auth.token"
        pid_file_path = "/tmp/sl/steadloopd.pid"
        default_routing_policy = "balanced"
        max_handoffs = 6
        max_transient_retries = 2
        max_delegation_depth = 2
        rate_limit_cooldown_secs = 300
        lease_duration_secs = 600
        execution_timeout_secs = 900
        [billing]
        mode = "subscription_only"
        allow_api_fallback = false
    "#;
    let cfg: SteadloopConfig = toml::from_str(raw).unwrap();
    assert_eq!(cfg.max_concurrent_tasks, 4);
    assert_eq!(cfg.max_cooldown_resumes, 12);
    assert_eq!(cfg.scheduler_sweep_secs, 30);
    assert_eq!(cfg.sse_ring_buffer_size, 2048);
    assert_eq!(cfg.sse_keepalive_secs, 15);
    assert_eq!(cfg.shutdown_drain_secs, 15);
    assert_eq!(cfg.cancel_grace_secs, 3);
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p steadloop-core`
Expected: FAIL with missing types and fields.

- [ ] **Step 3: Implement core types, error variant, and config defaults**

Add `BlockedReason`, `TaskConflictInfo`, `StreamEnvelope`, `StreamPayload`, `StreamHello`, `ResyncReason`, `ResyncRequired`, `SyncSnapshot`, `StreamMode`, `StreamStateSnapshot`, and `TaskRecord` fields (`#[serde(default)]`) in `crates/steadloop-core/src/models.rs`; add `SteadloopError::NoRoutableProvider` in `crates/steadloop-core/src/error.rs`; add the 7 `#[serde(default = ...)]` fields to `SteadloopConfig` and `SteadloopConfig::for_home` in `crates/steadloop-core/src/config.rs`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-core`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-core/src/models.rs crates/steadloop-core/src/error.rs crates/steadloop-core/src/config.rs
git commit -m "feat(core): add v0.6.0 stream envelopes, BlockedReason, and config defaults"
```

---

### Task 2: Storage Migrations & Blocked/Cooldown Persistence (`steadloop-storage`)

**Files:**
- Modify: `crates/steadloop-storage/src/lib.rs`

**Interfaces:**
- Consumes: `BlockedReason`, `TaskRecord::{blocked_reason, cooldown_retry_count}` from Task 1.
- Produces:
  - `Storage::set_task_blocked_reason(&self, id: &TaskId, reason: Option<BlockedReason>) -> Result<TaskRecord>`
  - `Storage::increment_cooldown_retry(&self, id: &TaskId) -> Result<u32>`
  - `Storage::reset_cooldown_retry(&self, id: &TaskId) -> Result<()>`
  - `Storage::list_auto_resumable_blocked_tasks(&self) -> Result<Vec<TaskRecord>>`
  - `Storage::transition_task` automatically clears `blocked_reason = NULL` whenever `next != TaskState::Blocked`.

- [ ] **Step 1: Write failing tests in `crates/steadloop-storage/src/lib.rs`**

```rust
#[test]
fn blocked_reason_and_cooldown_retry_persist_and_clear_on_resume() {
    let storage = Storage::open_in_memory().unwrap();
    let task = storage.create_task(&sample_spec()).unwrap();
    storage.transition_task(&task.id, TaskState::Blocked, None, None, Some("cd"), false, false).unwrap();
    let blocked = storage.set_task_blocked_reason(&task.id, Some(BlockedReason::CooldownWaiting)).unwrap();
    assert_eq!(blocked.blocked_reason, Some(BlockedReason::CooldownWaiting));
    assert_eq!(storage.increment_cooldown_retry(&task.id).unwrap(), 1);
    assert_eq!(storage.list_auto_resumable_blocked_tasks().unwrap().len(), 1);

    // Legacy NULL blocked_reason is treated as human-gated
    let legacy = storage.create_task(&sample_spec()).unwrap();
    storage.transition_task(&legacy.id, TaskState::Blocked, None, None, Some("old"), false, false).unwrap();
    assert_eq!(storage.list_auto_resumable_blocked_tasks().unwrap().len(), 1);

    let resumed = storage.transition_task(&task.id, TaskState::Pending, None, None, None, false, false).unwrap();
    assert_eq!(resumed.blocked_reason, None);
    storage.reset_cooldown_retry(&task.id).unwrap();
    assert_eq!(storage.get_task(&task.id).unwrap().cooldown_retry_count, 0);
}
```

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p steadloop-storage blocked_reason_and_cooldown_retry`
Expected: FAIL with missing methods/columns.

- [ ] **Step 3: Implement migrations, `row_to_task` decoding, and methods in `crates/steadloop-storage/src/lib.rs`**

Add `Self::ensure_column(&conn, "tasks", "blocked_reason", "TEXT")?;` and `Self::ensure_column(&conn, "tasks", "cooldown_retry_count", "INTEGER NOT NULL DEFAULT 0")?;` in `migrate()`, decode them in `row_to_task` (handling legacy `NULL` gracefully), clear `blocked_reason = NULL` inside `transition_task` when `next != TaskState::Blocked`, and implement the 4 new methods.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-storage`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-storage/src/lib.rs
git commit -m "feat(storage): persist blocked_reason and cooldown_retry_count"
```

---

### Task 3: Router Precedence & One-Shot Provider Override (`steadloop-router`)

**Files:**
- Modify: `crates/steadloop-router/src/lib.rs`

**Interfaces:**
- Consumes: `BlockedReason`, `SteadloopError::NoRoutableProvider` from Task 1.
- Produces:
  - `TaskRouter::select_provider_with_override(&self, task: &TaskRecord, health_records: &[ProviderHealthRecord], exclude_providers: &[ProviderId], preferred_override: Option<&ProviderId>) -> Result<RouteDecision>`
  - Keep `TaskRouter::select_provider(...)` delegating to `select_provider_with_override(..., None)`.

- [ ] **Step 1: Write failing tests in `crates/steadloop-router/src/lib.rs`**

```rust
#[test]
fn select_provider_classifies_mixed_unavailability_by_precedence() {
    let router = TaskRouter::new();
    let task = dummy_task(AgentRole::Coder, TaskComplexity::Medium, RoutingPolicy::Balanced);

    let mut rl = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
    rl.installed = true;
    rl.state = ProviderState::RateLimited;
    rl.cooldown_until = Some(Utc::now() + chrono::Duration::seconds(60));

    let mut auth = ProviderHealthRecord::unknown(ProviderId::Antigravity);
    auth.installed = true;
    auth.state = ProviderState::AuthRequired;

    let mut disabled = ProviderHealthRecord::unknown(ProviderId::Codex);
    disabled.installed = true;
    disabled.manually_disabled = true;
    disabled.state = ProviderState::Available;

    // RateLimited + AuthRequired + disabled -> CooldownWaiting
    let err = router.select_provider(&task, &[rl.clone(), auth.clone(), disabled.clone()], &[]).unwrap_err();
    assert!(matches!(err, SteadloopError::NoRoutableProvider { reason: BlockedReason::CooldownWaiting, .. }));

    // AuthRequired + disabled -> AuthRequired
    rl.state = ProviderState::Unavailable;
    let err = router.select_provider(&task, &[rl.clone(), auth.clone(), disabled.clone()], &[]).unwrap_err();
    assert!(matches!(err, SteadloopError::NoRoutableProvider { reason: BlockedReason::AuthRequired, .. }));

    // All disabled/uninstalled -> NoInstalledProvider
    auth.state = ProviderState::Unavailable;
    let err = router.select_provider(&task, &[rl, auth, disabled], &[]).unwrap_err();
    assert!(matches!(err, SteadloopError::NoRoutableProvider { reason: BlockedReason::NoInstalledProvider, .. }));
}

#[test]
fn preferred_override_respects_routable_and_disabled_guards() {
    let router = TaskRouter::new();
    let task = dummy_task(AgentRole::Coder, TaskComplexity::Medium, RoutingPolicy::Balanced);
    let mut claude = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
    claude.state = ProviderState::Available;
    let mut agy = ProviderHealthRecord::unknown(ProviderId::Antigravity);
    agy.state = ProviderState::Available;
    agy.manually_disabled = true;

    assert_eq!(
        router.select_provider_with_override(&task, &[claude.clone(), agy.clone()], &[], Some(&ProviderId::ClaudeCode)).unwrap().provider,
        ProviderId::ClaudeCode
    );
    assert!(matches!(
        router.select_provider_with_override(&task, &[claude, agy], &[], Some(&ProviderId::Antigravity)),
        Err(SteadloopError::Conflict(_))
    ));
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p steadloop-router`
Expected: FAIL with missing `select_provider_with_override` / `NoRoutableProvider`.

- [ ] **Step 3: Implement `select_provider_with_override` in `crates/steadloop-router/src/lib.rs`**

Validate `preferred_override` first (if present and not routable or `manually_disabled`, return `SteadloopError::Conflict`). When `available.is_empty()`, evaluate non-`manually_disabled`, `installed` records in precedence order: `RateLimited` with `cooldown_until > now` → `CooldownWaiting`, else `AuthRequired` → `AuthRequired`, else if all records are uninstalled/disabled/`Unavailable` → `NoInstalledProvider`, else `NoAvailableProvider`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-router`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-router/src/lib.rs
git commit -m "feat(router): classify BlockedReason precedence and validate manual provider override"
```

---

### Task 4: `EventHub`, Sticky Provider Health, and Runtime Mutation Wrappers (`steadloop-runtime`)

**Files:**
- Create: `crates/steadloop-runtime/src/event_hub.rs`
- Modify: `crates/steadloop-runtime/src/lib.rs`

**Interfaces:**
- Consumes: `StreamEnvelope`, `StreamPayload`, `SyncSnapshot`, `TaskConflictInfo` from Task 1; `Storage` from Task 2.
- Produces:
  - `EventHub::new(ring_capacity: usize) -> Self`
  - `EventHub::epoch(&self) -> &str`, `current_seq(&self) -> u64`, `publish(&self, payload: StreamPayload) -> StreamEnvelope`
  - `EventHub::subscribe_from(&self, last_event_id: Option<&str>) -> SubscriptionInit` (returns `hello`, buffered replay envelopes if `epoch` matches and `last_seq` is in ring, or `Option<ResyncReason>` + `broadcast::Receiver<StreamEnvelope>`)
  - `EventHub::publish_daemon_shutting_down(&self)`
  - `RuntimeEngine` mutation wrappers (`archive_task`, `unarchive_task`, `add_project`, `remove_project`, `set_project_run_command`, `reset_provider_health`, `compute_task_conflicts`, `sync_snapshot`) + `subscribe_stream_from` + `subscribe_events` (kept compatible for `task_events` long-poll).

- [ ] **Step 1: Write failing tests in `crates/steadloop-runtime/src/event_hub.rs` and `crates/steadloop-runtime/src/lib.rs`**

```rust
// event_hub.rs tests
#[test]
fn replay_from_ring_buffer_and_eviction_detection() {
    let hub = EventHub::new(3);
    let e1 = hub.publish(StreamPayload::ProjectRemoved { id: "1".into(), repo_path: "/a".into() });
    let _e2 = hub.publish(StreamPayload::ProjectRemoved { id: "2".into(), repo_path: "/b".into() });
    let _e3 = hub.publish(StreamPayload::ProjectRemoved { id: "3".into(), repo_path: "/c".into() });
    let _e4 = hub.publish(StreamPayload::ProjectRemoved { id: "4".into(), repo_path: "/d".into() });

    // Cursor e1 (seq 1) was evicted; oldest in ring is seq 2
    let evicted = hub.subscribe_from(Some(&format!("{}:{}", hub.epoch(), e1.seq)));
    assert_eq!(evicted.resync_reason, Some(ResyncReason::BufferEvicted));

    // Cursor seq 2 replays 3 and 4
    let ok = hub.subscribe_from(Some(&format!("{}:2", hub.epoch())));
    assert_eq!(ok.resync_reason, None);
    assert_eq!(ok.replay.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![3, 4]);

    // Wrong epoch triggers EpochChanged
    let stale = hub.subscribe_from(Some("other-epoch:1"));
    assert_eq!(stale.resync_reason, Some(ResyncReason::EpochChanged));
}

// lib.rs test
#[tokio::test]
async fn refresh_provider_health_preserves_sticky_auth_and_billing_errors() {
    let engine = test_engine_with_mock_provider(ProviderId::ClaudeCode);
    engine.update_health_on_failure(&ProviderId::ClaudeCode, FailureKind::AuthError, "token expired").unwrap();
    let refreshed = engine.refresh_provider_health().await.unwrap();
    let claude = refreshed.iter().find(|p| p.provider == ProviderId::ClaudeCode).unwrap();
    assert_eq!(claude.state, ProviderState::AuthRequired);
    assert!(!claude.authenticated);
    assert_eq!(claude.last_error.as_deref(), Some("token expired"));

    let reset = engine.reset_provider_health(&ProviderId::ClaudeCode).await.unwrap();
    assert_eq!(reset.state, ProviderState::Available);
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p steadloop-runtime`
Expected: FAIL with missing `event_hub` module and methods.

- [ ] **Step 3: Implement `EventHub`, `RuntimeEngine` mutation wrappers, and sticky health preservation**

In `event_hub.rs`, hold `epoch: String` (UUID v4), `Mutex<VecDeque<StreamEnvelope>>` + `next_seq: u64`, and `broadcast::Sender<StreamEnvelope>` (capacity `1024`). In `subscribe_from`, subscribe to `broadcast` **before** locking the ring buffer so zero events are lost between replay and live tailing. In `RuntimeEngine`, serialize `commit + publish` for `task_updated`/`project_updated` via a `commit_publish_lock`, emit `conflicts_updated` on terminal/review/handoff/blocked/archive transitions (never on `AssistantDelta`), and preserve sticky `ProviderState::AuthRequired` and `ProviderState::Unavailable` (when `last_error` is non-empty and not `manually_disabled`) in `refresh_provider_health()` until `reset_provider_health` or `set_provider_disabled(..., false)`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-runtime`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-runtime/src/event_hub.rs crates/steadloop-runtime/src/lib.rs
git commit -m "feat(runtime): add EventHub replay ring, mutation wrappers, and sticky provider health"
```

---

### Task 5: SSE Endpoint Upgrade, `/sync/snapshot`, and `ApiClient::subscribe_stream` (`steadloop-api`)

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/steadloop-api/src/sse_client.rs`
- Modify: `crates/steadloop-api/src/lib.rs`

**Interfaces:**
- Consumes: `EventHub` & `RuntimeEngine` methods from Task 4.
- Produces:
  - Routes: `GET /sync/snapshot`, `POST /providers/{id}/reset-health`, `POST /tasks/{id}/pause`, `POST /tasks/{id}/handoff` (route `/pause` & `/handoff` to stub or `RuntimeEngine` methods wired in Task 6)
  - Upgraded `GET /events/stream`: reads `Last-Event-ID` header or `?after_id=`, emits `hello`, `id: <epoch>:<seq>`, `event: <type>`, `resync_required` on `Lagged`/eviction/epoch mismatch, `KeepAlive::new().interval(Duration::from_secs(sse_keepalive_secs)).text("keepalive")`
  - `ApiClient::subscribe_stream(&self, last_event_id: Option<&str>) -> Result<SseStream>`
  - `ApiClient::sync_snapshot(&self) -> Result<SyncSnapshot>`, `reset_provider_health(&self, id: &str)`, `pause_task(&self, id: &str)`, `handoff_task(&self, id: &str, target: Option<&str>, reason: Option<&str>)`, `reload_token(&mut self, token: String)`

- [ ] **Step 1: Write failing tests in `crates/steadloop-api/src/lib.rs`**

```rust
#[tokio::test]
async fn sse_stream_sends_hello_and_replays_missed_events_by_last_event_id() {
    let (addr, engine) = spawn_test_server().await;
    let client = ApiClient::new(&addr, "test-token");
    let snap = client.sync_snapshot().await.unwrap();
    assert_eq!(snap.stream_seq, 0);

    let t = engine.submit_task(&sample_spec()).unwrap();
    let mut stream = client.subscribe_stream(Some(&format!("{}:0", snap.epoch))).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
    assert!(matches!(first, SseFrame::Hello(h) if !h.requires_resync && h.epoch == snap.epoch));
    let second = tokio::time::timeout(Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
    assert!(matches!(second, SseFrame::Envelope(env) if matches!(env.payload, StreamPayload::TaskUpdated(ref tr) if tr.id == t.id)));
}
```

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p steadloop-api sse_stream_sends_hello`
Expected: FAIL with missing `sync_snapshot` / `subscribe_stream` / `SseFrame`.

- [ ] **Step 3: Enable `reqwest` `"stream"` feature and implement `sse_client.rs` + upgraded handlers in `crates/steadloop-api/src/lib.rs`**

Add `"stream"` to `reqwest` in `Cargo.toml`. Route `handle_archive_task`, `handle_unarchive_task`, `handle_add_project`, `handle_remove_project`, `handle_set_project_run_command` through `state.engine`. Implement `sse_client.rs` parsing SSE frames (`id:`, `event:`, `data:`, `: keepalive` comments as `SseFrame::KeepAlive` so the watchdog resets on keepalives). On `RecvError::Lagged`, emit `resync_required` (`ResyncReason::Lagged`) instead of `continue`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-api`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/steadloop-api/src/sse_client.rs crates/steadloop-api/src/lib.rs
git commit -m "feat(api): upgrade /events/stream with replay, /sync/snapshot, and ApiClient SSE reader"
```

---

### Task 6: Real Process-Group Cancellation, Pause & Checkpoint, and Manual Handoff (`steadloop-providers`, `steadloop-runtime`, `steadloop-cli`, `steadloop-mcp`)

**Files:**
- Modify: `crates/steadloop-providers/Cargo.toml`
- Modify: `crates/steadloop-providers/src/lib.rs`
- Modify: `crates/steadloop-runtime/src/lib.rs`
- Modify: `crates/steadloop-cli/src/main.rs`
- Modify: `crates/steadloop-mcp/src/lib.rs`

**Interfaces:**
- Consumes: `BlockedReason::ManualPause`, `EventHub` from Tasks 1 & 4; `select_provider_with_override` from Task 3.
- Produces:
  - `RuntimeEngine::pause_task(&self, id: &TaskId) -> Result<TaskRecord>`
  - `RuntimeEngine::handoff_task(&self, id: &TaskId, target_provider: Option<ProviderId>, reason: Option<String>) -> Result<TaskRecord>`
  - `PreemptionIntent::{Cancel, PauseAndCheckpoint, HandoffTo, ShutdownHandoff}` + `active_runs` registry
  - CLI `tasks pause <id>`, `tasks handoff <id> [--to <provider>] [--reason <text>]`, `providers reset-health <id>`
  - MCP `steadloop_pause_task`, `steadloop_handoff_task` (13 total tools)

- [ ] **Step 1: Write failing tests across `steadloop-providers`, `steadloop-runtime`, and `steadloop-mcp`**

```rust
// steadloop-providers/src/lib.rs: verify cancel_rx.wait_for(|v| *v) terminates process group
#[tokio::test]
async fn run_command_with_cancel_terminates_process_group_on_signal() {
    let (tx, rx) = watch::channel(false);
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 30"]);
    let handle = tokio::spawn(async move {
        run_command_with_cancel(cmd, Duration::from_secs(10), rx, None, |_| {}, |_| {}, None, "m").await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    tx.send(true).unwrap();
    let res = tokio::time::timeout(Duration::from_secs(5), handle).await.unwrap().unwrap().unwrap();
    assert!(!res.3); // not timeout
}

// steadloop-runtime/src/lib.rs: Review Focus #1 — Cancel vs exit-0 race & Pause/Handoff
#[tokio::test]
async fn cancel_during_execution_never_transitions_to_review_required() {
    // MockProvider sleeps 100ms then returns Succeeded; call cancel_task while running.
    // Assert final task.state == TaskState::Cancelled and execution.status == ExecutionStatus::Cancelled.
}

#[tokio::test]
async fn pause_and_manual_handoff_preserve_worktree_and_bypass_max_handoffs() {
    // Verify pause_task -> Blocked(ManualPause) without degrading provider health,
    // and handoff_task with target_provider switches provider even at handoff_count == max_handoffs.
}
```
Also update `mcp_initialize_and_tools_list` in `crates/steadloop-mcp/src/lib.rs` to assert `tools == 13`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p steadloop-providers -p steadloop-runtime -p steadloop-mcp`
Expected: FAIL.

- [ ] **Step 3: Implement process-group cancellation, `active_runs` preemption, and CLI/MCP commands**

In `crates/steadloop-providers/Cargo.toml`, add `[target.'cfg(unix)'.dependencies]\nlibc = "0.2"`. In `run_command_with_cancel`, set `cmd.process_group(0)` on Unix, wait on `cancel_rx.wait_for(|v| *v)`, and send `SIGTERM` to `-pgid`, wait up to `Duration::from_secs(3)` (or `cancel_grace_secs` if passed via `ExecutionRequest`, defaulting to `3`), then `SIGKILL` `-pgid`. In `RuntimeEngine`, replace `_cancel_tx` with `active_runs`, guard against overwriting `Cancelled` on exit-0 race, implement `pause_task`, `handoff_task`, and one-shot `bypass_max_handoffs` flag on manual resume/handoff. Wire CLI and MCP.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-providers -p steadloop-runtime -p steadloop-cli -p steadloop-mcp`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-providers crates/steadloop-runtime/src/lib.rs crates/steadloop-cli/src/main.rs crates/steadloop-mcp/src/lib.rs
git commit -m "feat(runtime,providers,cli,mcp): wire process-group cancel, pause, and manual handoff"
```

---

### Task 7: Durable `SchedulerLoop` & Two-Phase Bounded Drain Shutdown (`steadloop-runtime`, `steadloop-cli`, `steadloop-gui/src-tauri`)

**Files:**
- Create: `crates/steadloop-runtime/src/scheduler.rs`
- Modify: `crates/steadloop-runtime/src/lib.rs`
- Modify: `crates/steadloop-cli/src/main.rs`
- Modify: `crates/steadloop-gui/src-tauri/src/daemon.rs`

**Interfaces:**
- Consumes: `RuntimeEngine::active_runs`, `Storage::list_auto_resumable_blocked_tasks`, `BlockedReason` from Tasks 2, 4, 6.
- Produces:
  - `SchedulerLoop::spawn(engine: Arc<RuntimeEngine>, shutdown_rx: watch::Receiver<bool>) -> tokio::task::JoinHandle<()>`
  - `RuntimeEngine::notify_scheduler(&self)`
  - `RuntimeEngine::graceful_shutdown(&self, force_now_rx: tokio::sync::oneshot::Receiver<()>)`
  - `DaemonAction::Stop { #[arg(long)] now: bool }`

- [ ] **Step 1: Write failing tests in `crates/steadloop-runtime/src/scheduler.rs`**

```rust
#[tokio::test]
async fn scheduler_auto_resumes_cooldown_and_skips_human_gated_blocks() {
    // 1. Seed RateLimited provider with cooldown_until = now + 150ms, one CooldownWaiting task, one ManualPause task.
    // 2. Start SchedulerLoop; verify ManualPause stays Blocked, CooldownWaiting wakes after cooldown and completes.
}

#[tokio::test]
async fn graceful_shutdown_drains_fast_task_and_preempts_slow_task_on_second_signal() {
    // Review Focus #5: Verify bounded drain lets fast task finish, and force_now preempts slow task to HANDOFF.
}
```

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p steadloop-runtime scheduler`
Expected: FAIL.

- [ ] **Step 3: Implement `SchedulerLoop`, two-phase bounded drain in `daemon run`, and PID-exit wait in `DaemonAction::Stop` / `daemon.rs`**

In `scheduler.rs`, wake on `Notify` or `min(earliest_cooldown, scheduler_sweep_secs)`. Acquire permits from `Semaphore::new(max_concurrent_tasks.max(1))`, dispatch `HANDOFF`, ready `PENDING`, and auto-resumable `BLOCKED` tasks (checking `cooldown_retry_count < max_cooldown_resumes` and calling `refresh_provider_health()` when a cooldown expires). In `daemon run`, call `engine.notify_scheduler()` right after `reconcile_on_startup()`, drive `axum::serve(...).with_graceful_shutdown(...)` on `SIGINT`/`SIGTERM`, run Phase 1 (`shutdown_drain_secs = 15s`) unless a second signal arrives (Phase 2: `ShutdownHandoff` preemption → `HANDOFF`), and remove `steadloopd.pid` only right before exit. Update `DaemonAction::Stop` (`--now` sends `SIGKILL` or double-`SIGTERM`? Send `SIGTERM` twice to trigger immediate Phase 2 checkpointing without bypassing graceful cleanup!) and `daemon.rs` to poll PID exit up to `shutdown_drain_secs + cancel_grace_secs + 5s`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-runtime -p steadloop-cli -p steadloop-gui`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-runtime/src/scheduler.rs crates/steadloop-runtime/src/lib.rs crates/steadloop-cli/src/main.rs crates/steadloop-gui/src-tauri/src/daemon.rs
git commit -m "feat(runtime,cli,gui): add durable SchedulerLoop and two-phase bounded drain shutdown"
```

---

### Task 8: Singleton Tauri Background SSE Supervisor & Notification Plugin (`steadloop-gui/src-tauri`)

**Files:**
- Modify: `crates/steadloop-gui/src-tauri/Cargo.toml`
- Modify: `crates/steadloop-gui/src-tauri/capabilities/default.json`
- Create: `crates/steadloop-gui/src-tauri/src/stream.rs`
- Modify: `crates/steadloop-gui/src-tauri/src/lib.rs`

**Interfaces:**
- Consumes: `ApiClient::{subscribe_stream, sync_snapshot, reload_token, pause_task, handoff_task, reset_provider_health}` from Task 5; `StreamStateSnapshot` from Task 1.
- Produces:
  - Singleton worker in `stream.rs` emitting `steadloop://stream-state`, `steadloop://snapshot`, `steadloop://task-updated`, `steadloop://project-updated`, `steadloop://project-removed`, `steadloop://provider-health`, `steadloop://conflicts-updated`, `steadloop://agent-events` (`50ms` / `50` batch), `steadloop://resync-required`
  - Tauri commands: `get_stream_status`, `trigger_stream_resync`, `pause_task`, `handoff_task`, `reset_provider_health`

- [ ] **Step 1: Write failing unit tests in `crates/steadloop-gui/src-tauri/src/stream.rs`**

```rust
#[test]
fn backoff_caps_at_15s_and_only_resets_after_5s_healthy() {
    let mut b = BackoffState::new();
    let d1 = b.next_delay_ms(0.0); // 250ms * 0.75..1.25
    assert!((187..=313).contains(&d1));
    for _ in 0..10 { b.next_delay_ms(1.0); }
    assert!(b.next_delay_ms(1.0) <= 18_750);
    b.mark_connected_for(Duration::from_secs(2));
    assert!(b.attempts() > 0);
    b.mark_connected_for(Duration::from_secs(5));
    assert_eq!(b.attempts(), 0);
}

#[tokio::test]
async fn legacy_200_stream_without_hello_triggers_polling_fallback_after_3s() {
    // Review Focus #2: Serve 200 OK with silent keepalive; verify mode -> StreamMode::PollingFallback with reason "stream_unsupported".
}
```

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p steadloop-gui stream`
Expected: FAIL.

- [ ] **Step 3: Add `tauri-plugin-notification = "2"`, capability `"notification:default"`, and implement `stream.rs` + `lib.rs` commands**

Spawn the singleton supervisor once in `tauri::Builder::default().setup(|app| ...)` and cancel it on `RunEvent::Exit`. Implement `BackoffState`, `45s` read-idle watchdog, `3s` `hello` handshake timeout, `401` token reload once, `polling_fallback` promotion after `>= 2` consecutive failures or `> 2s` outage (probing SSE every `45s`), and `50ms` / `50`-event `agent_event` coalescing.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p steadloop-gui`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/steadloop-gui/src-tauri/Cargo.toml crates/steadloop-gui/src-tauri/capabilities/default.json crates/steadloop-gui/src-tauri/src/stream.rs crates/steadloop-gui/src-tauri/src/lib.rs
git commit -m "feat(gui): add singleton Tauri SSE supervisor and notification plugin"
```

---

### Task 9: React SSE Store, `TopFleetBar`, `TaskInspector`, `TaskNode`, & Opt-In Notifications (`steadloop-gui/src`)

**Files:**
- Modify: `crates/steadloop-gui/package.json`
- Modify: `crates/steadloop-gui/src/types/steadloop.ts`
- Modify: `crates/steadloop-gui/src/api/client.ts`
- Create: `crates/steadloop-gui/src/hooks/useSteadloopStream.ts`
- Create: `crates/steadloop-gui/src/utils/notifications.ts`
- Modify: `crates/steadloop-gui/src/App.tsx`
- Modify: `crates/steadloop-gui/src/components/canvas/TopFleetBar.tsx`
- Modify: `crates/steadloop-gui/src/components/TaskInspector.tsx`
- Modify: `crates/steadloop-gui/src/components/canvas/TaskNode.tsx`
- Modify: `crates/steadloop-gui/src/components/ProvidersModal.tsx`
- Modify: `crates/steadloop-gui/src/components/Sidebar.tsx`

**Interfaces:**
- Consumes: Tauri events and commands from Task 8.
- Produces:
  - `useSteadloopStream` hook managing `tasks`, `projects`, `providers`, `activeSessions`, `taskConflicts`, `streamState`, and per-task `agentEvents`
  - `maybeNotifyTaskTransition(prev: TaskRecord | undefined, next: TaskRecord)` in `notifications.ts`
  - Transport pill (`Live` / `Polling` / `Reconnecting` / `Offline`), `Waiting (K)` chip, `1s` cooldown tick in `TopFleetBar.tsx`
  - `TaskInspector.tsx` persistent cursor ref (no reset on `task.state` change), catch-up pagination, `500ms` debounced diff refresh, `Pause` / `Switch Provider…` / `Stop` controls

- [ ] **Step 1: Install `@tauri-apps/plugin-notification` and add types + `client.ts` wrappers**

Run: `npm --prefix crates/steadloop-gui install @tauri-apps/plugin-notification`
Add `BlockedReason`, `StreamMode`, `StreamStateSnapshot`, `SyncSnapshot` to `types/steadloop.ts`, and `getStreamStatus`, `triggerStreamResync`, `pauseTask`, `handoffTask`, `resetProviderHealth` to `api/client.ts`.

- [ ] **Step 2: Implement `useSteadloopStream.ts`, `notifications.ts`, and wire UI components**

- `useSteadloopStream.ts`: on mount call `getStreamStatus()` + `triggerStreamResync()` (if already live/snapshot needed), subscribe to all `steadloop://*` events with `unlisten` cleanup; run `refreshAll` polling (`1.5s`/`5s`) **only** when `streamState.mode === "polling_fallback"`; keep `refreshRepoSummaries` on `30s` timer + task completion hook.
- `notifications.ts`: check `localStorage.getItem("steadloop.notifications.enabled") === "true"` and `document.hidden || !document.hasFocus()`, fire only on edge transitions into `REVIEW_REQUIRED`, human-gated `BLOCKED` (excluding `ManualPause`), or `FAILED`.
- `TopFleetBar.tsx`: add `Live`/`Polling`/`Reconnecting`/`Offline` indicator, `Waiting (K)` chip for `CooldownWaiting`/`NoAvailableProvider`, and `1s` local tick active only when any enabled provider has `cooldown_until > now`.
- `TaskInspector.tsx`: store highest seen `seq` per task in `useRef<Map<string, number>>`, run catch-up `getTaskEvents` on open or `resync_required`, ingest live `steadloop://agent-events` while `live`, debounce `getTaskDiff` (`500ms`) on `tool_call_finished` or state transition, and add `Pause` + `Switch Provider…` popover.
- `TaskNode.tsx`, `ProvidersModal.tsx`, `Sidebar.tsx`: show `blocked_reason` badges, `Pause`/`Switch` quick actions on running nodes, `Reset Health` button on `AuthRequired`/`Unavailable` providers, and `Desktop Notifications` opt-in toggle in `Sidebar.tsx` footer.

- [ ] **Step 3: Verify TypeScript and Vite production build**

Run: `npm --prefix crates/steadloop-gui run build`
Expected: PASS (`tsc --noEmit && vite build` exits 0 with zero errors).

- [ ] **Step 4: Commit**

```bash
git add crates/steadloop-gui/package.json crates/steadloop-gui/package-lock.json crates/steadloop-gui/src
git commit -m "feat(gui): wire real-time SSE stream, controls, and opt-in desktop notifications"
```

---

### Task 10: Workspace Integration Verification

**Files:**
- Verify only (no new files)

- [ ] **Step 1: Run full Rust workspace test suite and GUI build**

Run: `cargo test --workspace && npm --prefix crates/steadloop-gui run build`
Expected: All workspace unit and integration tests PASS; GUI build PASS.

- [ ] **Step 2: Verify spec checklist and `git status`**

Run: `git status -s`
Confirm all Section 7 acceptance criteria in [2026-12-27-realtime-sse-and-continuity-v06-requirements.md](file:///Users/aozora/steadloop/docs/superpowers/specs/2026-12-27-realtime-sse-and-continuity-v06-requirements.md) are covered by passing tests and clean working tree.
