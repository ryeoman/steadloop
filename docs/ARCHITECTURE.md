# Steadloop — System Architecture

Steadloop is designed around a single core rule: **one orchestration engine, three thin interfaces, and strict separation between AI hosts and execution providers.**

---

## 1. Architectural Principles

1. **One engine, three interfaces**: `steadloopd` owns all orchestration, routing, storage, and Git worktree management. `steadloop-mcp`, `steadloop-tui`, and `steadloop-cli` are thin clients communicating over `steadloop-api`.
2. **Host vs. Provider separation**:
   - A **Host** is the AI application where work is initiated (Claude Code, Antigravity, Codex, or any MCP client).
   - A **Provider** is an execution backend invoked by Steadloop to perform a delegated task (`claude`, `agy`, `codex`).
3. **Provider-agnostic contracts**: Callers request abstract **roles** and **capabilities**, never hardcoded provider names or model IDs.
4. **Local-first durability**: SQLite is the single source of truth for task state, checkpoints, and provider health.
5. **Safe isolation**: Every delegated execution runs in an isolated Git worktree. Unreviewed changes are never auto-merged.

---

## 2. System Overview

```mermaid
flowchart TD
    Hosts["AI Hosts (Claude Code / Antigravity / Codex / MCP Clients)"] --> MCP["steadloop-mcp (STDIO / Streamable HTTP)"]
    Humans["Humans & Scripts"] --> CLI["steadloop-cli (Clap)"]
    Humans --> TUI["steadloop-tui (Ratatui)"]

    MCP --> API["steadloop-api (UDS / Loopback HTTP + Auth Token)"]
    CLI --> API
    TUI --> API

    API --> Daemon["steadloopd (Persistent Rust Daemon)"]

    subgraph Engine["Steadloop Core Engine"]
        Daemon --> Runtime["steadloop-runtime (Execution & Recovery)"]
        Runtime --> Router["steadloop-router (Policy & Capability Routing)"]
        Runtime --> Storage["steadloop-storage (SQLite + Migrations)"]
        Runtime --> Worktree["steadloop-worktree (Isolated Git Worktrees)"]
        Runtime --> Providers["steadloop-providers (AgentProvider Adapters)"]
    end

    Providers --> ClaudeCLI["claude CLI (Subscription)"]
    Providers --> AgyCLI["agy CLI (Subscription)"]
    Providers --> CodexCLI["codex CLI (Planned P2)"]
```

---

## 3. Host vs. Provider Abstraction

### `HostIntegration` Trait (`steadloop-hosts`)
Manages installing, validating, and removing Steadloop's MCP server configuration in external AI coding tools without touching unrelated settings:

- `detect(&self) -> HostStatus`
- `install(&self, scope: InstallScope, opts: InstallOptions) -> Result<InstallReceipt>`
- `uninstall(&self, scope: InstallScope, opts: InstallOptions) -> Result<()>`
- `status(&self) -> Result<IntegrationHealth>`
- `validate(&self) -> Result<ValidationReport>`

Initial targets: `ClaudeCodeIntegration`, `AntigravityIntegration`, `CodexIntegration`, `GenericMcpIntegration`.

### `AgentProvider` Trait (`steadloop-providers`)
Uniform execution contract implemented by every provider adapter:

- `detect(&self) -> ProviderDetection`
- `health(&self) -> ProviderHealth`
- `list_models(&self) -> Result<Vec<ModelInfo>>`
- `execute(&self, req: ExecutionRequest, cancel: CancellationToken) -> Result<AgentResult>`
- `cancel(&self, execution_id: ExecutionId) -> Result<()>`

### Normalized `AgentResult`
Every provider returns the same structured result regardless of underlying CLI output format:

- `execution_id: ExecutionId`
- `provider: ProviderId`
- `model: String`
- `status: ExecutionStatus`
- `output: String`
- `changed_files: Vec<PathBuf>`
- `test_results: Option<TestSummary>`
- `error_kind: Option<FailureKind>`
- `usage_metadata: Option<UsageMetadata>`
- `checkpoint: Option<CheckpointRef>`
- `duration: Duration`

