use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use steadloop_core::{Result, SteadloopError, TaskId};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub base_commit_sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeSnapshot {
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub base_commit_sha: String,
    pub status_porcelain: String,
    pub changed_files: Vec<PathBuf>,
    pub diff_stat: String,
    pub diff_excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeDiff {
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub status_porcelain: String,
    pub changed_files: Vec<PathBuf>,
    pub diff_stat: String,
    pub full_diff: String,
}

#[derive(Debug, Default, Clone)]
pub struct WorktreeManager;

impl WorktreeManager {
    pub fn new() -> Self {
        Self
    }

    pub fn is_repo_dirty(&self, repo_path: &Path) -> Result<bool> {
        let out = run_git(repo_path, &["status", "--porcelain"])?;
        Ok(!out.trim().is_empty())
    }

    pub fn ensure_task_worktree(
        &self,
        repo_path: &Path,
        task_id: &TaskId,
        base_branch: Option<&str>,
    ) -> Result<WorktreeInfo> {
        let branch_name = format!("steadloop/{task_id}");
        let worktree_path = repo_path
            .join(".steadloop")
            .join("worktrees")
            .join(task_id.as_str());

        if worktree_path.exists() {
            let base_sha = run_git(&worktree_path, &["rev-parse", "HEAD"])
                .unwrap_or_else(|_| "HEAD".to_string())
                .trim()
                .to_string();
            return Ok(WorktreeInfo {
                worktree_path,
                branch_name,
                base_commit_sha: base_sha,
            });
        }

        if let Some(parent) = worktree_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let target_ref = base_branch.unwrap_or("HEAD");
        let base_sha = run_git(repo_path, &["rev-parse", target_ref])?
            .trim()
            .to_string();

        let branch_exists = Command::new("git")
            .current_dir(repo_path)
            .args(["rev-parse", "--verify", &branch_name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        let wt_str = worktree_path.to_string_lossy().to_string();
        if branch_exists {
            run_git(repo_path, &["worktree", "add", &wt_str, &branch_name])?;
        } else {
            run_git(
                repo_path,
                &["worktree", "add", "-b", &branch_name, &wt_str, &base_sha],
            )?;
        }

        Ok(WorktreeInfo {
            worktree_path,
            branch_name,
            base_commit_sha: base_sha,
        })
    }

    /// Inspects a worktree without modifying or discarding any uncommitted or untracked changes.
    pub fn inspect_worktree(&self, worktree_path: &Path) -> Result<WorktreeSnapshot> {
        if !worktree_path.exists() {
            return Err(SteadloopError::Worktree(format!(
                "worktree does not exist: {}",
                worktree_path.display()
            )));
        }

        let branch_name = run_git(worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_else(|_| "HEAD".to_string())
            .trim()
            .to_string();
        let base_commit_sha = run_git(worktree_path, &["rev-parse", "HEAD"])
            .unwrap_or_else(|_| "HEAD".to_string())
            .trim()
            .to_string();
        let status_porcelain = run_git(worktree_path, &["status", "--porcelain"])?;

        let mut changed_files = Vec::new();
        for line in status_porcelain.lines() {
            if line.len() > 3 {
                let path_part = line[3..].trim();
                if !path_part.is_empty() {
                    changed_files.push(PathBuf::from(path_part));
                }
            }
        }

        let diff_stat = run_git(worktree_path, &["diff", "--stat"]).unwrap_or_default();
        let raw_diff = run_git(worktree_path, &["diff"]).unwrap_or_default();
        let diff_excerpt: String = raw_diff.chars().take(4000).collect();

        Ok(WorktreeSnapshot {
            worktree_path: worktree_path.to_path_buf(),
            branch_name,
            base_commit_sha,
            status_porcelain,
            changed_files,
            diff_stat,
            diff_excerpt,
        })
    }

    pub fn remove_worktree(&self, repo_path: &Path, worktree_path: &Path) -> Result<()> {
        if worktree_path.exists() {
            let wt_str = worktree_path.to_string_lossy().to_string();
            run_git(repo_path, &["worktree", "remove", "--force", &wt_str])?;
        }
        Ok(())
    }

    pub fn full_diff(&self, worktree_path: &Path) -> Result<WorktreeDiff> {
        if !worktree_path.exists() {
            return Err(SteadloopError::Worktree(format!(
                "worktree does not exist: {}",
                worktree_path.display()
            )));
        }

        let branch_name = run_git(worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap_or_else(|_| "HEAD".to_string())
            .trim()
            .to_string();
        let status_porcelain = run_git(worktree_path, &["status", "--porcelain"])?;
        let mut changed_files = Vec::new();
        let mut untracked_files = Vec::new();
        for line in status_porcelain.lines() {
            if line.len() > 3 {
                let path_part = line[3..].trim();
                if !path_part.is_empty() {
                    let pb = PathBuf::from(path_part);
                    if line.starts_with("?? ") {
                        untracked_files.push(pb.clone());
                    }
                    changed_files.push(pb);
                }
            }
        }

        let diff_stat = run_git(worktree_path, &["diff", "--stat"]).unwrap_or_default();
        let mut full_diff = run_git(worktree_path, &["diff"]).unwrap_or_default();

        for rel in untracked_files {
            let full_path = worktree_path.join(&rel);
            if full_path.is_file()
                && let Ok(bytes) = std::fs::read(&full_path)
                && let Ok(text) = std::str::from_utf8(&bytes)
            {
                if !full_diff.is_empty() && !full_diff.ends_with('\n') {
                    full_diff.push('\n');
                }
                let rel_str = rel.to_string_lossy();
                full_diff.push_str(&format!(
                    "diff --git a/{rel_str} b/{rel_str}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel_str}\n"
                ));
                let lines: Vec<&str> = text.lines().take(200).collect();
                full_diff.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
                for l in lines {
                    full_diff.push('+');
                    full_diff.push_str(l);
                    full_diff.push('\n');
                }
            }
        }

        Ok(WorktreeDiff {
            worktree_path: worktree_path.to_path_buf(),
            branch_name,
            status_porcelain,
            changed_files,
            diff_stat,
            full_diff,
        })
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .map_err(|e| SteadloopError::Worktree(format!("failed to run git {:?}: {e}", args)))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SteadloopError::Worktree(format!(
            "git {:?} failed: {}",
            args,
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn init_repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        let p = dir.path();
        run_git(p, &["init", "-b", "main"]).unwrap();
        run_git(p, &["config", "user.email", "test@example.com"]).unwrap();
        run_git(p, &["config", "user.name", "Test"]).unwrap();
        std::fs::write(p.join("README.md"), "# test\n").unwrap();
        run_git(p, &["add", "README.md"]).unwrap();
        run_git(p, &["commit", "-m", "init"]).unwrap();
        dir
    }

    #[test]
    fn creates_isolated_worktree_and_captures_partial_edits() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();

        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();
        assert!(info.worktree_path.exists());

        // Edit in worktree, leaving base repo clean
        std::fs::write(info.worktree_path.join("part1.txt"), "hello\n").unwrap();
        std::fs::write(info.worktree_path.join("README.md"), "# edited\n").unwrap();

        assert!(!repo.path().join("part1.txt").exists());

        let snap = mgr.inspect_worktree(&info.worktree_path).unwrap();
        assert!(snap.changed_files.contains(&PathBuf::from("part1.txt")));
        assert!(snap.changed_files.contains(&PathBuf::from("README.md")));
        assert!(snap.diff_excerpt.contains("edited"));

        let large = "x\n".repeat(3000);
        std::fs::write(info.worktree_path.join("README.md"), &large).unwrap();
        let diff = mgr.full_diff(&info.worktree_path).unwrap();
        assert!(diff.full_diff.len() > 4000);
        assert!(diff.full_diff.contains("+++ b/part1.txt"));
        assert!(diff.full_diff.contains("+hello"));
    }
}
