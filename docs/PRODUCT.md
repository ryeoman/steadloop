# Steadloop — Product Definition & Requirements

> **Agents change. Work continues.**

Steadloop is a standalone, local-first, provider-agnostic **agent continuity runtime** written in Rust. It decouples software development tasks from any single AI coding agent or subscription so work survives rate limits, outages, and session boundaries.

---

## 1. Problem Statement

Developers increasingly rely on multiple AI coding subscriptions (such as Claude Code, Google Antigravity, and OpenAI Codex), yet coding work remains trapped inside whichever agent session started it:

- **Single-point-of-failure sessions**: When a provider hits a subscription rate limit, experiences an outage, or requires re-authentication, the active session stalls and the developer must manually reconstruct context in another tool.
- **Wasted combined capacity**: Having two or more subscriptions does not automatically translate into continuous execution or intelligent task routing.
- **Shallow existing alternatives**: Existing multi-agent tools (such as Shep, Paradev, and Conductor) focus on workspace dashboards, SDLC/PR automation, or quota display rather than guaranteeing that an in-flight coding task reliably survives a mid-task provider switch.

Steadloop solves the continuity layer: **a task must outlive the agent executing it.**

---

## 2. Core Product Values (Priority Order)

1. **Continuity across AI agents (Primary differentiator)**
   Tasks are durable state machines owned by Steadloop, not by an ephemeral chat session. When a provider becomes unavailable mid-task, Steadloop checkpoints the execution and hands off only the unfinished work to another available provider without discarding partial progress.
2. **Provider and host independence**
   Host applications (where the user or primary agent initiates work) are strictly separated from execution providers (the CLIs/models that execute delegated tasks). Hosts interact only with abstract roles and capabilities.
3. **Subscription-aware resource optimization**
   Subscription entitlement, availability, and cooldowns are first-class routing inputs. Steadloop enforces explicit subscription-only billing policies by default and never silently falls back to paid API billing.
4. **Universal integration and reversible lifecycle management**
   MCP is the stable public contract for AI hosts, paired with idempotent, transactional host installers/uninstallers that back up and preserve unrelated host configuration.
5. **Independent, lightweight local infrastructure**
   Steadloop runs as a standalone Rust daemon (`steadloopd`) backed by SQLite and isolated Git worktrees, remaining fast, resource-efficient, and operable even when no AI host is running.

---

## 3. Three First-Class Interfaces

All three interfaces are thin clients over the same local daemon application service (`steadloop-api`):

| Interface | Binary / Crate | Audience | Purpose |
| :--- | :--- | :--- | :--- |
| **MCP Server** | `steadloop-mcp` | AI coding hosts (Claude Code, Antigravity, Codex, generic MCP clients) | Universal integration contract for submitting, inspecting, waiting on, and resuming tasks |
| **TUI** | `steadloop tui` (`steadloop-tui`) | Human operator | Interactive local control center for live status, provider health, task inspection, diffs, and logs |
| **CLI** | `steadloop` (`steadloop-cli`) | Developers & automation scripts | Scriptable command-line interface with human-readable and JSON output |

No interface directly invokes provider CLIs or writes to SQLite.

---

## 4. Target Scenarios & User Stories

1. **Both Claude Code and Antigravity active**
   A developer starts a session in Claude Code and submits a multi-step implementation plan. Steadloop routes architecture/planning and integration work to Claude while delegating independent implementation, tests, or secondary review to Antigravity—or seamlessly fails over if either hits a limit.
2. **Only Claude Code subscription active**
   Steadloop detects that Antigravity is unavailable or unauthenticated and routes all roles (`planner`, `coder`, `reviewer`, `tester`, `debugger`) to Claude Code without failing or requiring prompt changes.
3. **Only Antigravity subscription active**
   Steadloop routes all roles to Antigravity. The workflow continues without depending on Claude Code.
4. **Neither subscription temporarily available**
   Steadloop persists the task queue and checkpoints in SQLite, pauses active dispatching without losing task state or partial Git changes, reports the block clearly, and automatically resumes once any provider recovers.
