# Steadloop — Running Agent Session Visibility Design

> **Agents change. Work continues.** — Making in-flight agent execution observable across providers, interfaces, and mid-task handoffs.

## 1. Root Cause & Problem Statement

When a Steadloop task transitions to `RUNNING`, operators currently have almost no visibility into what the underlying coding agent is doing:
1. **Buffered provider CLIs**: `ClaudeCodeAdapter` (`claude -p`), `AntigravityAdapter` (`agy -p --output-format json`), and `CodexAdapter` (`codex exec`) emit output only upon process exit, leaving logs empty during multi-minute runs.
2. **Post-hoc execution records**: `executions` rows are written only after `provider.execute()` finishes, so no in-flight execution metadata (active phase, PID, current tool, elapsed time, or provider session ID) exists while running.
3. **Unstructured log tailing**: `GET /tasks/{id}/logs` returns raw text with no separation of assistant reasoning, tool calls, file edits, token usage, or provider handoffs.

Operators need to answer four questions at any moment:
- **Liveness**: Is the agent actively progressing or stalled?
- **Current Activity**: What exact step/tool is executing right now?
- **Session Timeline**: What happened across attempts and provider handoffs?
- **Provider Traceability**: Which native provider session (`claude`, `agy`, `codex`) is running, and how can it be inspected or resumed?

---

## 2. Product Requirements & Visibility Tiers

Steadloop adopts **normalized session visibility first, provider-native reference second**:
- All providers map into one canonical `AgentEvent` stream so cross-provider failovers render as a single continuous timeline.
- Provider-native session IDs (`session_id`, `conversation_id`, `thread_id`) and copyable CLI resume commands are surfaced for deep debugging, with an active-lease warning while a task is running.

### Visibility Tiers

| Tier | Surfaces | Contents |
| :--- | :--- | :--- |
| **Tier 1: Glanceable Status** | GUI Task List, CLI `tasks list`, MCP `steadloop_get_task` | Provider + model badge, live `current_activity` summary, elapsed time, heartbeat age, and `Stalled` warning when no event arrives for > 60s. |
| **Tier 2: Structured Live Session** | GUI Task Inspector (`Session` -> `Timeline`), CLI `tasks watch <id>`, MCP `steadloop_get_session_events` | Chronological stream grouped by `Attempt #N`, collapsible thinking blocks (collapsed by default), collapsible tool call cards, assistant output, usage updates, and explicit `HandoffTriggered` dividers. |
| **Tier 3: Deep Diagnostics & Native Bridge** | GUI `Session` -> `Raw`, CLI `tasks watch --raw` / `tasks inspect`, Session Metadata header | Unprocessed stdout/stderr lines, child PID, worktree path, provider session ID, and copyable native resume command (`claude --resume <id>`, `agy --resume <id>`, `codex exec resume <id>`). |

---

## 3. Canonical Domain Model (`steadloop-core`)

- **`ExecutionStatus::Running`**: Represents in-flight attempts.
- **`ExecutionRecord`** gains `attempt_number: u32`, `provider_session_id: Option<String>`, `pid: Option<u32>`, and `finished_at: Option<DateTime<Utc>>`.
- **`UsageMetadata`** gains `cost_usd: Option<f64>`.
- **`AgentResult`** gains `provider_session_id: Option<String>`.
- **`AgentEvent`** (ordered per task via monotonic `seq: u64`):
  - `SessionStarted { model, provider_session_id, pid }`
  - `PhaseChanged { phase: SessionPhase, summary }`
  - `AssistantDelta { text, is_thinking }`
  - `AssistantMessage { text }`
  - `ToolCallStarted { call_id, tool_name, input_summary }`
  - `ToolCallFinished { call_id, tool_name, ok, output_summary, duration_ms }`
  - `UsageUpdated { input_tokens, output_tokens, cost_usd }`
  - `HandoffTriggered { from_provider, reason, failure_kind }`
  - `SessionFinished { status, duration_ms, error }`
  - `RawLine { stream: OutputStream, text }`
