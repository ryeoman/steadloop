//! Decides what an added agent may do when it asks. Steadloop has no sandbox for these agents, so
//! anything it can't recognize as safe is refused.

use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use steadloop_core::ShellCommands;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Allow,
    Refuse,
}

/// What a tool call is about to do, as far as the agent has said.
#[derive(Debug, Clone, Default)]
pub struct ToolRequest {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub paths: Vec<String>,
    pub input: Option<Value>,
}

/// Input fields that agents use for a file or folder.
const PATH_FIELDS: &[&str] = &[
    "path",
    "paths",
    "file",
    "files",
    "fileName",
    "file_name",
    "filename",
    "filePath",
    "file_path",
    "filepath",
    "parentDir",
    "directory",
    "dir",
    "dir_path",
    "target_file",
    "targetFile",
    "source",
    "destination",
    "oldPath",
    "newPath",
    "old_path",
    "new_path",
    "notebook_path",
];

const COMMAND_FIELDS: &[&str] = &["command", "cmd", "script", "commands"];

impl ToolRequest {
    pub fn from_json(call: &Value) -> Self {
        let text = |key: &str| call.get(key).and_then(Value::as_str).map(str::to_string);
        let input = call
            .get("rawInput")
            .filter(|v| !v.is_null() && v.as_object().is_none_or(|o| !o.is_empty()))
            .cloned();
        let mut paths = Vec::new();
        for list in ["locations", "content"] {
            for entry in call
                .get(list)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                add_paths(entry.get("path"), &mut paths);
            }
        }
        for field in PATH_FIELDS {
            add_paths(input.as_ref().and_then(|i| i.get(field)), &mut paths);
        }
        Self {
            kind: text("kind"),
            title: text("title"),
            paths,
            input,
        }
    }

    /// Adds what a later message says about the same call.
    pub fn merge(&mut self, later: ToolRequest) {
        self.kind = later.kind.or(self.kind.take());
        self.title = later.title.or(self.title.take());
        self.input = later.input.or(self.input.take());
        for path in later.paths {
            if !self.paths.contains(&path) {
                self.paths.push(path);
            }
        }
    }

    pub fn shell_command(&self) -> Option<String> {
        let from_input =
            COMMAND_FIELDS
                .iter()
                .find_map(|field| match self.input.as_ref()?.get(field)? {
                    Value::String(s) => Some(s.clone()),
                    Value::Array(words) => {
                        let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
                        (!words.is_empty()).then(|| words.join(" "))
                    }
                    _ => None,
                });
        from_input.or_else(|| {
            let runs_command = self.kind.as_deref() == Some("execute");
            self.title.clone().filter(|_| runs_command)
        })
    }

    pub fn describe(&self) -> String {
        self.shell_command()
            .or_else(|| self.title.clone())
            .or_else(|| self.paths.first().cloned())
            .or_else(|| self.kind.clone())
            .unwrap_or_else(|| "a tool".to_string())
    }
}

fn add_paths(value: Option<&Value>, paths: &mut Vec<String>) {
    match value {
        Some(Value::String(path)) if !path.is_empty() => {
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                add_paths(Some(item.get("path").unwrap_or(item)), paths);
            }
        }
        _ => {}
    }
}

/// `descriptions` are all the things the agent has said about one call. Each must be safe.
pub fn decide(
    descriptions: &[&ToolRequest],
    worktree: &Path,
    shell_commands: ShellCommands,
) -> Access {
    let allowed_shell = shell_commands == ShellCommands::Allow;
    let mut kinds = descriptions.iter().filter_map(|d| d.kind.as_deref());
    let runs_command = kinds.clone().any(|k| k == "execute")
        || descriptions.iter().any(|d| d.shell_command().is_some());
    if runs_command {
        return if allowed_shell {
            Access::Allow
        } else {
            Access::Refuse
        };
    }

    let mut paths = descriptions.iter().flat_map(|d| &d.paths).peekable();
    let has_path = paths.peek().is_some();
    let paths_are_inside = paths.all(|p| is_inside(worktree, Path::new(p)));
    let mut any_kind = false;
    let kinds_are_known = kinds.all(|kind| {
        any_kind = true;
        match kind {
            "edit" | "delete" | "move" => has_path,
            "read" | "search" | "think" => true,
            _ => false,
        }
    });
    if any_kind && kinds_are_known && paths_are_inside {
        Access::Allow
    } else {
        Access::Refuse
    }
}

