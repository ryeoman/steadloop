use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};
use steadloop_core::{Result, SteadloopError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostKind {
    ClaudeCode,
    Antigravity,
    Codex,
    GenericMcp,
}

impl HostKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            HostKind::ClaudeCode => "claude-code",
            HostKind::Antigravity => "antigravity",
            HostKind::Codex => "codex",
            HostKind::GenericMcp => "generic-mcp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallScope {
    User,
    Project,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostStatus {
    pub host: HostKind,
    pub detected: bool,
    pub binary_path: Option<String>,
    pub integration_configured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallReceipt {
    pub host: HostKind,
    pub dry_run: bool,
    pub command_executed: String,
    pub notes: String,
}

pub trait HostIntegration: Send + Sync {
    fn kind(&self) -> HostKind;
    fn detect(&self) -> HostStatus;
    fn install(
        &self,
        steadloop_bin: &str,
        scope: InstallScope,
        dry_run: bool,
    ) -> Result<InstallReceipt>;
    fn uninstall(&self, scope: InstallScope, dry_run: bool) -> Result<InstallReceipt>;
    fn validate(&self) -> Result<bool>;
}

fn find_bin(name: &str) -> Option<String> {
    Command::new("which")
        .arg(name)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn run_host_cmd(bin: &str, args: &[&str], dry_run: bool) -> Result<String> {
    let cmd_str = format!("{bin} {}", args.join(" "));
    if dry_run {
        return Ok(cmd_str);
    }
    let out = Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| SteadloopError::Provider(format!("failed to run `{cmd_str}`: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(SteadloopError::Provider(format!(
            "`{cmd_str}` failed: {}",
            stderr.trim()
        )));
    }
    Ok(cmd_str)
}

fn check_mcp_list(bin: &str) -> bool {
    Command::new(bin)
        .args(["mcp", "list"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("steadloop"))
}

pub struct ClaudeCodeIntegration;
pub struct AntigravityIntegration;
pub struct CodexIntegration;
pub struct GenericMcpIntegration;

impl HostIntegration for ClaudeCodeIntegration {
    fn kind(&self) -> HostKind {
        HostKind::ClaudeCode
    }

    fn detect(&self) -> HostStatus {
        let binary_path = find_bin("claude");
        let integration_configured = binary_path.is_some() && check_mcp_list("claude");
        HostStatus {
            host: self.kind(),
            detected: binary_path.is_some(),
            binary_path,
            integration_configured,
        }
    }

    fn install(
        &self,
        steadloop_bin: &str,
        scope: InstallScope,
        dry_run: bool,
    ) -> Result<InstallReceipt> {
        let scope_val = match scope {
            InstallScope::User => "user",
            InstallScope::Project => "project",
        };
        let args = [
            "mcp",
            "add",
            "--scope",
            scope_val,
            "steadloop",
            "--",
            steadloop_bin,
            "mcp",
            "serve",
        ];
        let cmd_str = run_host_cmd("claude", &args, dry_run)?;
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run,
            command_executed: cmd_str,
            notes: "Registered steadloop MCP server with Claude Code".to_string(),
        })
    }

    fn uninstall(&self, scope: InstallScope, dry_run: bool) -> Result<InstallReceipt> {
        let scope_val = match scope {
            InstallScope::User => "user",
            InstallScope::Project => "project",
        };
        let args = ["mcp", "remove", "--scope", scope_val, "steadloop"];
        let cmd_str = run_host_cmd("claude", &args, dry_run)?;
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run,
            command_executed: cmd_str,
            notes: "Removed steadloop MCP server from Claude Code".to_string(),
        })
    }

    fn validate(&self) -> Result<bool> {
        Ok(self.detect().integration_configured)
    }
}

impl HostIntegration for AntigravityIntegration {
    fn kind(&self) -> HostKind {
        HostKind::Antigravity
    }

    fn detect(&self) -> HostStatus {
        let binary_path = find_bin("agy");
        let integration_configured = binary_path.is_some() && check_mcp_list("agy");
        HostStatus {
            host: self.kind(),
            detected: binary_path.is_some(),
            binary_path,
            integration_configured,
        }
    }