- **`LiveSessionSnapshot`**: O(1) in-memory snapshot of active `execution_id`, `attempt_number`, `provider`, `model`, `provider_session_id`, `pid`, `phase`, `current_activity`, `started_at`, `last_event_at`, `tool_calls_count`, `last_seq`, and `usage`.

---

## 4. Provider Streaming Contracts (`steadloop-providers`)

| Adapter | CLI Flags | Session ID Source |
| :--- | :--- | :--- |
| `ClaudeCodeAdapter` | `claude -p <prompt> --output-format stream-json --verbose --include-partial-messages --mcp-config <empty> --strict-mcp-config` (never `--bare`) | `session_id` from `system.init` / `result` |
| `AntigravityAdapter` | `agy -p <prompt> --output-format stream-json --disable-slash-commands --effort <effort>` | `conversation_id` / `session_id` |
| `CodexAdapter` | `codex exec --json <prompt>` | `thread_id` from `thread.started` |
| `MockProvider` | Scripted `Vec<AgentEventKind>` | `mock-session-<execution_id>` |

All line parsers are pure and infallible: unrecognized JSON or plain text lines degrade gracefully to `AgentEventKind::RawLine`.

---

## 5. Storage, Runtime & API

- **SQLite (`steadloop-storage`)**:
  - `execution_events(task_id, seq, execution_id, attempt_number, provider, kind, payload_json, created_at)` with `PRIMARY KEY (task_id, seq)`.
  - Additive `ALTER TABLE executions` for `attempt_number`, `provider_session_id`, `pid`, and upsert semantics in `save_execution`.
- **Runtime (`steadloop-runtime`)**:
  - `RuntimeEngine` holds `live_sessions: RwLock<HashMap<TaskId, LiveSessionSnapshot>>` and `event_bus: broadcast::Sender<AgentEvent>`.
  - Adjacent `AssistantDelta` chunks (same `is_thinking`) are coalesced over ~200ms windows before SQLite persistence.
  - All string fields are passed through `redact_secrets` and `truncate_utf8(..., 16_384)` prior to persistence and broadcast.
- **HTTP API (`steadloop-api`)**:
  - `GET /tasks/{id}/events?after_seq=<n>&limit=<m>&wait_ms=<ms>` — cursor-based incremental fetch with server-side long-poll (`wait_ms` capped at 5000ms) backed by `event_bus`.
  - `GET /sessions/active` — map of active `TaskId -> LiveSessionSnapshot`.
  - `GET /tasks/{id}` (`TaskDetailResponse`) includes `live_session: Option<LiveSessionSnapshot>`.

---

## 6. CLI, MCP & Desktop GUI

- **CLI**: `steadloop tasks watch <id> [--raw] [--json]` streams live events until settlement; `steadloop tasks inspect <id>` displays live session phase, activity, and resume command.
- **MCP**: `steadloop_get_task` includes `live_session`; `steadloop_get_session_events` exposes cursor-paginated session events.
- **GUI**: `TaskList` shows live activity subtitles on active cards; `TaskInspector` upgrades `Live Output` to `Session` (`Timeline` | `Raw`), with a pinned Live Activity Header, collapsed-by-default thinking blocks, collapsible tool call cards, handoff dividers, copyable resume command, and smart auto-scroll.

---

## 7. Acceptance Criteria
- [ ] Claude Code, Antigravity, and Codex adapters emit structured streaming events in real time without breaking on unknown/malformed lines.
- [ ] Mid-task failover produces one continuous timeline with `HandoffTriggered` between attempts.
- [ ] Secrets (`sk-...`, `sk-ant-...`, `AIza...`, `ghp_...`, `Bearer ...`, PEM private keys) are redacted before persistence and broadcast.
- [ ] `GET /tasks/{id}/events`, `/sessions/active`, `steadloop tasks watch`, `steadloop_get_session_events`, and GUI `Session` timeline all work end-to-end.
- [ ] `cargo test --workspace` and `npm run build` in `crates/steadloop-gui` pass with zero errors.