---

## 4. Verified Local CLI Integration Notes

Steadloop uses only officially supported CLI flags and subcommands—never browser automation, cookie extraction, or private APIs. The following behaviors were verified against the local CLIs on macOS:

### Claude Code (`claude 2.1.308`)
- **Non-interactive execution**: `claude -p "<prompt>"` (or `--print`), with `--permission-mode`, `--model`, `--allowed-tools`, `--add-dir`, `--append-system-prompt`, and `--mcp-config`.
- **Failure detection**: Supports the `StopFailure` hook exposing `rate_limit`, `authentication_failed`, and `billing_error`.
- **Critical subscription pitfall**: **Never pass `--bare` in subscription mode.** Per `claude --help`, `--bare` skips OAuth and keychain reads and strictly requires `ANTHROPIC_API_KEY` or `apiKeyHelper`, which would violate subscription-only execution.

### Google Antigravity (`agy 1.6.4`)
- **Non-interactive execution**: `agy -p "<prompt>"` (or `--print`), supporting `--output-format json` or `stream-json`, `--model`, `--effort` (`none|low|medium|high|xhigh|max`), `--print-timeout`, `--add-dir`, `--sandbox`, and `--disable-slash-commands`.
- **Discovery & health**: Official subcommands `agy models`, `agy usage`, and `agy mcp` for model discovery, quota inspection, and MCP configuration.

### OpenAI Codex (`codex-cli 0.163.0`, Planned P2)
- **Non-interactive execution**: `codex exec` for headless runs, `codex mcp` for host MCP management, and `codex doctor` for health/auth diagnostics.

---

## 5. Planned Rust Workspace Layout

Crates are added incrementally as each phase is implemented—avoid creating empty placeholder crates up front:

```text
steadloop/
├── Cargo.toml
├── crates/
│   ├── steadloop-core/        # Domain types, state machines, errors, config
│   ├── steadloop-storage/     # SQLite + SQLx migrations, transactional stores
│   ├── steadloop-worktree/    # Git worktree lifecycle, diff & dirty-repo checks
│   ├── steadloop-providers/   # AgentProvider trait, Claude, Antigravity, Mock
│   ├── steadloop-router/      # Capability registry, policies, billing guard
│   ├── steadloop-runtime/     # Task scheduler, checkpointing, failover, recovery
│   ├── steadloop-api/         # Local IPC / HTTP service contract
│   ├── steadloop-daemon/      # steadloopd process, signals, startup reconciliation
│   ├── steadloop-mcp/         # MCP server (STDIO + Streamable HTTP)
│   ├── steadloop-cli/         # Clap CLI (human & JSON output)
│   ├── steadloop-tui/         # Ratatui + Crossterm control center (P1)
│   └── steadloop-hosts/       # Reversible HostIntegration installers (P1)
├── migrations/
├── docs/
└── tests/
```

---

## 6. Routing, Capabilities & Billing Guard

### Abstract Roles
Callers specify a role rather than a model or provider:
`planner` | `architect` | `coder` | `debugger` | `reviewer` | `tester` | `researcher` | `integrator`

### Routing Policies (`steadloop-router`)
- `BALANCED` *(default)*: Distributes work across available subscriptions by capability (e.g., Claude for architecture, planning and code changes, Antigravity for review and research when both are active).
- Roles that change code (`coder`, `debugger`, `tester`, `integrator`) go to an agent that can run tests. Antigravity can't run commands unattended, and an added agent only can with `shell_commands = "allow"`. Agents that can't are the last choice for these roles under every policy except `PREFER_ANTIGRAVITY`.
- `PREFER_CLAUDE` / `PREFER_ANTIGRAVITY`: Prefers the named provider, failing over only when unavailable.
- `BEST_AVAILABLE`: Selects the highest-capability available model across active providers.
- `LOWEST_ESTIMATED_COST`: Selects the lightest suitable model for routine tasks.
- `FAILOVER_ONLY`: Uses secondary providers strictly on primary failure.

