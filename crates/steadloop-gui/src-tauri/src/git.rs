use serde::Serialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize)]
pub struct GitDirInfo {
    pub path: String,
    pub folder_name: String,
    pub is_git_repo: bool,
    pub current_branch: Option<String>,
    pub branches: Vec<String>,
}

pub fn inspect_git_dir(path: &str) -> GitDirInfo {
    let p = Path::new(path);
    let folder_name = p
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .to_string();

    if !p.exists() || !p.is_dir() {
        return GitDirInfo {
            path: path.to_string(),
            folder_name,
            is_git_repo: false,
            current_branch: None,
            branches: Vec::new(),
        };
    }

    let is_git = Command::new("git")
        .current_dir(p)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !is_git {
        return GitDirInfo {
            path: path.to_string(),
            folder_name,
            is_git_repo: false,
            current_branch: None,
            branches: Vec::new(),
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

    let branches = Command::new("git")
        .current_dir(p)
        .args(["branch", "--format=%(refname:short)"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    GitDirInfo {
        path: path.to_string(),
        folder_name,
        is_git_repo: true,
        current_branch,
        branches,
    }
}
