use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use steadloop_core::{
    IntegrationCheck, IntegrationResult, IntegrationStrategy, Result, SteadloopError, TaskId,
    WorktreeCleanupResult,
};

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
        let out = run_git(repo_path, &["status", "--porcelain", "-uall"])?;
        Ok(out.lines().any(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return false;
            }
            let path_part = if line.len() > 3 {
                line[3..].trim()
            } else {
                trimmed
            };
            path_part != ".steadloop/worktrees"
                && !path_part.starts_with(".steadloop/worktrees/")
        }))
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

    /// Identifies the worktree's current content: its HEAD commit plus a tree hash that covers
    /// uncommitted and untracked (but not ignored) files. Comparing two values tells whether
    /// anything changed in between. Uses a temporary index, so the real one is left alone.
    pub fn content_fingerprint(&self, worktree_path: &Path) -> Result<String> {
        let head = run_git(worktree_path, &["rev-parse", "HEAD"])?;
        let index = run_git(
            worktree_path,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?;
        let index = PathBuf::from(index.trim_end_matches('\n'));
        let temp_index = index.with_file_name("steadloop-fingerprint-index");
        if index.exists() {
            // Starting from the real index lets git skip hashing files that did not change.
            std::fs::copy(&index, &temp_index)?;
        }
        let env = [("GIT_INDEX_FILE", temp_index.as_path())];
        let tree = run_git_env(worktree_path, &["add", "-A"], &env)
            .and_then(|_| run_git_env(worktree_path, &["write-tree"], &env));
        let _ = std::fs::remove_file(&temp_index);
        Ok(format!("{}:{}", head.trim(), tree?.trim()))
    }

    /// Whether the task has anything to review: uncommitted changes, or commits that are not on
    /// the base branch.
    pub fn has_task_changes(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        base_branch: Option<&str>,
    ) -> Result<bool> {
        if !run_git(worktree_path, &["status", "--porcelain"])?
            .trim()
            .is_empty()
        {
            return Ok(true);
        }
        let base = resolve_base_branch(repo_path, base_branch)?;
        // Resolve in the main repo, because "HEAD" means something else in the worktree.
        let base_sha = run_git(repo_path, &["rev-parse", &base])?;
        let range = format!("{}..HEAD", base_sha.trim());
        let ahead = run_git(worktree_path, &["rev-list", "--count", &range])?;
        Ok(ahead.trim() != "0")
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

    pub fn integration_check(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        base_branch: Option<&str>,
    ) -> Result<IntegrationCheck> {
        if !worktree_path.exists() {
            return Err(SteadloopError::Worktree(format!(
                "worktree does not exist: {}",
                worktree_path.display()
            )));
        }

        let base_branch = resolve_base_branch(repo_path, base_branch)?;
        let task_branch = run_git(worktree_path, &["symbolic-ref", "--short", "HEAD"])
            .map_err(|_| {
                SteadloopError::Worktree("task worktree is in detached HEAD state".to_string())
            })?
            .trim()
            .to_string();
        if task_branch.is_empty() || task_branch == "HEAD" {
            return Err(SteadloopError::Worktree(
                "task worktree is in detached HEAD state".to_string(),
            ));
        }

        let rev_range = format!("{base_branch}...{task_branch}");
        let counts_out = run_git(repo_path, &["rev-list", "--left-right", "--count", &rev_range])?;
        let mut counts_iter = counts_out.split_whitespace();
        let behind_count: u32 = counts_iter
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let ahead_count: u32 = counts_iter
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);

        let repo_dirty = self.is_repo_dirty(repo_path)?;
        let wt_porcelain = run_git(worktree_path, &["status", "--porcelain"])?;
        let uncommitted_files: Vec<String> = wt_porcelain
            .lines()
            .filter_map(|line| {
                if line.len() > 3 {
                    let p = line[3..].trim();
                    if !p.is_empty() {
                        return Some(p.to_string());
                    }
                }
                None
            })
            .collect();
        let worktree_dirty = !uncommitted_files.is_empty();

        let merge_tree_out = Command::new("git")
            .current_dir(repo_path)
            .args(["merge-tree", "--write-tree", &base_branch, &task_branch])
            .output()
            .map_err(|e| {
                SteadloopError::Worktree(format!("failed to run git merge-tree: {e}"))
            })?;

        let has_conflicts = match merge_tree_out.status.code() {
            Some(0) => false,
            Some(1) => true,
            other => {
                let stderr = String::from_utf8_lossy(&merge_tree_out.stderr);
                return Err(SteadloopError::Worktree(format!(
                    "git merge-tree failed (exit {:?}): {}",
                    other,
                    stderr.trim()
                )));
            }
        };
        let mut conflict_files = Vec::new();
        if has_conflicts {
            let stdout = String::from_utf8_lossy(&merge_tree_out.stdout);
            for line in stdout.lines() {
                if line.starts_with("CONFLICT (") {
                    if let Some(idx) = line.find("Merge conflict in ") {
                        let file = line[idx + "Merge conflict in ".len()..].trim();
                        if !file.is_empty() && !conflict_files.contains(&file.to_string()) {
                            conflict_files.push(file.to_string());
                        }
                    } else if let Some(idx) = line.find("): ") {
                        let rest = line[idx + 3..].trim();
                        if let Some(file) = rest.split_whitespace().next()
                            && !file.is_empty()
                            && !conflict_files.contains(&file.to_string())
                        {
                            conflict_files.push(file.to_string());
                        }
                    }
                }
            }
        }

        let can_ff = Command::new("git")
            .current_dir(repo_path)
            .args(["merge-base", "--is-ancestor", &base_branch, &task_branch])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);

        let can_merge = !repo_dirty && !has_conflicts && (ahead_count > 0 || worktree_dirty);

        let mut warnings = Vec::new();
        if repo_dirty {
            warnings.push(
                "Base repository has uncommitted changes; clean or stash them before merging."
                    .to_string(),
            );
        }
        if worktree_dirty {
            warnings.push(
                "Worktree has uncommitted changes; provide a commit message to include them or export a patch."
                    .to_string(),
            );
        }
        if has_conflicts {
            warnings.push(format!(
                "Merge conflicts detected with {base_branch}: {}.",
                if conflict_files.is_empty() {
                    "unknown files".to_string()
                } else {
                    conflict_files.join(", ")
                }
            ));
        }
        if behind_count > 0 {
            warnings.push(format!(
                "Task branch is {behind_count} commit(s) behind {base_branch}."
            ));
        }
        if ahead_count == 0 && !worktree_dirty {
            warnings.push(
                "Task branch has no new commits or uncommitted changes to integrate.".to_string(),
            );
        }

        Ok(IntegrationCheck {
            base_branch,
            task_branch,
            ahead_count,
            behind_count,
            repo_dirty,
            worktree_dirty,
            uncommitted_files,
            has_conflicts,
            conflict_files,
            can_ff,
            can_merge,
            warnings,
        })
    }

    pub fn integrate_worktree(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        base_branch: Option<&str>,
        strategy: IntegrationStrategy,
        commit_uncommitted_message: Option<&str>,
    ) -> Result<IntegrationResult> {
        let check = self.integration_check(repo_path, worktree_path, base_branch)?;

        if strategy == IntegrationStrategy::ExportPatch {
            let rev_range = format!("{}...{}", check.base_branch, check.task_branch);
            let mut patch = run_git(repo_path, &["diff", &rev_range])?;
            if check.worktree_dirty {
                let wt_diff = self.full_diff(worktree_path)?;
                if !wt_diff.full_diff.is_empty() {
                    if !patch.is_empty() && !patch.ends_with('\n') {
                        patch.push('\n');
                    }
                    patch.push_str(&wt_diff.full_diff);
                }
            }
            return Ok(IntegrationResult {
                strategy,
                merged: false,
                approved: false,
                commit_sha: None,
                patch: Some(patch),
                message: format!(
                    "Exported patch for {} against {}",
                    check.task_branch, check.base_branch
                ),
            });
        }

        if check.repo_dirty {
            return Err(SteadloopError::Conflict(
                "base repository has uncommitted changes; clean or stash before merging"
                    .to_string(),
            ));
        }

        if strategy == IntegrationStrategy::MergeFfOnly && !check.can_ff {
            return Err(SteadloopError::Conflict(format!(
                "cannot fast-forward '{}' onto '{}'",
                check.task_branch, check.base_branch
            )));
        }

        let current_repo_branch = run_git(repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])?
            .trim()
            .to_string();
        if current_repo_branch != check.base_branch {
            return Err(SteadloopError::Conflict(format!(
                "base repository is on branch '{current_repo_branch}', expected '{}'",
                check.base_branch
            )));
        }

        let mut pre_commit_sha: Option<String> = None;
        if check.worktree_dirty {
            let msg = commit_uncommitted_message
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    SteadloopError::Conflict(
                        "worktree has uncommitted changes; provide a commit message or export patch"
                            .to_string(),
                    )
                })?;
            let sha = run_git(worktree_path, &["rev-parse", "HEAD"])?
                .trim()
                .to_string();
            run_git(worktree_path, &["add", "-A"])?;
            if let Err(e) = run_git(worktree_path, &["commit", "-m", msg]) {
                let _ = run_git(worktree_path, &["reset", "--mixed", &sha]);
                return Err(e);
            }
            pre_commit_sha = Some(sha);
        }

        let rollback_temp_commit = |sha: Option<&str>| {
            if let Some(sha) = sha {
                let _ = run_git(worktree_path, &["reset", "--mixed", sha]);
            }
        };

        let recheck = match self.integration_check(
            repo_path,
            worktree_path,
            Some(&check.base_branch),
        ) {
            Ok(r) => r,
            Err(e) => {
                rollback_temp_commit(pre_commit_sha.as_deref());
                return Err(e);
            }
        };
        if recheck.has_conflicts {
            rollback_temp_commit(pre_commit_sha.as_deref());
            return Err(SteadloopError::Conflict(format!(
                "merge conflicts detected with {}: {}",
                recheck.base_branch,
                recheck.conflict_files.join(", ")
            )));
        }
        if strategy == IntegrationStrategy::MergeFfOnly && !recheck.can_ff {
            rollback_temp_commit(pre_commit_sha.as_deref());
            return Err(SteadloopError::Conflict(format!(
                "cannot fast-forward '{}' onto '{}'",
                recheck.task_branch, recheck.base_branch
            )));
        }
        if recheck.ahead_count == 0 {
            rollback_temp_commit(pre_commit_sha.as_deref());
            return Err(SteadloopError::Conflict(
                "nothing to merge: task branch has no commits ahead of base branch".to_string(),
            ));
        }

        let merge_res = match strategy {
            IntegrationStrategy::MergeFfOnly => {
                run_git(repo_path, &["merge", "--ff-only", &recheck.task_branch])
            }
            IntegrationStrategy::MergeNoFf => {
                let merge_msg = format!("Merge {}", recheck.task_branch);
                run_git(
                    repo_path,
                    &["merge", "--no-ff", "-m", &merge_msg, &recheck.task_branch],
                )
            }
            IntegrationStrategy::ExportPatch => unreachable!(),
        };
        if let Err(e) = merge_res {
            rollback_temp_commit(pre_commit_sha.as_deref());
            return Err(e);
        }

        let head_sha = run_git(repo_path, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();

        Ok(IntegrationResult {
            strategy,
            merged: true,
            approved: false,
            commit_sha: Some(head_sha.clone()),
            patch: None,
            message: format!(
                "Merged {} into {} ({})",
                recheck.task_branch, recheck.base_branch, head_sha
            ),
        })
    }

    pub fn cleanup_worktree(
        &self,
        repo_path: &Path,
        worktree_path: &Path,
        branch_name: Option<&str>,
        delete_branch: bool,
    ) -> Result<WorktreeCleanupResult> {
        let removed_worktree = if worktree_path.exists() {
            self.remove_worktree(repo_path, worktree_path)?;
            true
        } else {
            false
        };

        run_git(repo_path, &["worktree", "prune"])?;

        let mut deleted_branch = false;
        if delete_branch
            && let Some(branch) = branch_name
            && branch.starts_with("steadloop/")
        {
            let branch_exists = Command::new("git")
                .current_dir(repo_path)
                .args(["rev-parse", "--verify", branch])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if branch_exists {
                run_git(repo_path, &["branch", "-D", branch])?;
                deleted_branch = true;
            }
        }

        Ok(WorktreeCleanupResult {
            removed_worktree,
            deleted_branch,
            branch_name: branch_name.map(str::to_string),
        })
    }
}

