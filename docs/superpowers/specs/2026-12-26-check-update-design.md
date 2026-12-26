# Steadloop — Check Update Design Specification

> **Agents change. Work continues.** — Non-blocking, cache-aware, install-channel-aware update discovery across Desktop GUI and CLI.

## 1. Goals & Principles

1. **Single source of truth**: Update discovery, semver comparison, platform asset matching, and caching live in one shared Rust module (`steadloop_api::updates`), used by the daemon API, CLI, and Desktop GUI.
2. **Non-blocking & offline-safe**: Network timeouts (5s cap), GitHub rate limits (`403`/`429`), or offline environments degrade gracefully to `UpdateCheckState::Failed` (or stale cache) without blocking app startup or task execution.
3. **Rate-limit friendly**: Caches results on disk at `~/.steadloop/update-cache.json` with a **6-hour TTL** and `ETag` conditional requests (`If-None-Match` → `304 Not Modified`), bypassed only on explicit user refresh (`force = true`).
4. **Install-aware guidance**: Detects install channel (`app_bundle`, `homebrew`, `cargo`, `standalone`) and provides tailored upgrade instructions + direct platform asset URLs without silent in-place binary mutation.
5. **Opt-out & privacy-clean**: Zero telemetry; only a standard `User-Agent: steadloop/<version>` GET to GitHub Releases. Disabled via `STEADLOOP_NO_UPDATE_CHECK=1` or `check_updates = false` in `~/.steadloop/config.toml`.

---

## 2. Canonical Domain Model (`steadloop-core`)

- `UpdateCheckState`: `up_to_date` | `update_available` | `disabled` | `failed`
- `InstallChannel`: `app_bundle` | `homebrew` | `cargo` | `standalone`
- `UpdateInfo`: `state`, `current_version`, `latest_version`, `update_available`, `release_url`, `gui_download_url`, `cli_download_url`, `release_notes` (≤ 2000 bytes), `published_at`, `install_channel`, `upgrade_hint`, `checked_at`, `from_cache`, `error`.
- `SteadloopConfig` additions (backward-compatible `#[serde(default)]`): `check_updates: bool` (default `true`), `update_repo: String` (default `"ryeoman/steadloop"`).

---

## 3. API, CLI & GUI Contracts

- **HTTP API (`steadloop-api`)**: `GET /updates/check?force=false|true` → `Json<UpdateInfo>`, plus `ApiClient::check_update(force)`.
- **CLI (`steadloop-cli`)**:
  - `steadloop update check [--force]` (supports `--json`, works even if `steadloopd` is offline).
  - `steadloop doctor` prints a non-blocking update status line using the 6h cache.
- **Desktop GUI (`steadloop-gui`)**:
  - `check_for_updates(force)` & `open_external_url(url)` Tauri commands (`open_external_url` restricted to `https://github.com/ryeoman/steadloop/...`).
  - Background check ~3s after launch; Sidebar footer shows current version (`v0.4.x`) and either `Check updates` or an `Update vX.Y.Z` badge opening `UpdateModal` (with Download, Check Again, and Dismiss per version).
