use crate::error::{Result, SteadloopError};
use crate::models::{BillingPolicy, RoutingPolicy};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Set on every agent that Steadloop starts, and inherited by the tools that the agent starts.
pub const DELEGATION_DEPTH_ENV: &str = "STEADLOOP_DELEGATION_DEPTH";

/// True when this process was started by an agent that is working on a Steadloop task.
pub fn started_by_steadloop_agent() -> bool {
    std::env::var(DELEGATION_DEPTH_ENV).is_ok_and(|depth| is_nested_depth(&depth))
}

/// A value that can't be read counts as nested, so that a mistake can't lift the limit.
fn is_nested_depth(depth: &str) -> bool {
    depth.trim().parse::<u32>().map_or(true, |depth| depth > 0)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProfileConfig {
    pub high_reasoning: Option<String>,
    pub default_model: Option<String>,
    pub fast: Option<String>,
}

fn default_check_updates() -> bool {
    true
}

fn default_update_repo() -> String {
    "ryeoman/steadloop".to_string()
}

fn default_max_concurrent_tasks() -> usize {
    4
}

fn default_max_cooldown_resumes() -> u32 {
    12
}

fn default_scheduler_sweep_secs() -> u64 {
    30
}

fn default_sse_ring_buffer_size() -> usize {
    2048
}

fn default_sse_keepalive_secs() -> u64 {
    15
}

fn default_shutdown_drain_secs() -> u64 {
    15
}

fn default_cancel_grace_secs() -> u64 {
    3
}

fn default_check_timeout_secs() -> u64 {
    1800
}

fn default_max_check_repairs() -> u32 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteadloopConfig {
    pub home_dir: PathBuf,
    pub db_path: PathBuf,
    pub api_bind: String,
    pub auth_token_path: PathBuf,
    pub pid_file_path: PathBuf,
    pub default_routing_policy: RoutingPolicy,
    pub billing: BillingPolicy,
    pub max_handoffs: u32,
    pub max_transient_retries: u32,
    pub max_delegation_depth: u32,
    pub rate_limit_cooldown_secs: u64,
    pub lease_duration_secs: u64,
    pub execution_timeout_secs: u64,
    #[serde(default)]
    pub models: HashMap<String, ModelProfileConfig>,
    #[serde(default = "default_check_updates")]
    pub check_updates: bool,
    #[serde(default = "default_update_repo")]
    pub update_repo: String,
    #[serde(default = "default_max_concurrent_tasks")]
    pub max_concurrent_tasks: usize,
    #[serde(default = "default_max_cooldown_resumes")]
    pub max_cooldown_resumes: u32,
    #[serde(default = "default_scheduler_sweep_secs")]
    pub scheduler_sweep_secs: u64,
    #[serde(default = "default_sse_ring_buffer_size")]
    pub sse_ring_buffer_size: usize,
    #[serde(default = "default_sse_keepalive_secs")]
    pub sse_keepalive_secs: u64,
    #[serde(default = "default_shutdown_drain_secs")]
    pub shutdown_drain_secs: u64,
    #[serde(default = "default_cancel_grace_secs")]
    pub cancel_grace_secs: u64,
    /// How long a project's setup or check command may run.
    #[serde(default = "default_check_timeout_secs")]
    pub check_timeout_secs: u64,
    /// How often failed checks go back to an agent before a person has to look.
    #[serde(default = "default_max_check_repairs")]
    pub max_check_repairs: u32,
}

impl SteadloopConfig {
    pub fn default_home_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("STEADLOOP_HOME") {
            return PathBuf::from(dir);
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".steadloop");
        }
        PathBuf::from(".steadloop")
    }

    pub fn for_home(home_dir: impl AsRef<Path>) -> Self {
        let home = home_dir.as_ref().to_path_buf();
        Self {
            db_path: home.join("steadloop.db"),
            api_bind: "127.0.0.1:47821".to_string(),
            auth_token_path: home.join("auth.token"),
            pid_file_path: home.join("steadloopd.pid"),
            home_dir: home,
            default_routing_policy: RoutingPolicy::Balanced,
            billing: BillingPolicy::default(),
            max_handoffs: 6,
            max_transient_retries: 2,
            max_delegation_depth: 2,
            rate_limit_cooldown_secs: 300,
            lease_duration_secs: 600,
            execution_timeout_secs: 900,
            models: HashMap::new(),
            check_updates: true,
            update_repo: default_update_repo(),
            max_concurrent_tasks: default_max_concurrent_tasks(),
            max_cooldown_resumes: default_max_cooldown_resumes(),
            scheduler_sweep_secs: default_scheduler_sweep_secs(),
            sse_ring_buffer_size: default_sse_ring_buffer_size(),
            sse_keepalive_secs: default_sse_keepalive_secs(),
            shutdown_drain_secs: default_shutdown_drain_secs(),
            cancel_grace_secs: default_cancel_grace_secs(),
            check_timeout_secs: default_check_timeout_secs(),
            max_check_repairs: default_max_check_repairs(),
        }
    }

    pub fn load_or_default() -> Result<Self> {
        let home = Self::default_home_dir();
        let config_path = home.join("config.toml");
        if config_path.exists() {
            let raw = fs::read_to_string(&config_path)?;
            toml::from_str(&raw).map_err(|e| SteadloopError::Config(e.to_string()))
        } else {
            Ok(Self::for_home(home))
        }
    }

    pub fn ensure_home_dir(&self) -> Result<()> {
        fs::create_dir_all(&self.home_dir)?;
        Ok(())
    }

    pub fn ensure_auth_token(&self) -> Result<String> {
        self.ensure_home_dir()?;
        if self.auth_token_path.exists() {
            let token = fs::read_to_string(&self.auth_token_path)?
                .trim()
                .to_string();
            if !token.is_empty() {
                return Ok(token);
            }
        }
        let token = uuid::Uuid::new_v4().to_string();
        fs::write(&self.auth_token_path, format!("{token}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.auth_token_path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_depth_zero_is_outside_an_agent() {
        assert!(!is_nested_depth("0"));
        assert!(is_nested_depth("1"));
        assert!(is_nested_depth("not a number"));
    }

    #[test]
    fn legacy_config_toml_deserializes_with_v06_defaults() {
        let raw = r#"
            home_dir = "/tmp/sl"
            db_path = "/tmp/sl/steadloop.db"
            api_bind = "127.0.0.1:47821"
            auth_token_path = "/tmp/sl/auth.token"
            pid_file_path = "/tmp/sl/steadloopd.pid"
            default_routing_policy = "balanced"
            max_handoffs = 6
            max_transient_retries = 2
            max_delegation_depth = 2
            rate_limit_cooldown_secs = 300
            lease_duration_secs = 600
            execution_timeout_secs = 900
            [billing]
            mode = "subscription_only"
            allow_api_fallback = false
        "#;
        let cfg: SteadloopConfig = toml::from_str(raw).unwrap();
        assert_eq!(cfg.max_concurrent_tasks, 4);
        assert_eq!(cfg.max_cooldown_resumes, 12);
        assert_eq!(cfg.scheduler_sweep_secs, 30);
        assert_eq!(cfg.sse_ring_buffer_size, 2048);
        assert_eq!(cfg.sse_keepalive_secs, 15);
        assert_eq!(cfg.shutdown_drain_secs, 15);
        assert_eq!(cfg.cancel_grace_secs, 3);
        assert_eq!(cfg.check_timeout_secs, 1800);
        assert_eq!(cfg.max_check_repairs, 2);
    }
}
