# How to Use Steadloop

> **Agents change. Work continues.**

![Steadloop Overview](media/steadloop-overview.png)

**Watch the 24-second usage walkthrough:** [steadloop-usage.mp4](media/steadloop-usage.mp4)

![Steadloop Usage Walkthrough](media/steadloop-usage.gif)

---

## What Steadloop Does (30-Second Explanation)

Think of Steadloop like a **relay baton** for AI coding agents:

- **Without Steadloop**: If you start a task in Claude Code and hit a rate limit, or if Antigravity has an outage, your session stalls and you have to manually copy context into another tool.
- **With Steadloop**: You submit the task once. A lightweight Rust daemon (`steadloopd`) owns the task queue, an isolated Git worktree, and durable checkpoints in SQLite. If one AI subscription hits a limit mid-task, Steadloop saves the exact partial diff and hands off **only the unfinished work** to another available provider—without losing edits and without silently falling back to paid API billing.

---

## 5-Minute Quickstart

### 1. Build & Install

```bash
git clone https://github.com/ryeoman/steadloop.git
cd steadloop
cargo build --release
cargo install --path crates/steadloop-cli
```

### 2. Check Your Environment

Run `steadloop doctor` to verify which AI CLIs and hosts are detected on your machine:

```bash
steadloop doctor
```

Example output:
```text
Steadloop Doctor
  Daemon: OFFLINE
  Billing guard: SubscriptionOnly (api_fallback=false)
  Provider claude_code: Available (installed=true)
  Provider antigravity: Available (installed=true)
  Provider codex: Available (installed=true)
  Host claude-code: detected=true configured=false
  Host antigravity: detected=true configured=false
  Host codex: detected=true configured=false
```

### 3. Start the Persistent Daemon

```bash
steadloop daemon start
```

This starts `steadloopd` on `127.0.0.1:47821` with a local bearer token at `~/.steadloop/auth.token` and a SQLite database at `~/.steadloop/steadloop.db`.

#### Finding the agent CLIs

The daemon looks for `claude`, `agy` and `codex` on its `PATH`. The desktop app and login services start it without the folders that your shell adds, so the daemon then asks your login shell (`$SHELL`) for its `PATH` and also searches common install folders such as `~/.local/bin` and `/opt/homebrew/bin`. If a provider still shows `CLI not found in PATH`, start the daemon from a terminal where the CLI works.

### 4. Connect Your AI Apps (MCP)

Register Steadloop as an MCP server across all detected AI coding apps with one command:

```bash
# Preview the exact commands first
steadloop integration install --host all --scope user --dry-run

# Apply the integration
steadloop integration install --host all --scope user
```

### 5. Launch the TUI Control Center

```bash
steadloop tui
```

---

## How Automatic Mid-Task Failover Works

![Automatic Mid-Task Failover](media/steadloop-failover-flow.png)

1. **Isolated Workspace**: Steadloop creates a dedicated Git worktree at `.steadloop/worktrees/<task-id>` on branch `steadloop/<task-id>`. Your `main` branch is never touched directly.
2. **Checkpoint on Limit/Error**: If the active provider hits a rate limit (`429`) or auth failure mid-task, Steadloop captures `git status`, `git diff`, and changed files into SQLite without discarding anything.
3. **Continue Unfinished Work**: Steadloop routes the task to the next healthy provider with a handoff prompt telling it to inspect the existing diff and complete only what remains.
4. **Human Review**: Once tests pass, the task moves to `REVIEW_REQUIRED` so you can inspect the diff and merge on your terms.