    fn install(
        &self,
        steadloop_bin: &str,
        _scope: InstallScope,
        dry_run: bool,
    ) -> Result<InstallReceipt> {
        let args = [
            "mcp",
            "add",
            "steadloop",
            "--",
            steadloop_bin,
            "mcp",
            "serve",
        ];
        let cmd_str = run_host_cmd("agy", &args, dry_run)?;
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run,
            command_executed: cmd_str,
            notes: "Registered steadloop MCP server with Google Antigravity".to_string(),
        })
    }

    fn uninstall(&self, _scope: InstallScope, dry_run: bool) -> Result<InstallReceipt> {
        let args = ["mcp", "remove", "steadloop"];
        let cmd_str = run_host_cmd("agy", &args, dry_run)?;
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run,
            command_executed: cmd_str,
            notes: "Removed steadloop MCP server from Google Antigravity".to_string(),
        })
    }

    fn validate(&self) -> Result<bool> {
        Ok(self.detect().integration_configured)
    }
}

impl HostIntegration for CodexIntegration {
    fn kind(&self) -> HostKind {
        HostKind::Codex
    }

    fn detect(&self) -> HostStatus {
        let binary_path = find_bin("codex");
        let integration_configured = binary_path.is_some() && check_mcp_list("codex");
        HostStatus {
            host: self.kind(),
            detected: binary_path.is_some(),
            binary_path,
            integration_configured,
        }
    }

    fn install(
        &self,
        steadloop_bin: &str,
        _scope: InstallScope,
        dry_run: bool,
    ) -> Result<InstallReceipt> {
        let args = [
            "mcp",
            "add",
            "steadloop",
            "--",
            steadloop_bin,
            "mcp",
            "serve",
        ];
        let cmd_str = run_host_cmd("codex", &args, dry_run)?;
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run,
            command_executed: cmd_str,
            notes: "Registered steadloop MCP server with OpenAI Codex".to_string(),
        })
    }

    fn uninstall(&self, _scope: InstallScope, dry_run: bool) -> Result<InstallReceipt> {
        let args = ["mcp", "remove", "steadloop"];
        let cmd_str = run_host_cmd("codex", &args, dry_run)?;
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run,
            command_executed: cmd_str,
            notes: "Removed steadloop MCP server from OpenAI Codex".to_string(),
        })
    }

    fn validate(&self) -> Result<bool> {
        Ok(self.detect().integration_configured)
    }
}

impl HostIntegration for GenericMcpIntegration {
    fn kind(&self) -> HostKind {
        HostKind::GenericMcp
    }

    fn detect(&self) -> HostStatus {
        HostStatus {
            host: self.kind(),
            detected: true,
            binary_path: None,
            integration_configured: false,
        }
    }

    fn install(
        &self,
        steadloop_bin: &str,
        _scope: InstallScope,
        _dry_run: bool,
    ) -> Result<InstallReceipt> {
        let snippet = serde_json::json!({
            "mcpServers": {
                "steadloop": {
                    "command": steadloop_bin,
                    "args": ["mcp", "serve"]
                }
            }
        });
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run: true,
            command_executed: serde_json::to_string_pretty(&snippet).unwrap(),
            notes: "Add this snippet to any MCP-compatible client configuration".to_string(),
        })
    }

    fn uninstall(&self, _scope: InstallScope, _dry_run: bool) -> Result<InstallReceipt> {
        Ok(InstallReceipt {
            host: self.kind(),
            dry_run: true,
            command_executed: "Remove `steadloop` from mcpServers".to_string(),
            notes: "Generic MCP removal".to_string(),
        })
    }

    fn validate(&self) -> Result<bool> {
        Ok(true)
    }
}

pub fn all_integrations() -> Vec<Box<dyn HostIntegration>> {
    vec![
        Box::new(ClaudeCodeIntegration),
        Box::new(AntigravityIntegration),
        Box::new(CodexIntegration),
        Box::new(GenericMcpIntegration),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_install_and_generic_json_work() {
        let claude = ClaudeCodeIntegration;
        let rec = claude
            .install("/usr/local/bin/steadloop", InstallScope::User, true)
            .unwrap();
        assert!(rec.dry_run);
        assert!(rec.command_executed.contains("claude mcp add"));

        let generic = GenericMcpIntegration;
        let g = generic
            .install("steadloop", InstallScope::User, true)
            .unwrap();
        assert!(g.command_executed.contains("\"steadloop\""));
    }
}
