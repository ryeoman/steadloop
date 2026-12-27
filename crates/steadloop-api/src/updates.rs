use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use steadloop_core::{
    InstallChannel, SteadloopConfig, UpdateCheckState, UpdateInfo, truncate_utf8,
};

const CACHE_TTL_SECS: i64 = 6 * 3600;
const REQUEST_TIMEOUT_SECS: u64 = 5;
const MAX_RELEASE_NOTES_BYTES: usize = 2000;

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    published_at: Option<DateTime<Utc>>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UpdateCache {
    etag: Option<String>,
    checked_at: DateTime<Utc>,
    payload: UpdateInfo,
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch, pre))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (parse_semver(current), parse_semver(latest)) else {
        return false;
    };
    if (lat.0, lat.1, lat.2) != (cur.0, cur.1, cur.2) {
        return (lat.0, lat.1, lat.2) > (cur.0, cur.1, cur.2);
    }
    match (cur.3, lat.3) {
        (Some(_), None) => true,  // stable > prerelease
        (None, Some(_)) => false, // prerelease < stable
        (Some(c), Some(l)) => l > c,
        (None, None) => false,
    }
}

pub fn detect_install_channel(exe_path: Option<&Path>) -> InstallChannel {
    let Some(path) = exe_path else {
        return InstallChannel::Standalone;
    };
    let s = path.to_string_lossy();
    if s.contains(".app/Contents/MacOS") {
        InstallChannel::AppBundle
    } else if s.contains("/Cellar/") || s.contains("/homebrew/") {
        InstallChannel::Homebrew
    } else if s.contains("/.cargo/bin/") {
        InstallChannel::Cargo
    } else {
        InstallChannel::Standalone
    }
}

pub fn upgrade_hint_for(
    channel: InstallChannel,
    latest: Option<&str>,
    gui_url: Option<&str>,
    release_url: Option<&str>,
) -> String {
    let ver = latest.unwrap_or("latest");
    match channel {
        InstallChannel::AppBundle => match gui_url.or(release_url) {
            Some(url) => format!("Download Steadloop v{ver} from {url}"),
            None => format!("Download the latest Steadloop.app release (v{ver}) from GitHub."),
        },
        InstallChannel::Homebrew => "Run `brew upgrade steadloop`".to_string(),
        InstallChannel::Cargo => {
            format!(
                "Run `cargo install --git https://github.com/ryeoman/steadloop --tag v{ver} steadloop-cli --locked --force`"
            )
        }
        InstallChannel::Standalone => match release_url {
            Some(url) => format!("Download v{ver} from {url}"),
            None => format!("Download Steadloop v{ver} from GitHub Releases."),
        },
    }
}

pub fn select_platform_assets(
    assets: &[GitHubAsset],
    target_os: &str,
    target_arch: &str,
) -> (Option<String>, Option<String>) {
    let cli_triple = match (target_os, target_arch) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        _ => None,
    };

    let cli_url = cli_triple.and_then(|triple| {
        assets
            .iter()
            .find(|a| a.name.contains(triple) && a.name.ends_with(".tar.gz"))
            .map(|a| a.browser_download_url.clone())
    });

    let gui_url = match target_os {
        "macos" => assets
            .iter()
            .find(|a| {
                a.name.ends_with(".dmg")
                    && ((target_arch == "aarch64"
                        && (a.name.contains("aarch64") || a.name.contains("arm64")))
                        || (target_arch == "x86_64"
                            && (a.name.contains("x64") || a.name.contains("x86_64"))))
            })
            .or_else(|| assets.iter().find(|a| a.name.ends_with(".dmg")))
            .map(|a| a.browser_download_url.clone()),
        "linux" => assets
            .iter()
            .find(|a| a.name.ends_with(".AppImage"))
            .or_else(|| assets.iter().find(|a| a.name.ends_with(".deb")))
            .map(|a| a.browser_download_url.clone()),
        _ => None,
    };

    (gui_url, cli_url)
}

fn cache_path(cfg: &SteadloopConfig) -> std::path::PathBuf {
    cfg.home_dir.join("update-cache.json")
}

fn load_cache(path: &Path) -> Option<UpdateCache> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_cache(path: &Path, cache: &UpdateCache) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        let _ = std::fs::write(path, json);
    }
}

