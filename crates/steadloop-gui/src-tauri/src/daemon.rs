use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use steadloop_api::ApiClient;
use steadloop_core::SteadloopConfig;

#[derive(Debug, Clone, Serialize)]
pub struct EnsureDaemonResult {
    pub online: bool,
    pub cli_found: bool,
    pub cli_path: Option<String>,
    pub message: Option<String>,
}

pub fn make_api_client() -> Result<ApiClient, String> {
    let cfg = SteadloopConfig::load_or_default().map_err(|e| e.to_string())?;
    let token = cfg.ensure_auth_token().map_err(|e| e.to_string())?;
    Ok(ApiClient::new(&cfg.api_bind, token))
}

fn is_valid_binary(p: &Path) -> bool {
    p.is_file() && std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false)
}

fn is_pid_alive(pid: &str) -> bool {
    if pid.is_empty() {
        return false;
    }
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

pub fn find_steadloop_cli() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    // 1. Prefer the bundled sidecar next to the GUI executable (e.g. Contents/MacOS/steadloop).
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let bin_name = if cfg!(windows) {
            "steadloop.exe"
        } else {
            "steadloop"
        };
        candidates.push(dir.join(bin_name));
    }

    // 2. Fall back to PATH.
    if let Ok(path_var) = std::env::var("PATH") {
        let bin_name = if cfg!(windows) {
            "steadloop.exe"
        } else {
            "steadloop"
        };
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join(bin_name));
        }
    }

    // 3. Standard user/system install locations and dev target directories.
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(&home).join(".cargo/bin/steadloop"));
        candidates.push(PathBuf::from(&home).join("steadloop/target/release/steadloop"));
        candidates.push(PathBuf::from(&home).join("steadloop/target/debug/steadloop"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/steadloop"));
    candidates.push(PathBuf::from("/usr/local/bin/steadloop"));

    candidates.into_iter().find(|p| is_valid_binary(p))
}

pub async fn ensure_daemon_running(client: &ApiClient) -> EnsureDaemonResult {
    let cli = find_steadloop_cli();
    let cli_path = cli.as_ref().map(|p| p.display().to_string());
    let gui_version = env!("CARGO_PKG_VERSION");
    let mut restarted_for_upgrade = false;

    if let Ok(status) = client.status().await {
        let version_matches = status.version == gui_version;
        if version_matches || cli.is_none() {
            return EnsureDaemonResult {
                online: true,
                cli_found: cli.is_some(),
                cli_path,
                message: None,
            };
        }

        if status.active_tasks > 0 {
            return EnsureDaemonResult {
                online: true,
                cli_found: true,
                cli_path,
                message: Some(format!(
                    "Daemon v{} has active tasks; restart when idle to upgrade to v{gui_version}.",
                    status.version
                )),
            };
        }

        // Daemon is idle and running an older/different version; stop it and start the bundled one.
        if let Some(ref cli_bin) = cli {
            let cfg = SteadloopConfig::load_or_default().ok();
            let pid_before = cfg
                .as_ref()
                .and_then(|c| std::fs::read_to_string(&c.pid_file_path).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let stop_timeout = cfg
                .as_ref()
                .map(|c| Duration::from_secs(c.shutdown_drain_secs + c.cancel_grace_secs + 5))
                .unwrap_or_else(|| Duration::from_secs(23));

            let _ = Command::new(cli_bin)
                .args(["daemon", "stop"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();

            let deadline = tokio::time::Instant::now() + stop_timeout;
            while tokio::time::Instant::now() < deadline {
                let pid_file_gone = cfg
                    .as_ref()
                    .map(|c| !c.pid_file_path.exists())
                    .unwrap_or(true);
                let proc_gone = pid_before
                    .as_deref()
                    .map(|p| !is_pid_alive(p))
                    .unwrap_or(true);
                if (pid_file_gone && proc_gone) || !client.health().await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            restarted_for_upgrade = true;
        }
    } else if client.health().await {
        return EnsureDaemonResult {
            online: true,
            cli_found: cli.is_some(),
            cli_path,
            message: None,
        };
    }

    let Some(cli_bin) = cli else {
        return EnsureDaemonResult {
            online: false,
            cli_found: false,
            cli_path: None,
            message: Some(
                "Steadloop daemon is offline and `steadloop` CLI was not found in app bundle, PATH, ~/.cargo/bin, or /opt/homebrew/bin."
                    .to_string(),
            ),
        };
    };

    let spawn_res = Command::new(&cli_bin)
        .args(["daemon", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if let Err(e) = spawn_res {
        return EnsureDaemonResult {
            online: false,
            cli_found: true,
            cli_path,
            message: Some(format!(
                "Failed to start daemon via {}: {e}",
                cli_bin.display()
            )),
        };
    }

    // The daemon may first spend up to 5 seconds asking the user's shell for its PATH.
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if client.health().await {
            let msg = if restarted_for_upgrade {
                format!("Restarted Steadloop daemon to match GUI v{gui_version}.")
            } else {
                "Started Steadloop daemon automatically.".to_string()
            };
            return EnsureDaemonResult {
                online: true,
                cli_found: true,
                cli_path,
                message: Some(msg),
            };
        }
    }

    EnsureDaemonResult {
        online: false,
        cli_found: true,
        cli_path,
        message: Some(
            "Spawned `steadloop daemon start`, but daemon is still starting or unreachable."
                .to_string(),
        ),
    }
}
