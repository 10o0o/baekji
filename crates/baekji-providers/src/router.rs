use crate::anthropic_messages::AnthropicMessagesProvider;
use crate::auth::{AuthStore, OpenAiPkceClient};
use crate::evaluator::NativeProviderEvaluator;
use crate::openai_completions::OpenAiCompletionsProvider;
use crate::openai_responses::OpenAiResponsesProvider;
use crate::registry::{ProviderKind, ProviderRegistry};
use crate::traits::{DelegatedEvaluator, NativeProvider, ProviderError, TurnRequest};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use baekji_protocol::{
    AssistantTurn, AuthScheme, HarnessConfig, ModelRef, ProfilesConfig, StreamDelta, WireProtocol,
};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Placeholder provider used in interactive TUI when no provider credentials are configured yet,
/// allowing zero-config first launch and in-TUI `/connect` onboarding.
pub struct UnconfiguredProvider {
    provider_name: String,
}

impl UnconfiguredProvider {
    pub fn new(provider_name: impl Into<String>) -> Self {
        Self {
            provider_name: provider_name.into(),
        }
    }
}

#[async_trait]
impl NativeProvider for UnconfiguredProvider {
    fn provider_id(&self) -> &str {
        &self.provider_name
    }

    fn supports_openai_lark_grammar(&self, _model_id: &str) -> bool {
        false
    }