/// Re-evaluates release data against `current_version`, which may differ from the
/// version that fetched it (a cache written before an upgrade, or an older daemon).
fn rebase_on_version(info: &mut UpdateInfo, current_version: &str, channel: InstallChannel) {
    info.current_version = current_version.to_string();
    info.install_channel = channel;
    let Some(latest) = info.latest_version.as_deref() else {
        return; // Disabled or failed: there is no release to compare with.
    };
    info.update_available = is_newer_version(current_version, latest);
    if info.update_available {
        info.state = UpdateCheckState::UpdateAvailable;
        info.upgrade_hint = upgrade_hint_for(
            channel,
            Some(latest),
            info.gui_download_url.as_deref(),
            info.release_url.as_deref(),
        );
    } else {
        info.state = UpdateCheckState::UpToDate;
        info.upgrade_hint = format!("Steadloop v{current_version} is up to date.");
    }
}

/// Makes a daemon's answer describe the running program. The daemon can still be on
/// the previous version after an upgrade, for example while it finishes active tasks.
pub(crate) fn rebase_on_running_program(info: &mut UpdateInfo) {
    let exe_path = std::env::current_exe().ok();
    rebase_on_version(
        info,
        env!("CARGO_PKG_VERSION"),
        detect_install_channel(exe_path.as_deref()),
    );
}

pub async fn check_for_updates(cfg: &SteadloopConfig, force: bool) -> UpdateInfo {
    check_for_updates_with_base(
        cfg,
        force,
        "https://api.github.com",
        env!("CARGO_PKG_VERSION"),
    )
    .await
}

pub async fn check_for_updates_with_base(
    cfg: &SteadloopConfig,
    force: bool,
    api_base: &str,
    current_version: &str,
) -> UpdateInfo {
    let now = Utc::now();
    let exe_path = std::env::current_exe().ok();
    let channel = detect_install_channel(exe_path.as_deref());

    let env_disabled = std::env::var("STEADLOOP_NO_UPDATE_CHECK")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    if !force && (env_disabled || !cfg.check_updates) {
        return UpdateInfo {
            state: UpdateCheckState::Disabled,
            current_version: current_version.to_string(),
            latest_version: None,
            update_available: false,
            release_url: None,
            gui_download_url: None,
            cli_download_url: None,
            release_notes: None,
            published_at: None,
            install_channel: channel,
            upgrade_hint: "Automatic update checks are disabled.".to_string(),
            checked_at: now,
            from_cache: false,
            error: None,
        };
    }

    let cpath = cache_path(cfg);
    let cached = load_cache(&cpath);
    if !force
        && let Some(ref c) = cached
        && c.payload.current_version == current_version
        && now - c.checked_at < ChronoDuration::seconds(CACHE_TTL_SECS)
    {
        let mut info = c.payload.clone();
        info.from_cache = true;
        return info;
    }

    let url = format!(
        "{}/repos/{}/releases/latest",
        api_base.trim_end_matches('/'),
        cfg.update_repo
    );

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return failed_info(current_version, channel, now, cached, e.to_string());
        }
    };

    let mut req = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("steadloop/{current_version}"));
    if !force
        && let Some(ref c) = cached
        && let Some(ref etag) = c.etag
    {
        req = req.header("If-None-Match", etag);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return failed_info(current_version, channel, now, cached, e.to_string());
        }
    };

    if resp.status() == reqwest::StatusCode::NOT_MODIFIED
        && let Some(mut c) = cached.clone()
    {
        c.checked_at = now;
        c.payload.checked_at = now;
        c.payload.from_cache = true;
        rebase_on_version(&mut c.payload, current_version, channel);
        save_cache(&cpath, &c);
        return c.payload;
    }

    if !resp.status().is_success() {
        return failed_info(
            current_version,
            channel,
            now,
            cached,
            format!("GitHub API returned HTTP {}", resp.status()),
        );
    }

    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let release: GitHubRelease = match resp.json().await {
        Ok(r) => r,
        Err(e) => {
            return failed_info(
                current_version,
                channel,
                now,
                cached,
                format!("Failed to parse release JSON: {e}"),
            );
        }
    };

    let latest_version = release
        .tag_name
        .trim()
        .strip_prefix('v')
        .unwrap_or(release.tag_name.trim())
        .to_string();
    let update_available = is_newer_version(current_version, &latest_version);
    let (gui_download_url, cli_download_url) = select_platform_assets(
        &release.assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let release_notes = release
        .body
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_utf8(s, MAX_RELEASE_NOTES_BYTES));

    let upgrade_hint = if update_available {
        upgrade_hint_for(
            channel,
            Some(&latest_version),
            gui_download_url.as_deref(),
            Some(&release.html_url),
        )
    } else {
        format!("Steadloop v{current_version} is up to date.")
    };

    let info = UpdateInfo {
        state: if update_available {
            UpdateCheckState::UpdateAvailable
        } else {
            UpdateCheckState::UpToDate
        },
        current_version: current_version.to_string(),
        latest_version: Some(latest_version),
        update_available,
        release_url: Some(release.html_url),
        gui_download_url,
        cli_download_url,
        release_notes,
        published_at: release.published_at,
        install_channel: channel,
        upgrade_hint,
        checked_at: now,
        from_cache: false,
        error: None,
    };

    save_cache(
        &cpath,
        &UpdateCache {
            etag,
            checked_at: now,
            payload: info.clone(),
        },
    );

    info
}

