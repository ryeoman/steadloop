# Security Policy

## Local-First Security Model

Steadloop is designed to run locally on a developer's workstation with strict isolation and billing boundaries:

- **Loopback-only API**: `steadloopd` binds exclusively to `127.0.0.1` (default port `47821`) and requires a randomly generated bearer token stored at `~/.steadloop/auth.token` with `0600` permissions.
- **Subscription-only billing guard**: When `billing.allow_api_fallback = false` (the default), Steadloop strips pay-per-token API keys (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`) from child provider environments so subscription quotas cannot silently fall back to paid API billing.
- **Recursion protection**: Delegated provider executions receive an incremented `STEADLOOP_DELEGATION_DEPTH` and an empty MCP config so worker agents cannot recursively invoke Steadloop beyond `max_delegation_depth`.
- **Workspace & permission safety**: Every task runs in an isolated Git worktree (`steadloop/<task-id>`). Steadloop never auto-merges unreviewed changes into the base branch and never enables `--dangerously-skip-permissions` by default. Unattended runs may edit files only: Claude Code gets `--permission-mode acceptEdits`, Codex gets `--sandbox workspace-write` and Antigravity gets `--mode accept-edits`. Permission rules in your own CLI settings still apply on top.
- **Project checks run agent-written code**: If you set a setup or check command for a project, Steadloop runs it in the task's worktree with your user's permissions and outside the agents' sandboxes, before you have reviewed the changes. A check such as `npm test` executes whatever the agent wrote. Nothing runs unless you set a command. Agents can't set one through MCP. Set the command to run in a container if you need isolation. The pay-per-token API keys above are removed from its environment too.
- **Copied files are readable by agents**: If you list ignored files such as `.env` for a project, Steadloop copies them into each task's worktree, where agents and the check command can read them and may send their contents to the agent's provider. List only development secrets. Nothing is copied unless you list it, and agents can't change the list through MCP. Steadloop refuses files that git doesn't ignore, but an agent could still copy a value into a tracked file, so look for that in review. The copies are deleted with the worktree. Steadloop doesn't remove pay-per-token API keys from these files.
- **Credential hygiene**: Secrets and tokens are never stored in SQLite.

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `0.1.x` | Yes |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report security issues privately via GitHub Security Advisories on `ryeoman/steadloop` (or contact the maintainer directly) with:
- A clear description of the vulnerability and affected component
- Steps to reproduce or a minimal proof of concept
- Potential impact (e.g., privilege escalation, credential leakage, unintended API billing, or arbitrary command execution)

We will acknowledge receipt promptly and coordinate a fix before public disclosure.
