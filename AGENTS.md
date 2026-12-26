# Steadloop — Agent Instructions

Steadloop is a standalone, local-first, provider-agnostic **agent continuity runtime** written in Rust (`steadloopd` daemon, SQLite state, isolated Git worktrees, MCP server, CLI, and Tauri v2 desktop GUI).

> **Agents change. Work continues.**

---

## Brand & Design System (*Luminous Continuity*)

All UI, icon, terminal, and documentation changes must follow **[docs/DESIGN-GUIDELINES.md](docs/DESIGN-GUIDELINES.md)**:

- **Palette**: Cosmic Indigo canvas (`#0B0D17` / `#0E111F` / `#131728`), **Teal-forward UI** (`--accent` + `--accent-fg` for primary actions and active continuity), and **Violet Iris** (`--brand-iris: #818CF8`, `--border-focus`) for brand moments and focus rings.
- **No hardcoded brand hexes in React components**: Always use CSS custom properties from `crates/steadloop-gui/src/styles/tokens.css`, and pair `--accent` fills with `var(--accent-fg)` for WCAG contrast in both dark and light themes.
- **Brand Mark**: Always use `<SteadloopMark />` (`crates/steadloop-gui/src/components/SteadloopMark.tsx`) for the Steadloop identity—never substitute generic Lucide icons.
- **CLI Styling**: Any ANSI color in `crates/steadloop-cli` must use `CliStyle` (gated on `std::io::stdout().is_terminal()` and `NO_COLOR` unset) and never alter `--json` or piped output.

---

## Core Engineering Invariants

1. **Subscription-only billing guard**: `billing.mode = "subscription_only"` and `allow_api_fallback = false` are strict defaults. Never silently fall back to paid API credentials when a subscription is exhausted.
2. **No unreviewed auto-merge**: Tasks run in isolated Git worktrees and stop at `REVIEW_REQUIRED`—never automatically merge into the base branch.
3. **Keep auth tokens in Rust**: `Authorization: Bearer <token>` stays in `steadloop-api::ApiClient` and Tauri Rust backend; never expose tokens to the webview or `localStorage`.

---

## Verification Commands

- **Rust workspace tests**: `cargo test`
- **CLI tests**: `cargo test -p steadloop-cli`
- **GUI typecheck & production build**: `npm --prefix crates/steadloop-gui run build`
