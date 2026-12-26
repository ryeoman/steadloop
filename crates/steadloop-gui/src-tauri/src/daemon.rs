use serde::Serialize;
use std::path::PathBuf;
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

pub fn find_steadloop_cli() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("steadloop");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut candidates = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(&home).join(".cargo/bin/steadloop"));
        candidates.push(PathBuf::from(&home).join("steadloop/target/release/steadloop"));
        candidates.push(PathBuf::from(&home).join("steadloop/target/debug/steadloop"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/steadloop"));
    candidates.push(PathBuf::from("/usr/local/bin/steadloop"));

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("steadloop"));
    }

    candidates.into_iter().find(|p| p.is_file())
}

pub async fn ensure_daemon_running(client: &ApiClient) -> EnsureDaemonResult {
    if client.health().await {
        return EnsureDaemonResult {
            online: true,
            cli_found: find_steadloop_cli().is_some(),
            cli_path: find_steadloop_cli().map(|p| p.display().to_string()),
            message: None,
        };
    }

    let Some(cli) = find_steadloop_cli() else {
        return EnsureDaemonResult {
            online: false,
            cli_found: false,
            cli_path: None,
            message: Some(
                "Steadloop daemon is offline and `steadloop` CLI was not found in PATH, ~/.cargo/bin, or /opt/homebrew/bin."
                    .to_string(),
            ),
        };
    };

    let spawn_res = Command::new(&cli)
        .args(["daemon", "start"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if let Err(e) = spawn_res {
        return EnsureDaemonResult {
            online: false,
            cli_found: true,
            cli_path: Some(cli.display().to_string()),
            message: Some(format!("Failed to start daemon via {}: {e}", cli.display())),
        };
    }

    for _ in 0..16 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if client.health().await {
            return EnsureDaemonResult {
                online: true,
                cli_found: true,
                cli_path: Some(cli.display().to_string()),
                message: Some("Started Steadloop daemon automatically.".to_string()),
            };
        }
    }

    EnsureDaemonResult {
        online: false,
        cli_found: true,
        cli_path: Some(cli.display().to_string()),
        message: Some(
            "Spawned `steadloop daemon start`, but daemon is still starting or unreachable."
                .to_string(),
        ),
    }
}