> **Subscription-Only Guard:** By default, Steadloop strips pay-per-token API keys (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`) from child executions (`allow_api_fallback = false`) so you never accidentally incur API charges.

---

## Using Steadloop from Your AI Apps (MCP)

Once `steadloop integration install` is run, you can talk naturally inside Claude Code, Antigravity, or Codex:

- *"Use Steadloop to implement JWT middleware in this repo and wait for completion."*
- *"Check `steadloop_provider_health` and resume my blocked tasks."*
- *"Show me the artifacts and execution history for task `<id>`."*

### Available MCP Tools

| Tool | What It Does |
| :--- | :--- |
| `steadloop_status` | Daemon health, active/blocked task counts, and provider summary |
| `steadloop_provider_health` | Availability, cooldowns, and errors for each provider |
| `steadloop_submit_task` | Submit a task by role (`coder`, `planner`, `reviewer`, `tester`, etc.) |
| `steadloop_get_task` | Get task state, assigned provider/model, and latest checkpoint |
| `steadloop_wait_for_task` | Wait until a task reaches `REVIEW_REQUIRED`, `BLOCKED`, or a terminal state |
| `steadloop_list_tasks` | List all tasks tracked by Steadloop |
| `steadloop_resume_task` | Resume a `BLOCKED` task from its latest checkpoint |
| `steadloop_cancel_task` | Cancel a queued or running task |
| `steadloop_get_execution_history` | View every provider attempt, model used, and duration |
| `steadloop_get_artifacts` | Inspect changed files and diff summary in the task worktree |

---

## CLI Command Cheat Sheet

Add `--json` to any command for machine-readable output.

```bash
# Daemon lifecycle
steadloop daemon start | stop | status | run

# Submit & manage tasks
steadloop tasks submit --title "Add JWT auth" --prompt "Implement JWT middleware + tests" --repo . --role coder --wait
steadloop tasks list
steadloop tasks inspect <task-id>
steadloop tasks resume <task-id>
steadloop tasks cancel <task-id>

# Providers & execution history
steadloop providers health
steadloop providers disable claude_code
steadloop providers enable claude_code
steadloop executions list --task <task-id>

# Added agents
steadloop agents list
steadloop agents add opencode
steadloop agents check opencode

# Projects
steadloop project add my-app /path/to/repo --default-branch main
steadloop project set my-app --setup "npm ci" --check "npm test"
steadloop project list
steadloop project remove my-app
```

---

## Project Checks: Finished Means Tested

An agent can say that it is done when the work is broken. Give a project a **check command** and Steadloop runs it itself before a task reaches review. Set it with the CLI, or on the project's card in the desktop app:

```bash
steadloop project set my-app --setup "npm ci" --check "npm test"
steadloop project set my-app --setup ""   # an empty command removes it
steadloop project set my-app --copy .env --copy config/local.json
```

- **Setup** runs once in each new worktree, before the first agent starts. If it fails, the task is `BLOCKED` and no agent is started. Fix the command, then resume the task.
- **Copied files** are files that git ignores, such as `.env`, so a new worktree lacks them. Steadloop copies the listed ones from the repository before setup, if the worktree doesn't have them. It refuses a file that git doesn't ignore, because its contents would end up in the diff. The task log says what was copied or skipped. Agents can read the copies.
- **Check** runs in the worktree after an agent finishes with changed files. If it fails, its output goes back to an agent, at most twice. If it still fails, the task goes to review with the failure shown.
- The review shows **Checked by Steadloop** apart from **Claimed by the agent**.
- A project without a check command works as before, and the review says that Steadloop checked nothing.

Both run in `sh` with `CI=true` and without a terminal, and stop after 30 minutes. Join several commands with `&&`. Setup does not run again when an agent adds a dependency, so use a check such as `npm ci && npm test` if that matters. Change the limits with `check_timeout_secs` and `max_check_repairs` in `~/.steadloop/config.toml`.

The commands belong to the project that is registered for the task's repository. They run **outside** any agent's sandbox, with your user's permissions, on code that an agent just wrote. See [SECURITY.md](../SECURITY.md).

---

## Using the TUI (`steadloop tui`)

| Key | Action |
| :--- | :--- |
| `Tab` / `Shift+Tab` | Switch between **Dashboard**, **Tasks**, **Providers**, and **Executions** |
| `R` | Refresh live state from `steadloopd` |
| `Q` / `Esc` | Quit cleanly and restore terminal |

---

## How Steadloop Handles Different Subscription Setups

| Your Setup | What Steadloop Does |
| :--- | :--- |
| **Both Claude & Antigravity active** | Balances roles by capability and fails over automatically on rate limits |
| **Only Claude active** | Routes all roles to Claude without failing or needing config changes |
| **Only Antigravity active** | Routes all roles to Antigravity without depending on Claude |
| **Neither available temporarily** | Persists tasks & partial diffs in SQLite (`BLOCKED`), then resumes when a provider recovers |

---

## Adding Another Agent

Claude Code, Antigravity and Codex are built in. Any other agent that speaks the [Agent Client Protocol](https://agentclientprotocol.com) (ACP) can be added with a settings file.

There are ready-made files for OpenCode, GitHub Copilot and Gemini CLI. Install the agent and sign in to it first, then:

```bash
steadloop agents add opencode     # writes ~/.steadloop/agents/opencode.toml
steadloop agents check opencode   # starts it and checks the sign-in, without using quota
steadloop daemon stop && steadloop daemon start
```

For any other agent, write `~/.steadloop/agents/<id>.toml` yourself. The file name is the agent's id.

| Setting | Meaning |
| :--- | :--- |
| `name` | The agent's name. Required. |
| `command`, `args` | The program that speaks ACP: a name on `PATH`, or a full path. `command` is required. |
| `billing` | `"subscription"` or `"api"`. Required. An `"api"` agent stays off unless `billing.allow_api_fallback` is on. |
| `shell_commands` | `"deny"` (default) or `"allow"`. With `"deny"`, the agent can't run tests, so it is a last choice for tasks that change code. |
| `resume` | The command that continues a session by hand. Must contain `{session_id}`. |
| `silence_limit_secs` | How long the agent may make no progress while no tool is running, before the task moves to another agent. Default 180. |
| `[env]` | Extra environment variables for the agent. |
| `[without_shell]` | Extra `args` and `env` that hide the agent's shell tool. Used only while `shell_commands` is `"deny"`. Many agents end their run as soon as a command is refused, so set this if the agent can hide the tool. |

To pick models, add a `[models.<id>]` section to `~/.steadloop/config.toml`. The values must be ones that the agent offers.

- **Order**: added agents are used after the built-in ones, in alphabetical order.
- **Mistakes**: a file with a mistake is skipped. `steadloop agents list` says why.
- **Safety**: Steadloop approves edits inside the task's worktree and refuses the rest. It can only do that when the agent asks. An agent that does not ask can do anything that your account can, so check how it handles permissions before you add it. Even with an agent that asks, `shell_commands = "allow"` lets it run any command.
- **Billing**: Steadloop removes environment variables that end in `_API_KEY`, but can't see how the agent's own login is billed.
- **Usage limits**: some agents retry silently at a limit instead of reporting it. Steadloop then moves the task on after `silence_limit_secs`, without knowing when the limit resets.

---

## Troubleshooting & Clean Uninstall

- **Daemon won't respond**: Check `steadloop daemon status` and logs at `~/.steadloop/steadloopd.log`.
- **Provider shows `AUTH_REQUIRED`**: Re-authenticate in that CLI (`claude` login or `agy login`), then run `steadloop providers health`.
- **Cleanly remove MCP integrations**:
  ```bash
  steadloop integration uninstall --host all --scope user
  ```