    async fn stream_turn(
        &self,
        _req: &TurnRequest,
        _delta_tx: mpsc::UnboundedSender<StreamDelta>,
        _cancel: CancellationToken,
    ) -> Result<AssistantTurn, ProviderError> {
        Err(ProviderError::Auth {
            provider: self.provider_name.clone(),
            message: format!(
                "Provider '{}' is not connected yet. Run `/connect` to sign in or save an API key.",
                self.provider_name
            ),
        })
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedRoute {
    pub profile_name: String,
    pub active_model: ModelRef,
    pub fallback_chain: Vec<ModelRef>,
}

pub struct SubscriptionRouter {
    harness_cfg: HarnessConfig,
    profiles_cfg: ProfilesConfig,
    auth_store: AuthStore,
    registry: ProviderRegistry,
}

impl SubscriptionRouter {
    pub fn new(
        harness_cfg: HarnessConfig,
        profiles_cfg: ProfilesConfig,
        auth_store: AuthStore,
    ) -> Self {
        let registry = ProviderRegistry::from_config(&harness_cfg);
        Self {
            harness_cfg,
            profiles_cfg,
            auth_store,
            registry,
        }
    }

    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }

    pub fn is_provider_connected(&self, provider: &str) -> bool {
        self.registry.is_connected(&self.auth_store, provider)
    }

    pub fn profiles_config(&self) -> &ProfilesConfig {
        &self.profiles_cfg
    }

    /// Selects the session-pinned primary model at session start.
    pub fn resolve_initial_route(
        &self,
        profile_override: Option<&str>,
        model_override: Option<&str>,
        use_frontier: bool,
        _now_utc: DateTime<Utc>,
    ) -> Result<ResolvedRoute> {
        let profile_name = profile_override
            .unwrap_or(&self.harness_cfg.default_profile)
            .to_string();
        let entry = self.profiles_cfg.get(&profile_name)?;

        let active_model = if let Some(explicit) = model_override {
            ModelRef::parse(explicit)?
        } else if use_frontier {
            if entry.frontier_default.trim().is_empty() {
                bail!("profile '{profile_name}' has no frontier_default configured");
            }
            ModelRef::parse(&entry.frontier_default)?
        } else {
            ModelRef::parse(&entry.worker_default)?
        };

        let mut fallback_chain = Vec::new();
        for spec in &entry.fallback_chain {
            let m = ModelRef::parse(spec)?;
            if m.canonical_key() != active_model.canonical_key() {
                fallback_chain.push(m);
            }
        }

        Ok(ResolvedRoute {
            profile_name,
            active_model,
            fallback_chain,
        })
    }

    /// Builds the appropriate native wire provider (`OpenAiResponses`, `OpenAiCompletions`, or `AnthropicMessages`)
    /// for a resolved `ModelRef` using `ProviderRegistry`.
    pub fn build_native_provider(&self, model: &ModelRef) -> Result<Arc<dyn NativeProvider>> {
        let Some(entry) = self.registry.get(&model.provider) else {
            bail!(
                "unsupported native provider '{}' (configured: {})",
                model.provider,
                self.registry.supported_ids_display()
            );
        };

        match &entry.kind {
            ProviderKind::OpenAiCodexOAuth => {
                let pkce = Arc::new(OpenAiPkceClient::new(
                    self.harness_cfg.oauth.clone(),
                    self.auth_store.clone(),
                ));
                Ok(Arc::new(OpenAiResponsesProvider::codex_oauth(
                    "https://chatgpt.com/backend-api",
                    pkce,
                )))
            }
            ProviderKind::OpenAiDefault => {
                if let Some(key) = self
                    .auth_store
                    .resolve_api_key_owned(&entry.id, &entry.api_key_envs)
                {
                    Ok(Arc::new(OpenAiResponsesProvider::api_key(
                        "openai",
                        "https://api.openai.com/v1",
                        key,
                        vec![],
                    )))
                } else {
                    // Fall back to OpenAI ChatGPT Plus/Pro PKCE subscription if logged in.
                    let pkce = Arc::new(OpenAiPkceClient::new(
                        self.harness_cfg.oauth.clone(),
                        self.auth_store.clone(),
                    ));
                    Ok(Arc::new(OpenAiResponsesProvider::codex_oauth(
                        "https://chatgpt.com/backend-api",
                        pkce,
                    )))
                }
            }
            ProviderKind::OpenCodeGoMultiWire => {
                let key = self
                    .auth_store
                    .resolve_api_key_owned(&entry.id, &entry.api_key_envs)
                    .context(
                        "OPENCODE_API_KEY not found. Export OPENCODE_API_KEY in your shell or save it via auth.json.",
                    )?;
                let m_lower = model.model_id.to_ascii_lowercase();
                if m_lower.starts_with("claude-")
                    || m_lower.starts_with("qwen3.")
                    || m_lower.starts_with("qwen4")
                    || m_lower == "minimax-m3"
                    || m_lower == "minimax-m4"
                {
                    Ok(Arc::new(AnthropicMessagesProvider::new(
                        "opencode-go",
                        "https://opencode.ai/inference/go/anthropic",
                        key,
                        true,
                    )))
                } else if m_lower.starts_with("gpt-")
                    || m_lower.starts_with("grok-")
                    || m_lower.starts_with("muse-")
                    || m_lower.starts_with("subq-")
                {
                    Ok(Arc::new(OpenAiResponsesProvider::api_key(
                        "opencode-go",
                        "https://opencode.ai/inference/go/openai/v1",
                        key,
                        vec![],
                    )))
                } else {
                    Ok(Arc::new(OpenAiCompletionsProvider::new(
                        "opencode-go",
                        "https://opencode.ai/inference/go/openai/v1",
                        key,
                        true,
                    )))
                }
            }
            ProviderKind::Standard(spec) => {
                let base_url = entry
                    .resolved_base_url()
                    .unwrap_or_else(|| spec.base_url.clone());
                let key = match spec.auth {
                    AuthScheme::None => self
                        .auth_store
                        .resolve_api_key_owned(&entry.id, &entry.api_key_envs)
                        .unwrap_or_default(),
                    AuthScheme::ApiKey => self
                        .auth_store
                        .resolve_api_key_owned(&entry.id, &entry.api_key_envs)
                        .with_context(|| {
                            if let Some(env_name) = &spec.api_key_env {
                                format!(
                                    "{env_name} not found for provider '{}'. Run `/connect {}` or export {env_name}.",
                                    entry.id, entry.id
                                )
                            } else {
                                format!(
                                    "API key not found for provider '{}'. Run `/connect {}` to store it in auth.json.",
                                    entry.id, entry.id
                                )
                            }
                        })?,
                };
                let extra_headers = entry.extra_headers_vec();
                match spec.wire {
                    WireProtocol::OpenaiCompletions => Ok(Arc::new(
                        OpenAiCompletionsProvider::new(&entry.id, base_url, key, false)
                            .with_extra_headers(extra_headers)
                            .with_auth_header(spec.auth_header)
                            .with_reasoning_style(spec.reasoning_style),
                    )),
                    WireProtocol::OpenaiResponses => Ok(Arc::new(
                        OpenAiResponsesProvider::api_key(&entry.id, base_url, key, extra_headers)
                            .with_auth_header(spec.auth_header),
                    )),
                    WireProtocol::AnthropicMessages => Ok(Arc::new(
                        AnthropicMessagesProvider::new(&entry.id, base_url, key, false)
                            .with_extra_headers(extra_headers)
                            .with_auth_header(spec.auth_header),
                    )),
                }
            }
        }
    }

    pub fn build_native_provider_or_unconfigured(
        &self,
        model: &ModelRef,
    ) -> (Arc<dyn NativeProvider>, bool) {
        if !self
            .registry
            .is_connected(&self.auth_store, &model.provider)
        {
            return (Arc::new(UnconfiguredProvider::new(&model.provider)), false);
        }
        match self.build_native_provider(model) {
            Ok(p) => (p, true),
            Err(_) => (Arc::new(UnconfiguredProvider::new(&model.provider)), false),
        }
    }

    pub fn auth_store(&self) -> &AuthStore {
        &self.auth_store
    }

    pub fn build_evaluator(&self, route: &ResolvedRoute) -> Result<Arc<dyn DelegatedEvaluator>> {
        let provider = self.build_native_provider(&route.active_model)?;
        Ok(Arc::new(NativeProviderEvaluator::new(
            provider,
            route.active_model.clone(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn resolves_profile_worker_frontier_and_fallback_chain() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let h = HarnessConfig::load(root.join("examples/harness.yaml")).unwrap();
        let p = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = SubscriptionRouter::new(h, p, AuthStore::new(root.join(".scratch/none.json")));

        let now = Utc::now();
        let r_default = router
            .resolve_initial_route(Some("multi"), None, false, now)
            .unwrap();
        assert_eq!(r_default.active_model.provider, "opencode-go");
        assert!(!r_default.fallback_chain.is_empty());

        let r_frontier = router
            .resolve_initial_route(Some("multi"), None, true, now)
            .unwrap();
        assert_eq!(r_frontier.active_model.provider, "openai-codex");
    }

    #[test]
    fn builds_custom_providers_across_all_three_wires() {
        use baekji_protocol::{AuthHeader, ProviderSpec, ReasoningStyle};
        use std::collections::BTreeMap;

        let mut h = HarnessConfig::default();
        h.providers.insert(
            "zai-coding".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://api.z.ai/api/coding/paas/v4".into(),
                label: None,
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("BAEKJI_TEST_ZAI_UNUSED".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            },
        );
        h.providers.insert(
            "kimi-coding".into(),
            ProviderSpec {
                wire: WireProtocol::AnthropicMessages,
                base_url: "https://api.kimi.com/coding".into(),
                label: None,
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: None,
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            },
        );
        h.providers.insert(
            "custom-resp".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiResponses,
                base_url: "https://resp.example/v1".into(),
                label: None,
                auth: AuthScheme::None,
                auth_header: AuthHeader::Auto,
                api_key_env: None,
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            },
        );
        h.validate().unwrap();
        let auth_path = std::env::temp_dir().join(format!(
            "baekji-router-custom-{}.json",
            uuid::Uuid::now_v7().simple()
        ));
        let auth = AuthStore::new(&auth_path);
        auth.set_api_key("zai-coding", "zai-test-key").unwrap();
        auth.set_api_key("kimi-coding", "kimi-test-key").unwrap();

        let router = SubscriptionRouter::new(h, ProfilesConfig::default(), auth);
        assert!(router.is_provider_connected("zai-coding"));
        assert!(router.is_provider_connected("kimi-coding"));
        assert!(router.is_provider_connected("custom-resp"));

        let zai = router
            .build_native_provider(&ModelRef::parse("zai-coding/glm-5#high").unwrap())
            .unwrap();
        assert_eq!(zai.provider_id(), "zai-coding");

        let kimi = router
            .build_native_provider(&ModelRef::parse("kimi-coding/kimi-for-coding").unwrap())
            .unwrap();
        assert_eq!(kimi.provider_id(), "kimi-coding");

        let resp = router
            .build_native_provider(&ModelRef::parse("custom-resp/gpt-custom").unwrap())
            .unwrap();
        assert_eq!(resp.provider_id(), "custom-resp");

        let _ = std::fs::remove_file(&auth_path);
    }
}
