use chrono::Utc;
use steadloop_core::{
    AgentRole, ProviderHealthRecord, ProviderId, Result, RoutingPolicy, SteadloopError,
    TaskComplexity, TaskRecord,
};

#[derive(Debug, Clone)]
pub struct RouteDecision {
    pub provider: ProviderId,
    pub model: String,
}

#[derive(Debug, Default, Clone)]
pub struct TaskRouter;

impl TaskRouter {
    pub fn new() -> Self {
        Self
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
    ) -> String {
        match provider {
            ProviderId::ClaudeCode => match (role, complexity) {
                (AgentRole::Architect | AgentRole::Planner | AgentRole::Debugger, _)
                | (_, TaskComplexity::High) => "opus".to_string(),
                (_, TaskComplexity::Low) => "haiku".to_string(),
                _ => "sonnet".to_string(),
            },
            ProviderId::Antigravity => match (role, complexity) {
                (AgentRole::Architect | AgentRole::Planner | AgentRole::Reviewer, _)
                | (_, TaskComplexity::High) => "Gemini Neon".to_string(),
                _ => "Gemini Helium".to_string(),
            },
            ProviderId::Codex => "o3".to_string(),
            ProviderId::Custom(name) => format!("{name}-default"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use steadloop_core::{EffortLevel, ProviderState, TaskId, TaskState};
    use std::path::PathBuf;

    fn dummy_task(role: AgentRole, policy: RoutingPolicy) -> TaskRecord {
        let now = Utc::now();
        TaskRecord {
            id: TaskId::new(),
            title: "t".into(),
            prompt: "p".into(),
            role,
            complexity: TaskComplexity::Medium,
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
        }
    }

    #[test]
    fn falls_back_to_single_available_provider() {
        let router = TaskRouter::new();
        let mut claude = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        claude.state = ProviderState::RateLimited;
        claude.cooldown_until = Some(Utc::now() + chrono::Duration::seconds(120));

        let mut agy = ProviderHealthRecord::unknown(ProviderId::Antigravity);
        agy.state = ProviderState::Available;

        let task = dummy_task(AgentRole::Architect, RoutingPolicy::PreferClaude);
        let decision = router.select_provider(&task, &[claude, agy], &[]).unwrap();
        assert_eq!(decision.provider, ProviderId::Antigravity);
    }
}
