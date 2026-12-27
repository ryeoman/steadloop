use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use uuid::Uuid;

macro_rules! define_uuid_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub struct $name(pub String);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::new_v4().to_string())
            }

            pub fn from_string(s: impl Into<String>) -> Self {
                Self(s.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

define_uuid_id!(TaskId);
define_uuid_id!(ExecutionId);
define_uuid_id!(CheckpointId);
define_uuid_id!(ProjectId);

/// Written to JSON as a plain string, such as `"claude_code"` or `"opencode"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProviderId {
    ClaudeCode,
    Antigravity,
    Codex,
    Custom(String),
}

impl ProviderId {
    pub fn as_str(&self) -> &str {
        match self {
            ProviderId::ClaudeCode => "claude_code",
            ProviderId::Antigravity => "antigravity",
            ProviderId::Codex => "codex",
            ProviderId::Custom(s) => s.as_str(),
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude_code" | "claude-code" => ProviderId::ClaudeCode,
            "antigravity" | "agy" => ProviderId::Antigravity,
            "codex" | "openai_codex" | "codex-cli" => ProviderId::Codex,
            other => ProviderId::Custom(other.to_string()),
        }
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl Serialize for ProviderId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ProviderId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Id(String),
            /// How versions up to 0.6 wrote an id that is not built in.
            Legacy {
                custom: String,
            },
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Id(id) | Repr::Legacy { custom: id } => ProviderId::parse(&id),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ids_are_plain_strings_in_json() {
        for (id, json) in [
            (ProviderId::ClaudeCode, r#""claude_code""#),
            (ProviderId::Custom("opencode".into()), r#""opencode""#),
        ] {
            assert_eq!(serde_json::to_string(&id).unwrap(), json);
            assert_eq!(serde_json::from_str::<ProviderId>(json).unwrap(), id);
        }
    }

    #[test]
    fn provider_ids_from_older_versions_still_load() {
        assert_eq!(
            serde_json::from_str::<ProviderId>(r#"{"custom":"opencode"}"#).unwrap(),
            ProviderId::Custom("opencode".into())
        );
    }
}
