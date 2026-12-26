# Contributing to Steadloop

Thank you for your interest in contributing to **Steadloop**!

## Development Setup

1. Install the Rust stable toolchain (`1.85+` / edition 2024) via [rustup](https://rustup.rs/).
2. Clone the repository:
   ```bash
   git clone https://github.com/ryeoman/steadloop.git
   cd steadloop
   ```
3. Run the full test suite (all failover tests use `MockProvider` and never consume real subscription quotas):
   ```bash
   cargo test --workspace
   ```

## Workspace Structure

- `crates/steadloop-core` — Domain types, state machines, errors, and configuration
- `crates/steadloop-storage` — SQLite (WAL) persistence, idempotency, and execution leases
- `crates/steadloop-worktree` — Isolated per-task Git worktree management
- `crates/steadloop-providers` — `AgentProvider` trait, CLI adapters (`claude`, `agy`, `codex`), and `MockProvider`
- `crates/steadloop-router` — Capability/role-based model selection and routing policies
- `crates/steadloop-runtime` — Execution loop, checkpointing, failover, parallel dispatch, and startup recovery
- `crates/steadloop-api` — Loopback Axum HTTP server and typed `ApiClient`
- `crates/steadloop-hosts` — Reversible MCP host integrations (`claude-code`, `antigravity`, `codex`, `generic-mcp`)
- `crates/steadloop-mcp` — STDIO JSON-RPC 2.0 MCP server
- `crates/steadloop-tui` — Ratatui + Crossterm terminal control center
- `crates/steadloop-cli` — `steadloop` binary entrypoint and daemon service installers

## Pull Request Checklist

Before opening a pull request, please ensure all checks pass locally:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Keep commits small, focused, and written with conventional commit prefixes (`feat:`, `fix:`, `docs:`, `chore:`, `test:`).
- Never commit API keys, bearer tokens, or test fixtures that require live paid credentials.
- Preserve the core invariant: **never auto-merge unreviewed changes and never silently fall back to paid API billing**.
