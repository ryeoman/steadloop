use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};
use steadloop_core::{
    AgentRole, BlockedReason, ModelProfileConfig, ProviderHealthRecord, ProviderId, ProviderState,
    Result, RoutingPolicy, SteadloopError, TaskComplexity, TaskRecord,
};

#[derive(Debug, Clone)]
pub struct RouteDecision {
    pub provider: ProviderId,
    pub model: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct TaskRouter {
    models: HashMap<String, ModelProfileConfig>,
    without_commands: HashSet<ProviderId>,
}

impl TaskRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_models(models: HashMap<String, ModelProfileConfig>) -> Self {
        Self {
            models,
            ..Self::default()
        }
    }

    /// The agents that can't run commands, such as tests, on their own.
    pub fn without_commands(mut self, providers: impl IntoIterator<Item = ProviderId>) -> Self {
        self.without_commands = providers.into_iter().collect();
        self
    }

    pub fn select_provider(
        &self,
        task: &TaskRecord,
        health_records: &[ProviderHealthRecord],
        exclude_providers: &[ProviderId],
    ) -> Result<RouteDecision> {
        self.select_provider_with_override(task, health_records, exclude_providers, None)
    }

    pub fn select_provider_with_override(
        &self,
        task: &TaskRecord,
        health_records: &[ProviderHealthRecord],
        exclude_providers: &[ProviderId],
        preferred_override: Option<&ProviderId>,
    ) -> Result<RouteDecision> {
        let now = Utc::now();

        if let Some(override_pid) = preferred_override {
            let Some(record) = health_records.iter().find(|h| &h.provider == override_pid) else {
                return Err(SteadloopError::Conflict(format!(
                    "preferred provider '{override_pid}' is unknown or unconfigured"
                )));
            };
            if record.manually_disabled {
                return Err(SteadloopError::Conflict(format!(
                    "preferred provider '{override_pid}' is manually disabled"
                )));
            }
            if !record.is_routable_at(now) {
                return Err(SteadloopError::Conflict(format!(
                    "preferred provider '{override_pid}' is not currently routable (state: {})",
                    record.state
                )));
            }
            if exclude_providers.contains(override_pid) {
                return Err(SteadloopError::Conflict(format!(
                    "preferred provider '{override_pid}' is excluded for this attempt"
                )));
            }
            let model = self.select_model(&record.provider, task.role, task.complexity);
            return Ok(RouteDecision {
                provider: record.provider.clone(),
                model,
            });
        }

        let available: Vec<&ProviderHealthRecord> = health_records
            .iter()
            .filter(|h| h.is_routable_at(now) && !exclude_providers.contains(&h.provider))
            .collect();

        if available.is_empty() {
            let (reason, message) = classify_unavailability(health_records, now);
            return Err(SteadloopError::NoRoutableProvider {
                reason,
                message: message.to_string(),
            });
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

        let by_preference = preferred_order
            .iter()
            .filter_map(|pid| available.iter().find(|h| h.provider == *pid))
            .chain(
                available
                    .iter()
                    .filter(|h| !preferred_order.contains(&h.provider)),
            )
            .copied();
        // An agent that can't run tests hands in unchecked work, so it is the last choice for
        // changing code, unless the user asked for it.
        let needs_commands = task.role.expects_file_changes()
            && task.routing_policy != RoutingPolicy::PreferAntigravity;
        let chosen = by_preference
            .min_by_key(|h| needs_commands && self.without_commands.contains(&h.provider))
            .expect("available is not empty");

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

fn classify_unavailability(
    health_records: &[ProviderHealthRecord],
    now: DateTime<Utc>,
) -> (BlockedReason, &'static str) {
    let has_cooldown_waiting = health_records.iter().any(|h| {
        !h.manually_disabled
            && h.installed
            && h.state == ProviderState::RateLimited
            && h.cooldown_until.is_some_and(|until| until > now)
    });
    if has_cooldown_waiting {
        return (
            BlockedReason::CooldownWaiting,
            "all installed providers are unavailable or waiting on rate-limit cooldown",
        );
    }

    let has_auth_required = health_records
        .iter()
        .any(|h| !h.manually_disabled && h.installed && h.state == ProviderState::AuthRequired);
    if has_auth_required {
        return (
            BlockedReason::AuthRequired,
            "no routable provider available; provider authentication is required",
        );
    }

    let all_uninstalled_disabled_or_unavailable = health_records
        .iter()
        .all(|h| !h.installed || h.manually_disabled || h.state == ProviderState::Unavailable);
    if all_uninstalled_disabled_or_unavailable {
        return (
            BlockedReason::NoInstalledProvider,
            "no installed, enabled providers are available",
        );
    }

    (
        BlockedReason::NoAvailableProvider,
        "all configured providers are unavailable or excluded",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use steadloop_core::{EffortLevel, TaskId, TaskState};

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
    fn code_changes_go_to_agents_that_can_run_tests() {
        use ProviderId::{Antigravity, ClaudeCode, Codex, Custom};
        let pick = |role, policy, providers: &[ProviderId]| {
            let health: Vec<_> = providers
                .iter()
                .map(|p| {
                    let mut h = ProviderHealthRecord::unknown(p.clone());
                    h.state = ProviderState::Available;
                    h
                })
                .collect();
            let task = dummy_task(role, TaskComplexity::Medium, policy);
            TaskRouter::new()
                .without_commands([Antigravity, Custom("edits-only".into())])
                .select_provider(&task, &health, &[])
                .unwrap()
                .provider
        };
        let balanced = RoutingPolicy::Balanced;
        let all = [Antigravity, ClaudeCode, Codex];
        assert_eq!(pick(AgentRole::Coder, balanced, &all), ClaudeCode);
        for other in [Codex, Custom("mine".into())] {
            for policy in [balanced, RoutingPolicy::PreferClaude] {
                let two = [Antigravity, other.clone()];
                assert_eq!(pick(AgentRole::Tester, policy, &two), other);
            }
        }
        let edits_only = Custom("edits-only".into());
        let two = [edits_only.clone(), Custom("mine".into())];
        assert_eq!(pick(AgentRole::Coder, balanced, &two), two[1]);
        assert_eq!(pick(AgentRole::Reviewer, balanced, &two), edits_only);
        assert_eq!(
            pick(AgentRole::Coder, balanced, &[Antigravity]),
            Antigravity
        );
        assert_eq!(pick(AgentRole::Reviewer, balanced, &all), Antigravity);
        assert_eq!(
            pick(AgentRole::Coder, RoutingPolicy::PreferAntigravity, &all),
            Antigravity
        );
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

    #[test]
    fn select_provider_classifies_mixed_unavailability_by_precedence() {
        let router = TaskRouter::new();
        let task = dummy_task(
            AgentRole::Coder,
            TaskComplexity::Medium,
            RoutingPolicy::Balanced,
        );

        let mut rl = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        rl.installed = true;
        rl.state = ProviderState::RateLimited;
        rl.cooldown_until = Some(Utc::now() + chrono::Duration::seconds(60));

        let mut auth = ProviderHealthRecord::unknown(ProviderId::Antigravity);
        auth.installed = true;
        auth.state = ProviderState::AuthRequired;

        let mut disabled = ProviderHealthRecord::unknown(ProviderId::Codex);
        disabled.installed = true;
        disabled.manually_disabled = true;
        disabled.state = ProviderState::Available;

        // RateLimited + AuthRequired + disabled -> CooldownWaiting
        let err = router
            .select_provider(&task, &[rl.clone(), auth.clone(), disabled.clone()], &[])
            .unwrap_err();
        assert!(matches!(
            err,
            SteadloopError::NoRoutableProvider {
                reason: BlockedReason::CooldownWaiting,
                ..
            }
        ));

        // AuthRequired + disabled -> AuthRequired
        rl.state = ProviderState::Unavailable;
        let err = router
            .select_provider(&task, &[rl.clone(), auth.clone(), disabled.clone()], &[])
            .unwrap_err();
        assert!(matches!(
            err,
            SteadloopError::NoRoutableProvider {
                reason: BlockedReason::AuthRequired,
                ..
            }
        ));

        // All disabled/uninstalled -> NoInstalledProvider
        auth.state = ProviderState::Unavailable;
        let err = router
            .select_provider(&task, &[rl, auth, disabled], &[])
            .unwrap_err();
        assert!(matches!(
            err,
            SteadloopError::NoRoutableProvider {
                reason: BlockedReason::NoInstalledProvider,
                ..
            }
        ));
    }

    #[test]
    fn preferred_override_respects_routable_and_disabled_guards() {
        let router = TaskRouter::new();
        let task = dummy_task(
            AgentRole::Coder,
            TaskComplexity::Medium,
            RoutingPolicy::Balanced,
        );
        let mut claude = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        claude.state = ProviderState::Available;
        let mut agy = ProviderHealthRecord::unknown(ProviderId::Antigravity);
        agy.state = ProviderState::Available;
        agy.manually_disabled = true;

        assert_eq!(
            router
                .select_provider_with_override(
                    &task,
                    &[claude.clone(), agy.clone()],
                    &[],
                    Some(&ProviderId::ClaudeCode),
                )
                .unwrap()
                .provider,
            ProviderId::ClaudeCode
        );
        assert!(matches!(
            router.select_provider_with_override(
                &task,
                &[claude, agy],
                &[],
                Some(&ProviderId::Antigravity),
            ),
            Err(SteadloopError::Conflict(_))
        ));
    }

    #[test]
    fn select_provider_falls_back_to_no_available_provider_when_installed_unknown_or_excluded() {
        let router = TaskRouter::new();
        let task = dummy_task(
            AgentRole::Coder,
            TaskComplexity::Medium,
            RoutingPolicy::Balanced,
        );

        let mut unknown_installed = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        unknown_installed.installed = true;
        unknown_installed.state = ProviderState::Unknown;

        let err = router
            .select_provider(&task, &[unknown_installed], &[])
            .unwrap_err();
        assert!(matches!(
            err,
            SteadloopError::NoRoutableProvider {
                reason: BlockedReason::NoAvailableProvider,
                ..
            }
        ));

        let mut excluded_avail = ProviderHealthRecord::unknown(ProviderId::Antigravity);
        excluded_avail.installed = true;
        excluded_avail.state = ProviderState::Available;

        let err = router
            .select_provider(&task, &[excluded_avail], &[ProviderId::Antigravity])
            .unwrap_err();
        assert!(matches!(
            err,
            SteadloopError::NoRoutableProvider {
                reason: BlockedReason::NoAvailableProvider,
                ..
            }
        ));
    }

    #[test]
    fn preferred_override_rejects_unroutable_missing_or_excluded_and_overrides_policy() {
        let router = TaskRouter::new();
        let task = dummy_task(
            AgentRole::Architect,
            TaskComplexity::Medium,
            RoutingPolicy::PreferClaude,
        );

        let mut claude = ProviderHealthRecord::unknown(ProviderId::ClaudeCode);
        claude.installed = true;
        claude.state = ProviderState::Available;

        let mut codex = ProviderHealthRecord::unknown(ProviderId::Codex);
        codex.installed = true;
        codex.state = ProviderState::Available;

        let mut agy = ProviderHealthRecord::unknown(ProviderId::Antigravity);
        agy.installed = true;
        agy.state = ProviderState::RateLimited;
        agy.cooldown_until = Some(Utc::now() + chrono::Duration::seconds(60));

        // Override beats RoutingPolicy::PreferClaude when routable
        assert_eq!(
            router
                .select_provider_with_override(
                    &task,
                    &[claude.clone(), codex.clone(), agy.clone()],
                    &[],
                    Some(&ProviderId::Codex),
                )
                .unwrap()
                .provider,
            ProviderId::Codex
        );

        // Rate-limited override -> Conflict
        assert!(matches!(
            router.select_provider_with_override(
                &task,
                &[claude.clone(), agy],
                &[],
                Some(&ProviderId::Antigravity),
            ),
            Err(SteadloopError::Conflict(_))
        ));

        // Excluded override -> Conflict
        assert!(matches!(
            router.select_provider_with_override(
                &task,
                &[claude.clone()],
                &[ProviderId::ClaudeCode],
                Some(&ProviderId::ClaudeCode),
            ),
            Err(SteadloopError::Conflict(_))
        ));

        // Missing from health_records -> Conflict
        assert!(matches!(
            router.select_provider_with_override(&task, &[claude], &[], Some(&ProviderId::Codex),),
            Err(SteadloopError::Conflict(_))
        ));
    }
}