fn resolve_base_branch(repo_path: &Path, base_branch: Option<&str>) -> Result<String> {
    if let Some(b) = base_branch.map(str::trim).filter(|s| !s.is_empty()) {
        if b.starts_with('-') {
            return Err(SteadloopError::Worktree(format!(
                "invalid base branch name: '{b}'"
            )));
        }
        return Ok(b.to_string());
    }
    if let Ok(head) = run_git(repo_path, &["rev-parse", "--abbrev-ref", "HEAD"]) {
        let trimmed = head.trim();
        if !trimmed.is_empty() && trimmed != "HEAD" {
            return Ok(trimmed.to_string());
        }
    }
    let main_exists = Command::new("git")
        .current_dir(repo_path)
        .args(["rev-parse", "--verify", "main"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if main_exists {
        Ok("main".to_string())
    } else {
        Ok("HEAD".to_string())
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
    run_git_env(cwd, args, &[])
}

fn run_git_env(cwd: &Path, args: &[&str], envs: &[(&str, &Path)]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .envs(envs.iter().copied())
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

    #[test]
    fn detects_run_and_task_changes() {
        let repo = init_repo();
        std::fs::write(repo.path().join(".gitignore"), "ignored/\n").unwrap();
        run_git(repo.path(), &["add", "-A"]).unwrap();
        run_git(repo.path(), &["commit", "-m", "ignore"]).unwrap();
        let mgr = WorktreeManager::new();
        let wt = mgr
            .ensure_task_worktree(repo.path(), &TaskId::new(), Some("main"))
            .unwrap()
            .worktree_path;
        let has_changes = || {
            mgr.has_task_changes(repo.path(), &wt, Some("main"))
                .unwrap()
        };
        let fingerprint = || mgr.content_fingerprint(&wt).unwrap();

        let clean = fingerprint();
        assert_eq!(clean, fingerprint());
        assert!(!has_changes());

        std::fs::create_dir(wt.join("ignored")).unwrap();
        std::fs::write(wt.join("ignored/x"), "x").unwrap();
        assert_eq!(clean, fingerprint());
        assert!(!has_changes());

        std::fs::write(wt.join("new.txt"), "one\n").unwrap();
        let first = fingerprint();
        assert_ne!(clean, first);
        assert!(has_changes());
        let status = run_git(&wt, &["status", "--porcelain"]).unwrap();
        assert_eq!(status.trim(), "?? new.txt", "real index must be untouched");

        // Same list of changed files, different content.
        std::fs::write(wt.join("new.txt"), "two\n").unwrap();
        let second = fingerprint();
        assert_ne!(first, second);

        run_git(&wt, &["add", "-A"]).unwrap();
        run_git(&wt, &["commit", "-m", "agent commit"]).unwrap();
        assert_ne!(second, fingerprint());
        assert!(has_changes(), "committed work still needs review");
    }

    #[test]
    fn integration_check_and_ff_merge_succeeds() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        std::fs::write(info.worktree_path.join("feature.txt"), "ff content\n").unwrap();
        run_git(&info.worktree_path, &["add", "feature.txt"]).unwrap();
        run_git(&info.worktree_path, &["commit", "-m", "add feature"]).unwrap();

        let check = mgr
            .integration_check(repo.path(), &info.worktree_path, Some("main"))
            .unwrap();
        assert_eq!(check.base_branch, "main");
        assert_eq!(check.task_branch, info.branch_name);
        assert_eq!(check.ahead_count, 1);
        assert_eq!(check.behind_count, 0);
        assert!(!check.repo_dirty);
        assert!(!check.worktree_dirty);
        assert!(!check.has_conflicts);
        assert!(check.can_ff);
        assert!(check.can_merge);

        let res = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeFfOnly,
                None,
            )
            .unwrap();
        assert!(res.merged);
        assert_eq!(res.strategy, IntegrationStrategy::MergeFfOnly);
        assert!(res.commit_sha.is_some());
        assert_eq!(
            std::fs::read_to_string(repo.path().join("feature.txt")).unwrap(),
            "ff content\n"
        );
    }

    #[test]
    fn integration_no_ff_merge_commits_uncommitted_changes_when_message_given() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        std::fs::write(info.worktree_path.join("uncommitted.txt"), "draft\n").unwrap();

        // Refuses without commit message
        let err = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeNoFf,
                None,
            )
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Conflict(_)));

        // Succeeds with commit message
        let res = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeNoFf,
                Some("commit worktree draft"),
            )
            .unwrap();
        assert!(res.merged);
        assert_eq!(res.strategy, IntegrationStrategy::MergeNoFf);
        assert!(res.commit_sha.is_some());
        assert_eq!(
            std::fs::read_to_string(repo.path().join("uncommitted.txt")).unwrap(),
            "draft\n"
        );
    }

    #[test]
    fn integration_refuses_dirty_base_repo() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        std::fs::write(info.worktree_path.join("wt.txt"), "wt\n").unwrap();
        run_git(&info.worktree_path, &["add", "wt.txt"]).unwrap();
        run_git(&info.worktree_path, &["commit", "-m", "wt commit"]).unwrap();

        std::fs::write(repo.path().join("dirty.txt"), "uncommitted in base\n").unwrap();

        let check = mgr
            .integration_check(repo.path(), &info.worktree_path, Some("main"))
            .unwrap();
        assert!(check.repo_dirty);
        assert!(!check.can_merge);

        let err = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeNoFf,
                None,
            )
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Conflict(_)));
    }

    #[test]
    fn integration_check_detects_dry_run_merge_conflicts() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        std::fs::write(info.worktree_path.join("README.md"), "# task change\n").unwrap();
        run_git(&info.worktree_path, &["add", "README.md"]).unwrap();
        run_git(&info.worktree_path, &["commit", "-m", "task edit"]).unwrap();

        std::fs::write(repo.path().join("README.md"), "# main conflicting change\n").unwrap();
        run_git(repo.path(), &["add", "README.md"]).unwrap();
        run_git(repo.path(), &["commit", "-m", "main edit"]).unwrap();

        let check = mgr
            .integration_check(repo.path(), &info.worktree_path, Some("main"))
            .unwrap();
        assert!(check.has_conflicts);
        assert!(check.conflict_files.contains(&"README.md".to_string()));
        assert!(!check.can_merge);
        assert!(!check.can_ff);

        let err = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeNoFf,
                None,
            )
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Conflict(_)));
    }

    #[test]
    fn integration_export_patch_includes_committed_and_uncommitted_edits() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        std::fs::write(info.worktree_path.join("committed.txt"), "one\n").unwrap();
        run_git(&info.worktree_path, &["add", "committed.txt"]).unwrap();
        run_git(&info.worktree_path, &["commit", "-m", "committed"]).unwrap();

        std::fs::write(info.worktree_path.join("untracked.txt"), "two\n").unwrap();

        let res = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::ExportPatch,
                None,
            )
            .unwrap();
        assert!(!res.merged);
        let patch = res.patch.unwrap();
        assert!(patch.contains("committed.txt"));
        assert!(patch.contains("+one"));
        assert!(patch.contains("untracked.txt"));
        assert!(patch.contains("+two"));
        // Base repo remains untouched
        assert!(!repo.path().join("committed.txt").exists());
    }

    #[test]
    fn cleanup_worktree_removes_worktree_and_only_steadloop_branches() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();
        assert!(info.worktree_path.exists());

        // Non-steadloop branch must never be deleted
        run_git(repo.path(), &["branch", "custom/keep-me"]).unwrap();
        let keep_res = mgr
            .cleanup_worktree(
                repo.path(),
                &repo.path().join("nonexistent-wt"),
                Some("custom/keep-me"),
                true,
            )
            .unwrap();
        assert!(!keep_res.removed_worktree);
        assert!(!keep_res.deleted_branch);

        // steadloop/* branch is deleted when delete_branch is true
        let res = mgr
            .cleanup_worktree(
                repo.path(),
                &info.worktree_path,
                Some(&info.branch_name),
                true,
            )
            .unwrap();
        assert!(res.removed_worktree);
        assert!(res.deleted_branch);
        assert!(!info.worktree_path.exists());
    }

    #[test]
    fn conflicting_dirty_worktree_merge_rolls_back_temp_commit() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        // Advance main with a conflicting edit to README.md
        std::fs::write(repo.path().join("README.md"), "# main conflicting\n").unwrap();
        run_git(repo.path(), &["add", "README.md"]).unwrap();
        run_git(repo.path(), &["commit", "-m", "main edit"]).unwrap();

        // Dirty the worktree with a conflicting edit to README.md
        std::fs::write(info.worktree_path.join("README.md"), "# task dirty edit\n").unwrap();
        let pre_commit_sha = run_git(&info.worktree_path, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();

        let err = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeNoFf,
                Some("temp commit"),
            )
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Conflict(_)));

        // Worktree HEAD must still be at pre_commit_sha and edits must remain uncommitted
        let post_sha = run_git(&info.worktree_path, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_string();
        assert_eq!(post_sha, pre_commit_sha);

        let status = run_git(&info.worktree_path, &["status", "--porcelain"]).unwrap();
        assert!(status.contains("README.md"));
        assert_eq!(
            std::fs::read_to_string(info.worktree_path.join("README.md")).unwrap(),
            "# task dirty edit\n"
        );
    }

    #[test]
    fn integration_rejects_detached_head_and_dash_base_branch() {
        let repo = init_repo();
        let mgr = WorktreeManager::new();
        let tid = TaskId::new();
        let info = mgr
            .ensure_task_worktree(repo.path(), &tid, Some("main"))
            .unwrap();

        // Reject base_branch starting with '-'
        let err = mgr
            .integration_check(repo.path(), &info.worktree_path, Some("--help"))
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Worktree(_)));

        // Detach HEAD in worktree
        run_git(&info.worktree_path, &["checkout", "--detach", "HEAD"]).unwrap();

        let err = mgr
            .integration_check(repo.path(), &info.worktree_path, Some("main"))
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Worktree(_)));
        assert!(err.to_string().contains("detached HEAD"));

        let err = mgr
            .integrate_worktree(
                repo.path(),
                &info.worktree_path,
                Some("main"),
                IntegrationStrategy::MergeNoFf,
                None,
            )
            .unwrap_err();
        assert!(matches!(err, SteadloopError::Worktree(_)));
        assert!(err.to_string().contains("detached HEAD"));
    }
}
