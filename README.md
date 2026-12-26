<p align="left">
  <img src="docs/media/steadloop-mark.svg" alt="Steadloop" width="44" height="44" align="absmiddle" />
</p>

# Steadloop

> **Agents change. Work continues.**

A standalone, local-first, provider-agnostic **agent continuity runtime** written in Rust. Steadloop decouples software development tasks from any single AI coding agent or subscription so work survives rate limits, outages, and session boundaries.

![Steadloop Overview](docs/media/steadloop-overview.png)

---

## Usage Walkthrough (24s Video)

> **Watch the full MP4:** [docs/media/steadloop-usage.mp4](docs/media/steadloop-usage.mp4)

![Steadloop Usage Walkthrough](docs/media/steadloop-usage.gif)

---

## Why Steadloop?

- **Continuity over sessions**: Tasks are durable state machines backed by SQLite and isolated Git worktrees. If one provider hits a limit mid-task, Steadloop checkpoints partial work and hands off only the unfinished work to another provider.
- **Live agent session visibility**: Watch in-flight execution in real time across Claude Code, Antigravity, and Codex via a normalized timeline of tool calls, thinking blocks, assistant output, token usage, and handoffs—plus copyable native CLI resume commands.
- **Host vs. Provider separation**: AI coding apps (Claude Code, Antigravity, Codex, generic MCP clients) connect over a stable **MCP** contract using abstract roles (`planner`, `coder`, `reviewer`, `tester`)—without knowing which underlying CLI or model executes the task.
- **Subscription-first routing**: Optimizes across your active subscriptions (`claude`, `agy`, `codex`) and enforces explicit subscription-only billing policies—never silently falling back to paid API billing.
- **One engine, three interfaces**:
  - **Desktop GUI** (`Steadloop.app` / `crates/steadloop-gui`) — Self-contained Tauri v2 control center that bundles the `steadloop` daemon sidecar (no separate CLI install required)
  - **MCP** (`steadloop mcp serve`) — Universal integration contract for AI hosts
  - **CLI** (`steadloop`) — Scriptable automation interface (`tasks watch`, `status`, `doctor`)

---

## Quickstart

See the full beginner-friendly guide in **[How to Use Steadloop (docs/USAGE.md)](docs/USAGE.md)**.

### Desktop App (Self-Contained)

Download `Steadloop` (`.dmg` / `.deb` / `.AppImage`) from GitHub Releases—it bundles the `steadloop` daemon sidecar and starts it automatically on launch. Or build it from source:

```bash
npm --prefix crates/steadloop-gui ci
npm --prefix crates/steadloop-gui run tauri:build
```

### CLI & Daemon

```bash
# Build the CLI/daemon
cargo build --release --bin steadloop

# Check detected providers and AI hosts
./target/release/steadloop doctor

# Start the persistent local daemon
./target/release/steadloop daemon start

# Stream live events for a running task
./target/release/steadloop tasks watch <task-id>

# Install Steadloop MCP into detected AI hosts (Claude Code, Antigravity, Codex)
./target/release/steadloop integration install --host all --scope user

# Launch the desktop GUI
./target/release/steadloop gui
```

---

## Documentation

- **[How to Use Steadloop](docs/USAGE.md)** — Quickstart, failover walkthrough, MCP tools, CLI cheat sheet, and Desktop GUI guide
- [Product Definition & Requirements](docs/PRODUCT.md)
- [Brand & Design Guidelines](docs/DESIGN-GUIDELINES.md)
- [System Architecture](docs/ARCHITECTURE.md)
- [Execution Lifecycle, Failover & Recovery](docs/EXECUTION-LIFECYCLE.md)

---

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
