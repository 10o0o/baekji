use crate::anthropic_messages::AnthropicMessagesProvider;
use crate::auth::{AuthStore, OpenAiPkceClient};
use crate::claude_evaluator::ClaudeCliEvaluator;
use crate::openai_completions::OpenAiCompletionsProvider;
use crate::openai_responses::OpenAiResponsesProvider;
use crate::traits::{DelegatedEvaluator, NativeProvider, ProviderError, TurnRequest};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use baekji_protocol::{
    AssistantTurn, HarnessConfig, ModelRef, PeakRoutingConfig, ProfilesConfig, StreamDelta,
};
use chrono::{DateTime, Datelike, NaiveTime, Timelike, Utc, Weekday};
use chrono_tz::Tz;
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
    pub used_peak_window: bool,
    pub evaluator_cmd: String,
    pub evaluator_model: String,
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

    /// Selects the session-pinned primary model at session start (respecting KST weekday peak routing).
    pub fn resolve_initial_route(
        &self,
        profile_override: Option<&str>,
        model_override: Option<&str>,
        use_frontier: bool,
        now_utc: DateTime<Utc>,
    ) -> Result<ResolvedRoute> {
        let profile_name = profile_override
            .unwrap_or(&self.harness_cfg.default_profile)
            .to_string();
        let entry = self.profiles_cfg.get(&profile_name)?;

        let in_peak = is_in_peak_window(&self.harness_cfg.peak_routing, now_utc);
        let active_model = if let Some(explicit) = model_override {
            ModelRef::parse(explicit)?
        } else if use_frontier {
            if entry.frontier_default.trim().is_empty() {
                bail!("profile '{profile_name}' has no frontier_default configured");
            }
            ModelRef::parse(&entry.frontier_default)?
        } else if in_peak {
            ModelRef::parse(&entry.peak_worker)?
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
            used_peak_window: in_peak && model_override.is_none() && !use_frontier,
            evaluator_cmd: entry.evaluator_cmd.clone(),
            evaluator_model: entry.evaluator_model.clone(),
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

    pub fn build_evaluator(&self, route: &ResolvedRoute) -> Arc<dyn DelegatedEvaluator> {
        Arc::new(ClaudeCliEvaluator::new(
            &route.evaluator_cmd,
            &route.evaluator_model,
        ))
    }
}

pub fn is_in_peak_window(cfg: &PeakRoutingConfig, now_utc: DateTime<Utc>) -> bool {
    if !cfg.enabled {
        return false;
    }
    let tz: Tz = cfg.timezone.parse().unwrap_or(chrono_tz::Asia::Seoul);
    let local = now_utc.with_timezone(&tz);
    if matches!(local.weekday(), Weekday::Sat | Weekday::Sun) {
        return false;
    }
    let now_min = local.hour() * 60 + local.minute();
    for window in &cfg.weekday_windows {
        if let Some((start_s, end_s)) = window.split_once('-')
            && let (Ok(st), Ok(en)) = (
                NaiveTime::parse_from_str(start_s.trim(), "%H:%M"),
                NaiveTime::parse_from_str(end_s.trim(), "%H:%M"),
            )
        {
            let st_min = st.hour() * 60 + st.minute();
            let en_min = en.hour() * 60 + en.minute();
            if now_min >= st_min && now_min < en_min {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::path::Path;

    #[test]
    fn switches_worker_to_peak_worker_during_weekday_peak_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut h = HarnessConfig::load(root.join("examples/harness.yaml")).unwrap();
        h.peak_routing.enabled = true;
        let p = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = SubscriptionRouter::new(h, p, AuthStore::new(root.join(".scratch/none.json")));

        // Tuesday 2026-12-29 11:30 KST == 02:30 UTC (inside 10:00-13:00 peak)
        let peak_utc = Utc.with_ymd_and_hms(2026, 12, 29, 2, 30, 0).unwrap();
        let r_peak = router
            .resolve_initial_route(Some("multi"), None, false, peak_utc)
            .unwrap();
        assert!(r_peak.used_peak_window);
        assert_eq!(r_peak.active_model.provider, "vercel");

        // Tuesday 2026-12-29 22:00 KST == 13:00 UTC (off-peak)
        let off_utc = Utc.with_ymd_and_hms(2026, 12, 29, 13, 0, 0).unwrap();
        let r_off = router
            .resolve_initial_route(Some("multi"), None, false, off_utc)
            .unwrap();
        assert!(!r_off.used_peak_window);
        assert_eq!(r_off.active_model.provider, "opencode-go");

        // Saturday 2026-12-26 11:30 KST == 02:30 UTC (weekend -> off-peak)
        let weekend_utc = Utc.with_ymd_and_hms(2026, 12, 26, 2, 30, 0).unwrap();
        let r_wknd = router
            .resolve_initial_route(Some("multi"), None, false, weekend_utc)
            .unwrap();
        assert!(!r_wknd.used_peak_window);
        assert_eq!(r_wknd.active_model.provider, "opencode-go");
    }
}