/// True when `path` stays in the worktree after following links, and is not Git's own data.
fn is_inside(worktree: &Path, path: &Path) -> bool {
    let path = worktree.join(path);
    // `..` after a link can lead anywhere, and no agent needs it.
    if path.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    let (Some(root), Some(path)) = (resolve(worktree), resolve(&path)) else {
        return false;
    };
    path.strip_prefix(&root).is_ok_and(|rest| {
        !rest
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    })
}

/// Follows links in the part of `path` that exists, and keeps the rest as it is.
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(found) = existing.canonicalize() {
            return Some(missing.iter().rev().fold(found, |p, part| p.join(part)));
        }
        // A link that points to nothing would send a new file to wherever it points.
        if existing.is_symlink() {
            return None;
        }
        missing.push(existing.file_name()?);
        existing = existing.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn worktree() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sl-acp-perm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    fn check(dir: &Path, call: Value, shell: ShellCommands) -> Access {
        decide(&[&ToolRequest::from_json(&call)], dir, shell)
    }

    #[test]
    fn edits_are_allowed_only_inside_the_worktree() {
        let dir = worktree();
        let inside = dir.join("src/new/deep.rs");
        for (path, expected) in [
            (inside.to_str().unwrap(), Access::Allow),
            ("src/a.rs", Access::Allow),
            ("/etc/passwd", Access::Refuse),
            ("../other/a.rs", Access::Refuse),
            ("src/../../a.rs", Access::Refuse),
            (".git/hooks/pre-commit", Access::Refuse),
            (".GIT/config", Access::Refuse),
        ] {
            let call = json!({ "kind": "edit", "rawInput": { "filePath": path } });
            assert_eq!(check(&dir, call, ShellCommands::Deny), expected, "{path}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_worktree_are_refused() {
        let dir = worktree();
        std::os::unix::fs::symlink("/tmp", dir.join("out")).unwrap();
        std::os::unix::fs::symlink("/tmp/missing-target", dir.join("dangling")).unwrap();
        for path in ["out/a.txt", "dangling"] {
            let call = json!({ "kind": "edit", "locations": [{ "path": path }] });
            assert_eq!(check(&dir, call, ShellCommands::Deny), Access::Refuse);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unclear_requests_are_refused() {
        let dir = worktree();
        for call in [
            json!({ "kind": "edit", "title": "Edit src/a.rs" }),
            json!({ "locations": [{ "path": "src/a.rs" }] }),
            json!({ "kind": "other", "locations": [{ "path": "src/a.rs" }] }),
            json!({ "kind": "fetch", "rawInput": { "url": "https://example.com" } }),
            json!({ "kind": "edit", "locations": [{ "path": "src/a.rs" }, { "path": "/etc/x" }] }),
        ] {
            assert_eq!(
                check(&dir, call.clone(), ShellCommands::Allow),
                Access::Refuse,
                "{call}"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shell_commands_follow_the_setting_even_when_labelled_as_an_edit() {
        let dir = worktree();
        for call in [
            json!({ "kind": "execute", "title": "cargo test" }),
            json!({ "kind": "edit", "locations": [{ "path": "a" }], "rawInput": { "command": "rm a" } }),
        ] {
            assert_eq!(
                check(&dir, call.clone(), ShellCommands::Deny),
                Access::Refuse
            );
            assert_eq!(check(&dir, call, ShellCommands::Allow), Access::Allow);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
