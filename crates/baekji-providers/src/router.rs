use crate::anthropic_messages::AnthropicMessagesProvider;
use crate::auth::{AuthStore, OpenAiPkceClient};
use crate::evaluator::NativeProviderEvaluator;
use crate::openai_completions::OpenAiCompletionsProvider;
use crate::openai_responses::OpenAiResponsesProvider;
use crate::traits::{DelegatedEvaluator, NativeProvider, ProviderError, TurnRequest};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use baekji_protocol::{AssistantTurn, HarnessConfig, ModelRef, ProfilesConfig, StreamDelta};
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
}

impl SubscriptionRouter {
    pub fn new(
        harness_cfg: HarnessConfig,
        profiles_cfg: ProfilesConfig,
        auth_store: AuthStore,
    ) -> Self {
        Self {
            harness_cfg,
            profiles_cfg,
            auth_store,
        }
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
    /// for a resolved `ModelRef`.
    pub fn build_native_provider(&self, model: &ModelRef) -> Result<Arc<dyn NativeProvider>> {
        match model.provider.as_str() {
            "openai-codex" => {
                let pkce = Arc::new(OpenAiPkceClient::new(
                    self.harness_cfg.oauth.clone(),
                    self.auth_store.clone(),
                ));
                Ok(Arc::new(OpenAiResponsesProvider::codex_oauth(
                    "https://chatgpt.com/backend-api",
                    pkce,
                )))
            }
            "openai" => {
                if let Some(key) = self
                    .auth_store
                    .resolve_api_key("openai", &["OPENAI_API_KEY"])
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
            "opencode-go" => {
                let key = self
                    .auth_store
                    .resolve_api_key("opencode-go", &["OPENCODE_API_KEY"])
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
            "vercel" | "vercel-ai-gateway" => {
                let key = self
                    .auth_store
                    .resolve_api_key("vercel", &["AI_GATEWAY_API_KEY"])
                    .context(
                        "AI_GATEWAY_API_KEY not found. Export AI_GATEWAY_API_KEY in your shell.",
                    )?;
                Ok(Arc::new(AnthropicMessagesProvider::new(
                    "vercel",
                    "https://ai-gateway.vercel.sh",
                    key,
                    false,
                )))
            }
            "openrouter" => {
                let key = self
                    .auth_store
                    .resolve_api_key("openrouter", &["OPENROUTER_API_KEY"])
                    .context(
                        "OPENROUTER_API_KEY not found. Run `/connect openrouter` or export OPENROUTER_API_KEY.",
                    )?;
                Ok(Arc::new(OpenAiCompletionsProvider::new(
                    "openrouter",
                    "https://openrouter.ai/api/v1",
                    key,
                    false,
                )))
            }
            "anthropic" => {
                let key = self
                    .auth_store
                    .resolve_api_key("anthropic", &["ANTHROPIC_API_KEY"])
                    .context(
                        "ANTHROPIC_API_KEY not found. Run `/connect anthropic` or export ANTHROPIC_API_KEY.",
                    )?;
                Ok(Arc::new(AnthropicMessagesProvider::new(
                    "anthropic",
                    "https://api.anthropic.com",
                    key,
                    false,
                )))
            }
            "local" => {
                let base_url = std::env::var("BAEKJI_LOCAL_BASE_URL")
                    .or_else(|_| std::env::var("LOCAL_LLM_BASE_URL"))
                    .unwrap_or_else(|_| "http://127.0.0.1:8080/v1".to_string());
                Ok(Arc::new(OpenAiCompletionsProvider::new(
                    "local", base_url, "local", false,
                )))
            }
            other => bail!(
                "unsupported native provider '{other}' (supported: openai-codex, openai, opencode-go, vercel, openrouter, anthropic, local)"
            ),
        }
    }

    pub fn build_native_provider_or_unconfigured(
        &self,
        model: &ModelRef,
    ) -> (Arc<dyn NativeProvider>, bool) {
        if !self.auth_store.is_connected(&model.provider) {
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
}