fn failed_info(
    current_version: &str,
    channel: InstallChannel,
    now: DateTime<Utc>,
    cached: Option<UpdateCache>,
    error: String,
) -> UpdateInfo {
    if let Some(c) = cached
        && c.payload.current_version == current_version
    {
        let mut info = c.payload;
        info.from_cache = true;
        info.error = Some(error);
        return info;
    }

    UpdateInfo {
        state: UpdateCheckState::Failed,
        current_version: current_version.to_string(),
        latest_version: None,
        update_available: false,
        release_url: None,
        gui_download_url: None,
        cli_download_url: None,
        release_notes: None,
        published_at: None,
        install_channel: channel,
        upgrade_hint: "Could not check for updates right now.".to_string(),
        checked_at: now,
        from_cache: false,
        error: Some(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router, http::HeaderMap, http::StatusCode, response::IntoResponse, routing::get,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tempfile::TempDir;

    #[test]
    fn semver_comparison_handles_numeric_and_prerelease() {
        assert!(is_newer_version("0.4.1", "0.5.0"));
        assert!(is_newer_version("0.9.0", "0.10.0"));
        assert!(is_newer_version("v0.4.1", "v0.4.2"));
        assert!(is_newer_version("0.5.0-rc.1", "0.5.0"));
        assert!(!is_newer_version("0.5.0", "0.5.0-rc.1"));
        assert!(!is_newer_version("0.4.1", "0.4.1"));
        assert!(!is_newer_version("0.5.0", "0.4.9"));
    }

    #[test]
    fn selects_platform_assets_for_macos_and_linux() {
        let assets = vec![
            GitHubAsset {
                name: "Steadloop_0.5.0_aarch64.dmg".into(),
                browser_download_url: "https://example.com/aarch64.dmg".into(),
            },
            GitHubAsset {
                name: "steadloop-v0.5.0-aarch64-apple-darwin.tar.gz".into(),
                browser_download_url: "https://example.com/mac-arm.tar.gz".into(),
            },
            GitHubAsset {
                name: "steadloop_0.5.0_amd64.AppImage".into(),
                browser_download_url: "https://example.com/linux.AppImage".into(),
            },
            GitHubAsset {
                name: "steadloop-v0.5.0-x86_64-unknown-linux-gnu.tar.gz".into(),
                browser_download_url: "https://example.com/linux.tar.gz".into(),
            },
        ];

        let (gui_mac, cli_mac) = select_platform_assets(&assets, "macos", "aarch64");
        assert_eq!(gui_mac.as_deref(), Some("https://example.com/aarch64.dmg"));
        assert_eq!(
            cli_mac.as_deref(),
            Some("https://example.com/mac-arm.tar.gz")
        );

        let (gui_lin, cli_lin) = select_platform_assets(&assets, "linux", "x86_64");
        assert_eq!(
            gui_lin.as_deref(),
            Some("https://example.com/linux.AppImage")
        );
        assert_eq!(cli_lin.as_deref(), Some("https://example.com/linux.tar.gz"));
    }

    #[tokio::test]
    async fn update_checker_caches_handles_etag_opt_out_and_errors() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let return_forbidden = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let forbidden_clone = return_forbidden.clone();

        let app = Router::new().route(
            "/repos/ryeoman/steadloop/releases/latest",
            get(move |headers: HeaderMap| {
                let hits = hits_clone.clone();
                let forbidden = forbidden_clone.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if forbidden.load(Ordering::SeqCst) {
                        return (StatusCode::FORBIDDEN, "rate limit").into_response();
                    }
                    if headers.get("if-none-match").and_then(|v| v.to_str().ok())
                        == Some("\"etag-1\"")
                    {
                        return StatusCode::NOT_MODIFIED.into_response();
                    }
                    (
                        StatusCode::OK,
                        [("etag", "\"etag-1\"")],
                        Json(serde_json::json!({
                            "tag_name": "v0.5.0",
                            "html_url": "https://github.com/ryeoman/steadloop/releases/tag/v0.5.0",
                            "body": "New release!",
                            "published_at": "2026-12-26T12:00:00Z",
                            "assets": []
                        })),
                    )
                        .into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");

        let home = TempDir::new().unwrap();
        let mut cfg = SteadloopConfig::for_home(home.path());

        // 1. Disabled config skips network
        cfg.check_updates = false;
        let disabled = check_for_updates_with_base(&cfg, false, &base, "0.4.1").await;
        assert_eq!(disabled.state, UpdateCheckState::Disabled);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 2. Enabled fetches release and caches it
        cfg.check_updates = true;
        let first = check_for_updates_with_base(&cfg, false, &base, "0.4.1").await;
        assert_eq!(first.state, UpdateCheckState::UpdateAvailable);
        assert_eq!(first.latest_version.as_deref(), Some("0.5.0"));
        assert!(!first.from_cache);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 3. Second call within TTL hits disk cache (no HTTP call)
        let second = check_for_updates_with_base(&cfg, false, &base, "0.4.1").await;
        assert!(second.from_cache);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 4. Force bypasses cache
        let forced = check_for_updates_with_base(&cfg, true, &base, "0.4.1").await;
        assert!(!forced.from_cache);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // 5. Same version is UpToDate
        let up_to_date = check_for_updates_with_base(&cfg, true, &base, "0.5.0").await;
        assert_eq!(up_to_date.state, UpdateCheckState::UpToDate);
        assert!(!up_to_date.update_available);

        // 6. Rate-limit 403 degrades gracefully without panicking
        let fresh_home = TempDir::new().unwrap();
        let fresh_cfg = SteadloopConfig::for_home(fresh_home.path());
        return_forbidden.store(true, Ordering::SeqCst);
        let failed = check_for_updates_with_base(&fresh_cfg, true, &base, "0.4.1").await;
        assert_eq!(failed.state, UpdateCheckState::Failed);
        assert!(failed.error.is_some());
    }

    #[tokio::test]
    async fn upgrading_with_an_unchanged_release_reports_up_to_date() {
        let app = Router::new().route(
            "/repos/ryeoman/steadloop/releases/latest",
            get(|headers: HeaderMap| async move {
                if headers.contains_key("if-none-match") {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                (
                    [("etag", "\"etag-1\"")],
                    Json(serde_json::json!({
                        "tag_name": "v0.5.0",
                        "html_url": "https://github.com/ryeoman/steadloop/releases/tag/v0.5.0",
                    })),
                )
                    .into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let home = TempDir::new().unwrap();
        let cfg = SteadloopConfig::for_home(home.path());
        let before = check_for_updates_with_base(&cfg, false, &base, "0.4.1").await;
        assert!(before.update_available);

        // The first check answers 304; the second reads what that check cached.
        for _ in 0..2 {
            let after = check_for_updates_with_base(&cfg, false, &base, "0.5.0").await;
            assert!(after.from_cache);
            assert_eq!(after.state, UpdateCheckState::UpToDate);
            assert!(!after.update_available);
            assert_eq!(after.current_version, "0.5.0");
            assert_eq!(after.upgrade_hint, "Steadloop v0.5.0 is up to date.");
        }
    }

    #[tokio::test]
    async fn client_compares_against_its_own_version_not_the_daemons() {
        let running = env!("CARGO_PKG_VERSION");
        let app = Router::new().route(
            "/updates/check",
            get(move || async move {
                Json(serde_json::json!({
                    "state": "update_available",
                    "current_version": "0.0.1",
                    "latest_version": running,
                    "update_available": true,
                    "release_url": null,
                    "gui_download_url": null,
                    "cli_download_url": null,
                    "release_notes": null,
                    "published_at": null,
                    "install_channel": "standalone",
                    "upgrade_hint": "Download it",
                    "checked_at": "2026-12-27T00:00:00Z",
                    "from_cache": false,
                    "error": null
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let info = crate::ApiClient::new(&addr, "token")
            .check_update(true)
            .await
            .unwrap();
        assert_eq!(info.state, UpdateCheckState::UpToDate);
        assert!(!info.update_available);
        assert_eq!(info.current_version, running);
    }
}
