use chrono::Utc;
use std::collections::HashMap;
use steadloop_core::{
    AgentRole, ModelProfileConfig, ProviderHealthRecord, ProviderId, Result, RoutingPolicy,
    SteadloopError, TaskComplexity, TaskRecord,
};

#[derive(Debug, Clone)]
pub struct RouteDecision {
    pub provider: ProviderId,
    pub model: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct TaskRouter {
    models: HashMap<String, ModelProfileConfig>,
}

impl TaskRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_models(models: HashMap<String, ModelProfileConfig>) -> Self {
        Self { models }
    }

    pub fn select_provider(
        &self,
        task: &TaskRecord,
        health_records: &[ProviderHealthRecord],
        exclude_providers: &[ProviderId],
    ) -> Result<RouteDecision> {
        let now = Utc::now();
        let available: Vec<&ProviderHealthRecord> = health_records
            .iter()
            .filter(|h| h.is_routable_at(now) && !exclude_providers.contains(&h.provider))
            .collect();

        if available.is_empty() {
            return Err(SteadloopError::NoAvailableProvider(
                "all configured providers are unavailable, unauthenticated, or in cooldown"
                    .to_string(),
            ));
        }

        let preferred_order = match task.routing_policy {
            RoutingPolicy::PreferClaude | RoutingPolicy::FailoverOnly => vec![
                ProviderId::ClaudeCode,
                ProviderId::Antigravity,
                ProviderId::Codex,
            ],
            RoutingPolicy::PreferAntigravity => vec![
                ProviderId::Antigravity,
                ProviderId::ClaudeCode,
                ProviderId::Codex,
            ],
            RoutingPolicy::Balanced => match task.role {
                AgentRole::Planner
                | AgentRole::Architect
                | AgentRole::Debugger
                | AgentRole::Integrator => vec![
                    ProviderId::ClaudeCode,
                    ProviderId::Antigravity,
                    ProviderId::Codex,
                ],
                AgentRole::Coder
                | AgentRole::Reviewer
                | AgentRole::Tester
                | AgentRole::Researcher => vec![
                    ProviderId::Antigravity,
                    ProviderId::ClaudeCode,
                    ProviderId::Codex,
                ],
            },
            RoutingPolicy::BestAvailable | RoutingPolicy::LowestEstimatedCost => vec![
                ProviderId::ClaudeCode,
                ProviderId::Antigravity,
                ProviderId::Codex,
            ],
        };

        let chosen = preferred_order
            .into_iter()
            .find_map(|pid| available.iter().find(|h| h.provider == pid).copied())
            .unwrap_or(available[0]);

        let model = self.select_model(&chosen.provider, task.role, task.complexity);
        Ok(RouteDecision {
            provider: chosen.provider.clone(),
            model,
        })
    }

    pub fn select_model(
        &self,
        provider: &ProviderId,
        role: AgentRole,
        complexity: TaskComplexity,
    ) -> Option<String> {
        let profile = self.models.get(provider.as_str())?;
        if matches!(
            role,
            AgentRole::Architect | AgentRole::Planner | AgentRole::Debugger | AgentRole::Reviewer
        ) || complexity == TaskComplexity::High
        {
            return profile
                .high_reasoning
                .clone()
                .or_else(|| profile.default_model.clone());
        }
        if complexity == TaskComplexity::Low {
            return profile
                .fast
                .clone()
                .or_else(|| profile.default_model.clone());
        }
        profile.default_model.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use steadloop_core::{EffortLevel, ProviderState, TaskId, TaskState};

    fn dummy_task(
        role: AgentRole,
        complexity: TaskComplexity,
        policy: RoutingPolicy,
    ) -> TaskRecord {
        let now = Utc::now();
        TaskRecord {
            id: TaskId::new(),
            title: "t".into(),
            prompt: "p".into(),
            role,
            complexity,
            effort: EffortLevel::Medium,
            repo_path: PathBuf::from("."),
            base_branch: None,
            worktree_path: None,
            branch_name: None,
            routing_policy: policy,
            state: TaskState::Pending,
            assigned_provider: None,
            assigned_model: None,
            attempt_count: 0,
            handoff_count: 0,
            lease_owner: None,
            lease_pid: None,
            lease_expires_at: None,
            idempotency_key: None,
            acceptance_criteria: vec![],
            last_error: None,
            created_at: now,
            updated_at: now,
            archived_at: None,
            provider_lineage: vec![],
            depends_on: vec![],
            blocked_reason: None,
            cooldown_retry_count: 0,
        }
    }

    #[test]
    fn falls_back_to_single_available_provider_and_omits_unconfigured_model() {
        let router = TaskRouter::new();
        let mut claude = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        claude.state = ProviderState::RateLimited;
        claude.cooldown_until = Some(Utc::now() + chrono::Duration::seconds(120));

        let mut agy = ProviderHealthRecord::unknown(ProviderId::Antigravity);
        agy.state = ProviderState::Available;

        let task = dummy_task(
            AgentRole::Architect,
            TaskComplexity::Medium,
            RoutingPolicy::PreferClaude,
        );
        let decision = router.select_provider(&task, &[claude, agy], &[]).unwrap();
        assert_eq!(decision.provider, ProviderId::Antigravity);
        assert_eq!(decision.model, None);
    }

    #[test]
    fn resolves_configured_model_profile_by_role_and_complexity() {
        let mut models = HashMap::new();
        models.insert(
            "antigravity".to_string(),
            ModelProfileConfig {
                high_reasoning: Some("custom-high".into()),
                default_model: Some("custom-default".into()),
                fast: Some("custom-fast".into()),
            },
        );
        let router = TaskRouter::with_models(models);

        assert_eq!(
            router.select_model(
                &ProviderId::Antigravity,
                AgentRole::Planner,
                TaskComplexity::Medium
            ),
            Some("custom-high".into())
        );
        assert_eq!(
            router.select_model(
                &ProviderId::Antigravity,
                AgentRole::Coder,
                TaskComplexity::Medium
            ),
            Some("custom-default".into())
        );
        assert_eq!(
            router.select_model(
                &ProviderId::Antigravity,
                AgentRole::Coder,
                TaskComplexity::Low
            ),
            Some("custom-fast".into())
        );
        assert_eq!(
            router.select_model(
                &ProviderId::ClaudeCode,
                AgentRole::Coder,
                TaskComplexity::Medium
            ),
            None
        );
    }
}
