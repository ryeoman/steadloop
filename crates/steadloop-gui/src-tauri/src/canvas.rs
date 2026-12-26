use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize)]
pub struct RepoSummary {
    pub path: String,
    pub folder_name: String,
    pub is_git_repo: bool,
    pub current_branch: Option<String>,
    pub head_short_sha: Option<String>,
    pub head_subject: Option<String>,
    pub head_author: Option<String>,
    pub is_dirty: bool,
}

pub fn get_repo_summary(path: &str) -> RepoSummary {
    let p = Path::new(path);
    let folder_name = p
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .to_string();

    if !p.exists() || !p.is_dir() {
        return RepoSummary {
            path: path.to_string(),
            folder_name,
            is_git_repo: false,
            current_branch: None,
            head_short_sha: None,
            head_subject: None,
            head_author: None,
            is_dirty: false,
        };
    }

    let is_git = Command::new("git")
        .current_dir(p)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !is_git {
        return RepoSummary {
            path: path.to_string(),
            folder_name,
            is_git_repo: false,
            current_branch: None,
            head_short_sha: None,
            head_subject: None,
            head_author: None,
            is_dirty: false,
        };
    }

    let current_branch = Command::new("git")
        .current_dir(p)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let head_info = Command::new("git")
        .current_dir(p)
        .args(["log", "-1", "--format=%h%x1f%s%x1f%an"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let mut parts = head_info.split('\x1f');
    let head_short_sha = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let head_subject = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let head_author = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let is_dirty = Command::new("git")
        .current_dir(p)
        .args(["status", "--porcelain"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false);

    RepoSummary {
        path: path.to_string(),
        folder_name,
        is_git_repo: true,
        current_branch,
        head_short_sha,
        head_subject,
        head_author,
        is_dirty,
    }
}

pub fn validate_allowlisted_path(
    target: &str,
    allowed_paths: &[PathBuf],
) -> Result<PathBuf, String> {
    let target_canon = std::fs::canonicalize(target)
        .map_err(|_| format!("Target path does not exist or is inaccessible: {target}"))?;
    if !target_canon.is_dir() {
        return Err(format!("Target path is not a directory: {target}"));
    }

    let allowed = allowed_paths
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .any(|p| p == target_canon);

    if !allowed {
        return Err("Refusing to open path outside registered projects or task worktrees".into());
    }
    Ok(target_canon)
}

pub fn open_in_terminal(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("open")
            .args(["-a", "Terminal"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Failed to launch Terminal".into());
        }
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    {
        for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"] {
            if let Ok(status) = Command::new(term)
                .current_dir(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let _ = status;
                return Ok(());
            }
        }
        Err("No supported terminal emulator found on PATH".into())
    }
}

pub fn open_in_finder(path: &Path) -> Result<(), String> {
    let bin = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let status = Command::new(bin)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("Failed to open file manager".into());
    }
    Ok(())
}

pub fn open_in_editor(path: &Path) -> Result<(), String> {
    for editor in ["cursor", "code", "zed"] {
        if Command::new(editor)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(status) = Command::new("open")
            .args(["-b", "com.microsoft.VSCode"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            && status.success()
        {
            return Ok(());
        }
    }

    Err("No supported code editor (cursor, code, zed) found on PATH".into())
}

pub fn run_command_in_terminal(path: &Path, command: &str) -> Result<(), String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Run command is empty".into());
    }

    #[cfg(target_os = "macos")]
    {
        let script = r#"on run argv
  set targetDir to item 1 of argv
  set runCmd to item 2 of argv
  tell application "Terminal"
    activate
    do script "cd " & quoted form of targetDir & " && " & runCmd
  end tell
end run"#;
        let status = Command::new("osascript")
            .args(["-e", script, &path.to_string_lossy(), trimmed])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Failed to run command in Terminal".into());
        }
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    {
        for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xterm"] {
            if Command::new(term)
                .current_dir(path)
                .args(["-e", "sh", "-lc", trimmed])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
        Err("No supported terminal emulator found on PATH".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "steadloop_canvas_test_{name}_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validate_allowlisted_path_accepts_and_rejects() {
        let dir = make_temp_dir("allow");
        let other = make_temp_dir("other");
        let allowed = vec![dir.clone()];

        let ok = validate_allowlisted_path(dir.to_str().unwrap(), &allowed);
        assert!(ok.is_ok());

        let rejected = validate_allowlisted_path(other.to_str().unwrap(), &allowed);
        assert!(rejected.is_err());

        let missing = validate_allowlisted_path("/nonexistent/steadloop/path/12345", &allowed);
        assert!(missing.is_err());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn get_repo_summary_handles_non_git_dir() {
        let dir = make_temp_dir("nongit");
        let summary = get_repo_summary(dir.to_str().unwrap());
        assert!(!summary.is_git_repo);
        assert!(summary.head_short_sha.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
