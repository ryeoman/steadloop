use crate::error::{Result, SteadloopError};
use crate::models::{BillingPolicy, RoutingPolicy};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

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
