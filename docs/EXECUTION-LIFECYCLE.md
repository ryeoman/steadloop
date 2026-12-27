# Steadloop — Execution Lifecycle, Failover & Recovery

The core promise of Steadloop is that **a task outlives the agent executing it**. Because AI coding tools do not expose transferable internal conversation memory across vendors, Steadloop achieves continuity by externalizing all durable state into **SQLite** and **isolated Git worktrees**.

---

## 1. Task State Machine

Every task transitions through explicit, SQLite-transactional states. Each task holds an **idempotency key** and at most one **active execution lease** (`lease_owner`, `lease_expires_at`) to guarantee that two providers never execute the same task simultaneously.

```mermaid
stateDiagram-v2
    [*] --> PENDING
    PENDING --> PLANNING : "Needs decomposition"
    PENDING --> ASSIGNED : "Provider selected"
    PLANNING --> ASSIGNED : "Plan ready"
    ASSIGNED --> RUNNING : "Lease acquired"
    RUNNING --> CHECKPOINTING : "Limit / Error / Preempt / Checks failed"
    RUNNING --> REVIEW_REQUIRED : "Execution succeeded, checks passed or repair tries used up"
    RUNNING --> BLOCKED : "Setup failed, or clean exit without file changes"
    RUNNING --> CANCELLED : "User cancelled"
    CHECKPOINTING --> HANDOFF : "Checkpoint saved"
    CHECKPOINTING --> BLOCKED : "Fatal or no provider"
    HANDOFF --> ASSIGNED : "Routed to next provider"
    HANDOFF --> BLOCKED : "All providers unavailable"
    BLOCKED --> PENDING : "Provider recovered / User resumed"
    REVIEW_REQUIRED --> COMPLETED : "Approved / Merged by human"
    REVIEW_REQUIRED --> ASSIGNED : "Changes requested"
    REVIEW_REQUIRED --> FAILED : "Rejected"
    COMPLETED --> [*]
    CANCELLED --> [*]
    FAILED --> [*]
```

### State Definitions

| State | Meaning |
| :--- | :--- |
| `PENDING` | Queued and waiting for routing. |
| `PLANNING` | Being decomposed into actionable steps/subtasks. |
| `ASSIGNED` | Matched to a specific provider/model; awaiting process launch. |
| `RUNNING` | An agent, or one of the project's own commands, is executing in an isolated Git worktree with an active lease. |
| `CHECKPOINTING` | Execution stopped mid-flight; inspecting worktree and persisting `HandoffContext`. |
| `HANDOFF` | Ready to be picked up by another provider from the saved checkpoint. |
| `REVIEW_REQUIRED` | Worker reported completion; awaiting human/orchestrator review of diff and tests. |
| `COMPLETED` | Accepted and finalized. |
| `BLOCKED` | Cannot proceed (e.g., all providers unavailable, auth required, or retry budget exhausted). |
| `CANCELLED` | Stopped by user request. |
| `FAILED` | Terminal failure after exhausting policy bounds or encountering an unrecoverable task error. |

---

## 2. Provider Health State Machine

Steadloop tracks each provider's availability independently in SQLite so outages or rate limits are respected across daemon restarts:

| State | Meaning & Behavior |
| :--- | :--- |
| `AVAILABLE` | Healthy and eligible for routing. |
| `DEGRADED` | Experiencing intermittent transient errors; deprioritized behind healthy providers. |
| `RATE_LIMITED` | Subscription quota/rate limit hit; placed in cooldown until the time the CLI gave for the reset, or for `rate_limit_cooldown_secs` (5 minutes by default) if it gave none. A cooldown lasts at least 30 seconds. |
| `AUTH_REQUIRED` | Authentication failed or expired; excluded from routing until user re-authenticates and `health` check passes. |
| `UNAVAILABLE` | CLI missing, disabled manually, or out of credits. A missing CLI becomes available again at the next health check that finds it; see [Finding the agent CLIs](USAGE.md#finding-the-agent-clis). |
| `UNKNOWN` | Initial state before first health probe. |

The reset time comes from Claude Code's `rate_limit_event`, or from the error message of Codex and Antigravity. Times that have passed or are more than 31 days away are ignored. If a limit ends early, for example after buying credits, reset the provider's health to use it at once.

A provider is checked again automatically once `cooldown_until` has passed, so an exhausted provider is not retried before then.

---

## 3. Failure Classification Matrix

Not every failure means a subscription limit. Steadloop classifies every non-zero exit or hook event before deciding whether to retry, fail over, or block:

| Failure Kind | Detection Signals | Provider State Impact | Action |
| :--- | :--- | :--- | :--- |
| `RATE_LIMIT` | Claude `rate_limit`, HTTP 429, or a usage limit / quota message from the CLI | `RATE_LIMITED` + cooldown | Checkpoint partial work -> `HANDOFF` to next available provider |
| `AUTH_ERROR` | `authentication_failed`, HTTP 401, or a login message from the CLI | `AUTH_REQUIRED` | Checkpoint -> `HANDOFF` if another provider exists, else `BLOCKED` + notify user |
| `BILLING_ERROR` | `billing_error`, HTTP 402, or an out-of-credits message from the CLI | `UNAVAILABLE` | Enforce subscription-only guard (no API fallback) -> `HANDOFF` or `BLOCKED` |
| `TRANSIENT_NETWORK` | HTTP 5xx, overload, DNS, refused or reset connection | `DEGRADED` (on repeat) | Exponential backoff retry on same provider up to `max_transient_retries`; then `HANDOFF` |
| `CLI_CRASH` | Unexpected signal / non-zero crash without rate-limit | `DEGRADED` | Checkpoint worktree -> retry once or `HANDOFF` |
| `TIMEOUT` | Execution exceeded configured `print-timeout` / step timeout | Unchanged | Terminate process cleanly -> checkpoint -> `HANDOFF` or `BLOCKED` |
| `MODEL_UNAVAILABLE` | Requested model not enabled on account | Unchanged | Re-route to fallback model on same provider or `HANDOFF` |
| `CONTEXT_EXHAUSTED` | Context window limit reached | Unchanged | Checkpoint -> summarize diff/remaining steps -> `HANDOFF` (fresh context) |
| `TOOL_OR_TASK_FAILURE` | Code/test failure reported by agent | `AVAILABLE` | Do **not** blame provider; record result -> `REVIEW_REQUIRED` or bounded retry |

Only errors reported by the CLI itself count. Text from the agent, its commands and their output is never searched, so an agent that writes about a `429` does not start a cooldown. The sources, in order:

1. **Structured error in the output stream**: Claude's `error` category and `api_error_status`, Codex's `turn.failed`, Antigravity's result `error` (or its `AGY_ERROR` line on stderr). An error that the run recovered from is dropped.
2. **stderr**, only when the agent never started, such as a missing login. Warnings and log lines are skipped.
3. **Exit status**: ended by a signal is `CLI_CRASH`, any other failure is `TOOL_OR_TASK_FAILURE`.

---

## 4. Checkpoint & Cross-Provider Handoff Protocol

A checkpoint is a structured snapshot stored in SQLite (`checkpoints` table) alongside the intact Git worktree. **Steadloop never discards partial changes on failover.**

### What a Checkpoint Contains
- `task_id`, `attempt_number`, `previous_provider`, `previous_model`
- `worktree_path`, `branch_name`, `base_commit_sha`
- `git_status` (modified, staged, untracked files)
- `git_diff_summary` (`git diff --stat` + bounded patch excerpt)
- `completed_summary` (why the run stopped, and the steps that agents reported as done)
- `remaining_work` (the next step, and the acceptance criteria not reported as met)
- `progress` (see below)
- `failure_kind` and sanitized error summary

### Progress
An agent that hits a limit cannot be asked for a summary, so `progress` is worked out from the task's recorded events across all attempts:

- `completed_steps` and `criteria` come from notes that the prompt asks every agent to write as it works: `STEADLOOP DONE: <step>`, `STEADLOOP CRITERION <number> MET: <how checked>` and `STEADLOOP CRITERION <number> NOT MET: <what is missing>`. They are the agent's claims, and the next agent is told so. A follow-up from the user resets the criteria to `unreported`.
  When a task reaches `REVIEW_REQUIRED`, `last_error` names the criteria that were not reported as met, and the task's details list every criterion with its status.
- `last_test_results` holds the last run of each distinct test command (at most five) with its outcome, its totals if the runner's output was recognized (a run without any tests is `unknown`, not `passed`), and `edited_since` if an agent edited files with an edit tool afterwards. Edits made through shell commands are not detected.
- `last_message` is the end of the last working agent's reply.

- `last_check` is the last run of the project's check command by Steadloop itself, with the end of its output. `last_setup` is the same for the setup command.

### Project Checks
A project can have a `setup_command` and a `check_command`. Both run while the task is `RUNNING`, so it can still be cancelled, paused or handed off. They are recorded as `check_started` and `check_finished` events.

The project's `copy_files` are copied into the worktree first, if they are missing there.

1. **Setup** runs before the agent if the worktree is new, or if the current setup command has not passed there yet. If it fails, the task is `BLOCKED` with `setup_failed`.
2. **Check** runs when an agent ends successfully and the task has changes. If it passes, the task goes to `REVIEW_REQUIRED`.
3. If it fails or times out, Steadloop saves a checkpoint and starts another attempt, with the same agent if that is available. This does not count as a handoff. There are at most `max_check_repairs` (2) of these since the user's last message.
4. The task goes to `REVIEW_REQUIRED` with the failure in `last_error` when the tries are used up, when an agent that saw the failure changed no files, or when the command could not be started (exit status 126 or 127).

### Mid-Task Failover Walkthrough (Claude -> Antigravity)
1. **Execution**: Claude Code is running Task T1 in worktree `.steadloop/worktrees/T1` on branch `steadloop/T1`. It has edited 3 files but hasn't finished tests.
2. **Interruption**: Claude hits a subscription `RATE_LIMIT` (`StopFailure` / exit status).
3. **Checkpoint (`RUNNING -> CHECKPOINTING`)**:
   - Steadloop stops/reaps the child process cleanly.
   - `steadloop-worktree` inspects the worktree (`git status`, `git diff --stat`) without resetting or discarding any files.
   - `steadloop-runtime` writes a durable `Checkpoint` row and marks `claude` as `RATE_LIMITED` until `cooldown_until`.
4. **Routing (`CHECKPOINTING -> HANDOFF -> ASSIGNED`)**:
   - `steadloop-router` selects `antigravity` (`AVAILABLE`) and resolves an appropriate model for the task's role and complexity.
5. **Continuation (`ASSIGNED -> RUNNING`)**:
   - Steadloop constructs a continuation prompt containing: the original task & acceptance criteria, the checkpoint's progress, the list of already-modified files, and explicit instructions: *"Inspect the current Git diff in this worktree first. Do not redo completed work or discard existing changes. Continue only the remaining unfinished work and run verification."*
   - `agy -p` executes inside the exact same worktree.
6. **Completion (`RUNNING -> REVIEW_REQUIRED`)**:
   - Antigravity finishes the remaining implementation and tests, returning a normalized `AgentResult` for human/orchestrator review.

The reverse direction (**Antigravity -> Claude**) follows the exact same protocol.

---

### Dependent Tasks
A task with `depends_on` waits until a person approved every task it depends on. Its worktree then starts from the base branch plus the work of those tasks in the same repository, merged or not, including uncommitted files. Their worktrees and branches are not changed. The starting commit is kept in `refs/steadloop/start/<task-id>` until the task's branch is deleted.

- Work that is already in the base branch adds nothing.
- If the work conflicts, the task is `BLOCKED` with `dependency_conflict` before an agent starts. Merge the finished tasks, then resume it.
- Merging a dependent task also merges the unmerged work it was built on. The integration check warns about that.

---

## 5. Daemon Crash & Restart Recovery

If `steadloopd` is killed or the machine restarts while tasks are in flight:

1. On startup, `steadloopd` scans SQLite for any task in `RUNNING` or `CHECKPOINTING` whose `lease_expires_at` has passed or whose recorded worker PID is no longer alive.
2. For each interrupted task, Steadloop inspects the associated Git worktree to capture any partial edits into a recovery checkpoint.
3. The task transitions atomically to `HANDOFF` (if a provider is available) or `BLOCKED` (if manual attention is needed), preserving all work without duplicating execution.

---

## 6. All-Providers-Unavailable Behavior

If every configured provider is `RATE_LIMITED`, `AUTH_REQUIRED`, or `UNAVAILABLE`:
- Queued and handed-off tasks remain safely persisted in SQLite (`PENDING` / `BLOCKED`) with their worktrees intact.
- `steadloop status`, `steadloop tui`, and `steadloop_status` (MCP) clearly report which providers are blocked and when the earliest cooldown expires.
- As soon as a cooldown expires and a health check succeeds (or a user re-authenticates), the scheduler automatically resumes dispatching queued work.