5. **Multi-host installation and clean removal**
   A developer installs Steadloop into Claude Code, Antigravity, or Codex with a single command (`steadloop integration install --host all --scope user`), validates the setup, and can cleanly uninstall without leaving broken host configs.

---

## 5. Scope & Phased Roadmap

### v0.1 MVP (P0 — Core Continuity)
Prove the hardest part first: **reliable cross-provider task continuation between Claude Code and Antigravity**.
- Persistent Rust daemon (`steadloopd`) with graceful shutdown and startup recovery.
- SQLite-backed durable task queue, execution history, and checkpoints.
- Provider-independent task contract and abstract roles (`planner`, `architect`, `coder`, `debugger`, `reviewer`, `tester`, `researcher`, `integrator`).
- `ClaudeCodeAdapter` (`claude`) and `AntigravityAdapter` (`agy`) using official CLI interfaces.
- Subscription availability detection, failure classification, cooldowns, and bounded retries.
- Automatic routing and bidirectional failover (Claude -> Antigravity and Antigravity -> Claude) in isolated Git worktrees.
- Subscription-only billing guard (`mode = "subscription_only"`, `allow_api_fallback = false`).
- Basic MCP server and basic CLI (`daemon`, `providers`, `tasks`, `executions`, `status`, `doctor`).
- Deterministic mock provider adapters for testing all failure/failover paths without consuming real quota.

### P1 — Product Usability
- Ratatui TUI (`steadloop tui`) with dashboard, task inspector, live execution viewer, provider health, and log views.
- Reversible host integration lifecycle (`steadloop integration install|uninstall|status|validate|repair`).
- Multi-project registry (`steadloop project add|list|inspect|remove`).
- Richer observability, structured audit logs, and secret redaction.

### P2 — Expansion
- `CodexAdapter` (`codex exec`) and additional provider adapters.
- Parallel multi-worktree execution with dependency-aware scheduling and conflict detection.
- Advanced capability-based model routing and cost/speed profiles.
- Packaging for macOS (`launchd`, Homebrew) and Linux (`systemd` user service).

### Explicit Non-Goals (v1)
- Web dashboard or hosted cloud control plane.
- GitHub PR/CI management platform or full SDLC engine (Steadloop is continuity infrastructure, not a Shep clone).
- Browser automation, cookie scraping, or reverse-engineering private provider APIs.
- Silent fallback from subscription quotas to paid API billing.
- Automatic merging of unreviewed code or automatic deployment.

---

## 6. v0.1 MVP Acceptance Criteria

Steadloop v0.1 is complete only when all of the following scenarios pass:

- [ ] **All subscription combinations**: Works with both Claude and Antigravity available, only Claude available, only Antigravity available, and neither available (tasks preserved).
- [ ] **Bidirectional mid-task failover**:
  - Claude fails mid-task (e.g., rate limit) -> Steadloop checkpoints without discarding partial work -> Antigravity inspects existing Git diff and completes only unfinished work.
  - Antigravity fails mid-task -> Steadloop checkpoints -> Claude resumes without discarding partial work.
- [ ] **Accurate failure classification**: Rate-limit errors trigger cooldown + failover; authentication errors transition provider to `AUTH_REQUIRED` without infinite retry loops.
- [ ] **Subscription-only billing guard**: When `allow_api_fallback = false`, Steadloop never falls back to paid API credentials when a subscription is exhausted.
- [ ] **Daemon restart recovery**: Killing and restarting `steadloopd` preserves task state, reconciles interrupted executions, and recovers cleanly.
- [ ] **Duplicate execution prevention**: Single active execution lease per task prevents two providers from executing the same task concurrently.
- [ ] **Host independence**: The MCP caller submits tasks using abstract roles without knowing which provider or model executes them.
- [ ] **Safety**: No unreviewed changes are automatically merged into the base branch, and `--dangerously-skip-permissions` is never enabled by default.
- [ ] **Quota-free test suite**: Full failover, recovery, and concurrency matrix passes against mock adapters in CI.
