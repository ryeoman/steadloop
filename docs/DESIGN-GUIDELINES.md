# Steadloop Design Guidelines — *Luminous Continuity*

> **Agents change. Work continues.**  
> Authoritative brand, UI, and CLI design system for **human designers/engineers** and **AI coding agents**.

---

## 1. Brand Essence & Visual Metaphor

Steadloop is a standalone, local-first **agent continuity runtime** written in Rust. Its visual identity—**Luminous Continuity**—expresses one core guarantee:

- **Steady Starlight Core (`#F8FAFC`)** — Durable local state (SQLite checkpoints + isolated Git worktrees) that never drops progress.
- **Interlocking Orbital Rings (`#818CF8` + `#2DD4BF`)** — Execution providers (`claude`, `agy`, `codex`) rotating in and out seamlessly around the task without breaking momentum.

---

## 2. Two-Tier Icon & Logo System

| Tier | Context | Size Range | Source Asset | Rules |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 1 · Dimensional App Icon** | macOS Dock, Windows `.ico`, Linux desktop, GitHub Releases | `64px – 1024px` | `crates/steadloop-gui/src-tauri/icons/app-icon-source.svg` (bundled via `tauri icon`) | Full-bleed `#0B0D17` canvas with ~15% safe padding; OS/Tauri applies the squircle mask. |
| **Tier 2 · Flat Vector Mark (Color)** | GUI sidebar, browser/window favicon, README header | `18px – 48px` | `crates/steadloop-gui/src/components/SteadloopMark.tsx` (`variant="color"`), `docs/media/steadloop-mark.svg` | Crisp 2-orbit (`-32°` / `+32°`, `strokeWidth="5.5"`) + solid core (`r="5"`). Zero blur filters. |
| **Tier 2 · Flat Vector Mark (Mono)** | 16px tray/menu-bar, monochrome docs, CLI headers | `16px – 32px` | `SteadloopMark.tsx` (`variant="mono"`), `crates/steadloop-gui/public/steadloop-mark-mono.svg` | Uses `currentColor` only. Never apply gradients or drop shadows at `<= 24px`. |

### Logo Do / Don't
- **Do** keep at least `25%` of the mark's width as clearspace around lockups.
- **Do** pair the mark with lowercase or title-case geometric sans (`Steadloop` / `steadloop`).
- **Don't** stretch, rotate, or recolor the two orbits into provider-specific brand palettes.
- **Don't** render blur/glow filters in `<= 48px` UI chrome.

---

## 3. Color System & Semantic Tokens

Steadloop uses a **Teal-forward UI, Iris-as-brand-accent** hierarchy:
- **Aurora Teal (`--accent` / `#2DD4BF`)** signals active continuity, running state, and primary interactive actions.
- **Violet Iris (`--brand-iris` / `#818CF8`)** signals Steadloop brand moments, focus rings (`--border-focus`), and diff hunks.
- **Provider Neutrality**: Reserve `--green`, `--amber`, `--purple`, and `--red` strictly for semantic health/status (`AVAILABLE`, `RATE_LIMITED`, `HANDOFF`, `FAILED`), never as decorative chrome.

### Dark Theme (`:root, [data-theme="dark"]`)

| Token | Value | Role & Contrast Pairing |
| :--- | :--- | :--- |
| `--bg-app` | `#0b0d17` | Cosmic indigo application canvas |
| `--bg-sidebar` | `#0e111f` | Sidebar navigation surface |
| `--bg-panel` | `#131728` | Cards, modals, elevated inspector panes |
| `--bg-surface` | `#1a2036` | Interactive controls, secondary buttons, badges |
| `--bg-surface-hover` | `#212842` | Hover state for `--bg-surface` |
| `--bg-surface-active` | `#273050` | Selected task/item surface |
| `--bg-input` | `#080a12` | Form inputs and search fields |
| `--bg-code` | `#070911` | Terminal / code blocks |
| `--border-subtle` | `#1e2438` | Hairline dividers |
| `--border-default` | `#2a324d` | Default card and control borders |
| `--border-strong` | `#3b466b` | Hover/active borders |
| `--border-focus` | `#818cf8` | Keyboard focus ring (Violet Iris) |
| `--text-primary` | `#f8fafc` | Primary headings and body copy |
| `--text-secondary` | `#94a3b8` | Supporting labels and metadata |
| `--text-muted` | `#64748b` | Disabled / low-emphasis timestamps |
| `--accent` | `#14b8a6` | Primary button fill (pair with `--accent-fg`) |
| `--accent-hover` | `#2dd4bf` | Primary button hover fill |
| `--accent-soft` | `rgba(45, 212, 191, 0.14)` | Active pill / selection tint |
| `--accent-text` | `#2dd4bf` | Inline accent links and active labels |
| `--accent-fg` | `#0b0d17` | Text/icon on `--accent` (high WCAG contrast) |
| `--brand-iris` | `#818cf8` | Brand mark orbit & focus accent |
| `--brand-iris-soft` | `rgba(129, 140, 248, 0.15)` | Brand badge container background |

### Light Theme (`[data-theme="light"]`)