### Subscription-Only Billing Guard
```toml
[billing]
mode = "subscription_only"
allow_api_fallback = false
```
When `allow_api_fallback = false`, adapters must not fall back to pay-per-token API keys (e.g., `ANTHROPIC_API_KEY`) if subscription auth is missing or rate-limited.

---

## 7. Stable Public MCP Contract (`steadloop-mcp`)

The v0.1 MCP surface exposes provider-agnostic task orchestration tools:

| Tool | Purpose |
| :--- | :--- |
| `steadloop_status` | Daemon health, queue summary, active executions |
| `steadloop_provider_health` | Current availability state and cooldowns for configured providers |
| `steadloop_submit_task` | Submit a task with role, capability hints, repo path, and acceptance criteria |
| `steadloop_get_task` | Retrieve task state, current owner, and latest checkpoint |
| `steadloop_wait_for_task` | Block/poll until a task reaches a terminal or review-required state |
| `steadloop_list_tasks` | Filter and list tasks by status or project |
| `steadloop_resume_task` | Resume a paused, blocked, or failed task from its latest checkpoint |
| `steadloop_cancel_task` | Cancel a queued or running task cleanly |
| `steadloop_get_execution_history` | Inspect provider attempts, models used, durations, and handoffs |
| `steadloop_get_artifacts` | Retrieve changed files, diff summaries, and test results |

---

## 8. Security, Isolation & Recursion Protection

- **Workspace isolation**: Each task runs in a dedicated Git worktree and branch (`steadloop/<task-id>`). Dirty source repositories are detected before branching, and unreviewed changes are never auto-merged.
- **Local IPC security**: `steadloop-api` binds only to a user-owned Unix domain socket or loopback address with a locally generated auth token.
- **Credential hygiene**: Secrets are never stored in SQLite or written to logs; sensitive tokens are redacted in execution logs and diagnostics.
- **Permission boundaries**: Dangerous auto-approval flags (`--dangerously-skip-permissions`) are never enabled by default. Each adapter passes the narrowest documented permission that lets an unattended run edit files in its worktree:

  | CLI | Flag | What it allows |
  | :--- | :--- | :--- |
  | Claude Code | `--permission-mode acceptEdits` | File edits in the working directory. |
  | Claude Code | `--settings` with its Bash sandbox and auto-allow on | Sandboxed shell commands, such as builds and tests. They write only to the working directory and a temp directory, and reach only hosts that the user allowed. Leaving the sandbox needs approval, so it is denied. Where the sandbox is unavailable (Linux without `bubblewrap` and `socat`), commands that need approval stay denied. |
  | Codex | `--sandbox workspace-write` | Edits and sandboxed commands that write only to the working directory and temp directories. |
  | Antigravity | `--mode accept-edits` | File edits in the workspace. A denied shell command ends the run, so the adapter tells the agent to use only its file tools. |

  Agents added with a file have no flag of their own. `AcpAdapter` answers their permission requests instead: edits inside the worktree are allowed once, shell commands follow `shell_commands`, and anything unclear is refused. Agents that do not ask are not limited.

  Rules in the user's own CLI settings still apply. A sandbox limits accidents, not a determined attacker: Claude Code's documentation says that its sandbox is not a security boundary.
- **Recursion protection**: When Steadloop spawns a provider CLI to execute a task, it passes an empty/restricted MCP config and sets `STEADLOOP_DELEGATION_DEPTH`. The `steadloop` CLI and its MCP server refuse to submit, resume or hand off tasks when they inherit that variable, so a worker agent cannot set off a chain of tasks. Codex does not pass its environment on to MCP servers, so this check does not cover its MCP tools.
