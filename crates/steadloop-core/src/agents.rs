//! Agents that the user adds with a file in `<home>/agents/`, instead of with code.

use crate::ids::ProviderId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SESSION_ID_PLACEHOLDER: &str = "{session_id}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentBilling {
    /// The agent's own login is part of a plan.
    Subscription,
    /// Every request costs money. Only runs when `billing.allow_api_fallback` is on.
    Api,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellCommands {
    #[default]
    Deny,
    Allow,
}

fn default_silence_limit_secs() -> u64 {
    180
}

/// The contents of one agent file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSettings {
    pub name: String,
    /// A program on PATH, or a full path. It must speak the Agent Client Protocol on stdio.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub billing: AgentBilling,
    #[serde(default)]
    pub shell_commands: ShellCommands,
    /// Shown to the user to copy. Holds `{session_id}`.
    #[serde(default)]
    pub resume: Option<String>,
    /// How long the agent may send nothing while no tool is running, before the task moves on.
    #[serde(default = "default_silence_limit_secs")]
    pub silence_limit_secs: u64,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Added to the launch while `shell_commands` is "deny", to hide the shell from the model.
    /// Many agents end their run as soon as a command is refused.
    #[serde(default)]
    pub without_shell: ExtraLaunch,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraLaunch {
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentDefinition {
    pub id: ProviderId,
    pub path: PathBuf,
    #[serde(flatten)]
    pub settings: AgentSettings,
}

impl AgentDefinition {
    pub fn resume_command(&self, session_id: &str) -> Option<String> {
        self.settings
            .resume
            .as_ref()
            .map(|r| r.replace(SESSION_ID_PLACEHOLDER, session_id))
    }

    pub fn may_run(&self, allow_api_fallback: bool) -> bool {
        self.settings.billing == AgentBilling::Subscription || allow_api_fallback
    }

    fn parse(path: &Path, raw: &str) -> Result<Self, String> {
        let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let id = check_agent_id(id)?;
        let settings: AgentSettings = toml::from_str(raw).map_err(|e| e.to_string())?;
        settings.check()?;
        Ok(Self {
            id,
            path: path.to_path_buf(),
            settings,
        })
    }
}

impl AgentSettings {
    pub fn launch_args(&self) -> impl Iterator<Item = &String> {
        self.args.iter().chain(
            self.extra_launch()
                .into_iter()
                .flat_map(|extra| &extra.args),
        )
    }

    /// Later entries replace earlier ones with the same name.
    pub fn launch_env(&self) -> impl Iterator<Item = (&String, &String)> {
        self.env
            .iter()
            .chain(self.extra_launch().into_iter().flat_map(|extra| &extra.env))
    }

    fn extra_launch(&self) -> Option<&ExtraLaunch> {
        (self.shell_commands == ShellCommands::Deny).then_some(&self.without_shell)
    }

    fn check(&self) -> Result<(), String> {
        if self.command.trim().is_empty() {
            return Err("`command` is empty".to_string());
        }
        if self.silence_limit_secs == 0 {
            return Err("`silence_limit_secs` must be at least 1".to_string());
        }
        if let Some(resume) = &self.resume
            && !resume.contains(SESSION_ID_PLACEHOLDER)
        {
            return Err(format!("`resume` must contain {SESSION_ID_PLACEHOLDER}"));
        }
        for key in self.env.keys().chain(self.without_shell.env.keys()) {
            if key.starts_with("STEADLOOP_") {
                return Err(format!(
                    "`env` can't set {key}, which Steadloop uses itself"
                ));
            }
            if is_api_key_var(key) && self.billing == AgentBilling::Subscription {
                return Err(format!(
                    "`env` sets {key}, so `billing` must be \"api\" instead of \"subscription\""
                ));
            }
        }
        Ok(())
    }
}

/// True for variables that hold a pay-per-use key, such as `OPENAI_API_KEY`.
pub fn is_api_key_var(name: &str) -> bool {
    name.to_ascii_uppercase().ends_with("_API_KEY")
}

pub fn agents_dir(home: &Path) -> PathBuf {
    home.join("agents")
}

/// Checks an id that the user chose. The built-in ids and their short forms are reserved.
pub fn check_agent_id(id: &str) -> Result<ProviderId, String> {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    if id.is_empty() || !id.chars().all(allowed) {
        return Err(format!(
            "\"{id}\" can't be an agent id: use only a-z, 0-9, - and _"
        ));
    }
    match ProviderId::parse(id) {
        parsed @ ProviderId::Custom(_) => Ok(parsed),
        built_in => Err(format!("\"{id}\" is reserved for the built-in {built_in}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentFileProblem {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AgentFiles {
    pub agents: Vec<AgentDefinition>,
    /// Files that were skipped. The other agents still work.
    pub problems: Vec<AgentFileProblem>,
}

impl AgentFiles {
    /// Reads `<home>/agents/*.toml`. Files in a repository are never read, because they name a
    /// program to run.
    pub fn load(home: &Path) -> Self {
        let mut found = Self::default();
        let Ok(entries) = std::fs::read_dir(agents_dir(home)) else {
            return found;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "toml"))
            .collect();
        paths.sort();
        for path in paths {
            let parsed = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|raw| AgentDefinition::parse(&path, &raw));
            match parsed {
                Ok(agent) => found.agents.push(agent),
                Err(message) => found.problems.push(AgentFileProblem { path, message }),
            }
        }
        found
    }

    pub fn get(&self, id: &ProviderId) -> Option<&AgentDefinition> {
        self.agents.iter().find(|a| a.id == *id)
    }
}

/// Ready-made agent files, by agent id.
pub const AGENT_TEMPLATES: &[(&str, &str)] = &[
    ("copilot", include_str!("agent_templates/copilot.toml")),
    ("gemini", include_str!("agent_templates/gemini.toml")),
    ("opencode", include_str!("agent_templates/opencode.toml")),
];

pub fn agent_template(id: &str) -> Option<&'static str> {
    AGENT_TEMPLATES
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, text)| *text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "name = \"X\"\ncommand = \"x\"\nbilling = \"subscription\"\n";

    fn parse(file: &str, raw: &str) -> Result<AgentDefinition, String> {
        AgentDefinition::parse(Path::new(file), raw)
    }

    #[test]
    fn every_template_is_valid_and_keeps_shell_commands_off() {
        for (id, text) in AGENT_TEMPLATES {
            let agent = parse(&format!("{id}.toml"), text).unwrap();
            assert_eq!(agent.settings.shell_commands, ShellCommands::Deny, "{id}");
        }
    }

    #[test]
    fn a_minimal_file_gets_safe_defaults() {
        let agent = parse("my-agent.toml", MINIMAL).unwrap();
        assert_eq!(agent.id, ProviderId::Custom("my-agent".into()));
        assert_eq!(agent.settings.shell_commands, ShellCommands::Deny);
        assert_eq!(agent.settings.silence_limit_secs, 180);
        assert_eq!(agent.resume_command("s1"), None);
    }

    #[test]
    fn the_shell_is_hidden_only_while_it_is_denied() {
        let raw = format!(
            "{MINIMAL}args = [\"acp\"]\n[env]\nA = \"ask\"\n\
             [without_shell]\nargs = [\"--no-shell\"]\nenv = {{ A = \"deny\" }}\n"
        );
        let launch = |raw: &str| {
            let settings = parse("x.toml", raw).unwrap().settings;
            let env: BTreeMap<_, _> = settings.launch_env().collect();
            let value = env[&"A".to_string()].clone();
            (settings.launch_args().cloned().collect::<Vec<_>>(), value)
        };
        assert_eq!(
            launch(&raw),
            (vec!["acp".into(), "--no-shell".into()], "deny".into())
        );
        assert_eq!(
            launch(&format!("shell_commands = \"allow\"\n{raw}")),
            (vec!["acp".into()], "ask".into())
        );
    }

    #[test]
    fn mistakes_are_refused_with_a_reason() {
        for (file, extra, expected) in [
            ("claude.toml", "", "reserved"),
            ("My Agent.toml", "", "a-z"),
            ("x.toml", "shel_commands = \"allow\"", "shel_commands"),
            ("x.toml", "resume = \"x --resume\"", "{session_id}"),
            ("x.toml", "[env]\nOPENAI_API_KEY = \"k\"", "billing"),
            (
                "x.toml",
                "[without_shell.env]\nSTEADLOOP_DELEGATION_DEPTH = \"0\"",
                "STEADLOOP_",
            ),
        ] {
            let error = parse(file, &format!("{MINIMAL}{extra}")).unwrap_err();
            assert!(error.contains(expected), "{file}: {error}");
        }
        assert!(parse("x.toml", "name = \"X\"\ncommand = \"x\"").is_err());
    }

    #[test]
    fn one_bad_file_does_not_stop_the_others() {
        let home = std::env::temp_dir().join(format!("sl-agents-{}", uuid::Uuid::new_v4()));
        let dir = agents_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("good.toml"), MINIMAL).unwrap();
        std::fs::write(dir.join("bad.toml"), "name = ").unwrap();
        std::fs::write(dir.join("notes.txt"), "not an agent").unwrap();

        let found = AgentFiles::load(&home);
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(found.agents.len(), 1);
        assert_eq!(found.problems.len(), 1);
        assert!(found.problems[0].path.ends_with("bad.toml"));
    }

    #[test]
    fn paid_agents_need_api_fallback() {
        let paid = parse("x.toml", &MINIMAL.replace("subscription", "api")).unwrap();
        assert!(!paid.may_run(false));
        assert!(paid.may_run(true));
    }
}