| Token | Value | Role & Contrast Pairing |
| :--- | :--- | :--- |
| `--bg-app` | `#f8fafc` | Alabaster application canvas |
| `--bg-sidebar` | `#f1f5f9` | Sidebar navigation surface |
| `--bg-panel` | `#ffffff` | Cards, modals, elevated inspector panes |
| `--bg-surface` | `#f1f5f9` | Secondary controls and badges |
| `--bg-surface-active` | `#ccfbf1` | Selected task/item surface |
| `--border-focus` | `#6366f1` | Keyboard focus ring (Iris 500) |
| `--accent` | `#0f766e` | Primary button fill (5.4:1+ contrast with `#ffffff`) |
| `--accent-hover` | `#115e59` | Primary button hover fill |
| `--accent-soft` | `rgba(13, 148, 136, 0.12)` | Active pill / selection tint |
| `--accent-text` | `#0d9488` | Inline accent links and active labels |
| `--accent-fg` | `#ffffff` | Text/icon on `--accent` |
| `--brand-iris` | `#6366f1` | Brand mark orbit & focus accent |
| `--brand-iris-soft` | `rgba(99, 102, 241, 0.12)` | Brand badge container background |

---

## 4. Typography, Spacing & Component Rules

- **Sans Stack**: `-apple-system, BlinkMacSystemFont, "Inter", "Segoe UI", Roboto, sans-serif`
- **Mono Stack**: `"JetBrains Mono", "SF Mono", "Fira Code", Menlo, Monaco, monospace`
- **Telemetry & Counts**: Always apply `font-variant-numeric: tabular-nums` on task IDs, durations, token counts, and cooldown timers.
- **Primary Buttons**: `.btn-primary` MUST set `background: var(--accent)` and `color: var(--accent-fg)`—never hardcode `#ffffff` so both dark (`#0b0d17` on `#14b8a6`) and light (`#ffffff` on `#0f766e`) modes pass WCAG AA contrast.

---

## 5. CLI & Terminal Styling

Human-readable CLI output (`steadloop status`, `steadloop daemon status`, `steadloop doctor`) uses 24-bit ANSI truecolor accents **only** when `stdout` is an interactive TTY and `NO_COLOR` is unset:

- **Brand Header / Titles**: Bold Violet Iris `#818CF8` (`\x1b[1;38;2;129;140;248m`)
- **Online / Healthy / Active**: Bold Aurora Teal `#2DD4BF` (`\x1b[1;38;2;45;212;191m`)
- **Offline / Cooldown / Warning**: Amber `#F59E0B` (`\x1b[38;2;245;158;11m`)
- **Metadata / Secondary Labels**: Slate `#94A3B8` (`\x1b[38;2;148;163;184m`)
- **`--json` and Piped Output**: Must remain 100% free of ANSI escape codes.

---

## 6. AI Agent Specification (Machine-Readable)

When an AI coding agent modifies `crates/steadloop-gui`, `crates/steadloop-cli`, or documentation, follow this manifest and rule set:

```json
{
  "brand": "Steadloop",
  "theme": "Luminous Continuity",
  "tagline": "Agents change. Work continues.",
  "assets": {
    "appIconSource": "crates/steadloop-gui/src-tauri/icons/app-icon-source.svg",
    "tauriConfig": "crates/steadloop-gui/src-tauri/tauri.conf.json",
    "markComponent": "crates/steadloop-gui/src/components/SteadloopMark.tsx",
    "favicon": "crates/steadloop-gui/public/steadloop-mark.svg",
    "monoMark": "crates/steadloop-gui/public/steadloop-mark-mono.svg",
    "tokensCss": "crates/steadloop-gui/src/styles/tokens.css"
  },
  "palette": {
    "dark": {
      "bgApp": "#0b0d17",
      "bgSidebar": "#0e111f",
      "bgPanel": "#131728",
      "bgSurface": "#1a2036",
      "textPrimary": "#f8fafc",
      "accent": "#14b8a6",
      "accentText": "#2dd4bf",
      "accentFg": "#0b0d17",
      "brandIris": "#818cf8"
    },
    "light": {
      "bgApp": "#f8fafc",
      "bgPanel": "#ffffff",
      "textPrimary": "#0f172a",
      "accent": "#0f766e",
      "accentText": "#0d9488",
      "accentFg": "#ffffff",
      "brandIris": "#6366f1"
    }
  },
  "cliAnsi": {
    "iris": "\\x1b[1;38;2;129;140;248m",
    "teal": "\\x1b[1;38;2;45;212;191m",
    "amber": "\\x1b[38;2;245;158;11m",
    "muted": "\\x1b[38;2;148;163;184m"
  }
}
```

### Mandatory Agent Rules
1. **No hardcoded brand hexes in React components**: Always reference CSS custom properties from `tokens.css` (e.g., `var(--accent)`, `var(--accent-fg)`, `var(--brand-iris)`).
2. **Use `<SteadloopMark />` for brand identity**: Never substitute generic Lucide icons (`Layers`, `Circle`, etc.) for the Steadloop logo.
3. **Preserve `--accent` + `--accent-fg` pairing**: Any filled accent button or badge must use `var(--accent-fg)` for foreground text.
4. **Keep CLI machine-safe**: Any ANSI styling in `steadloop-cli` must gate on `stdout().is_terminal() && env::var_os("NO_COLOR").is_none()` and never alter `--json` output.
