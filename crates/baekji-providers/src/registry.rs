use crate::auth::AuthStore;
use baekji_protocol::{
    AuthHeader, AuthScheme, HarnessConfig, ProviderModelSpec, ProviderSpec, ReasoningStyle,
    WireProtocol,
};
use std::collections::BTreeMap;

/// Dispatch behavior for a registered provider.
#[derive(Debug, Clone)]
pub enum ProviderKind {
    /// Built-in ChatGPT Plus/Pro PKCE OAuth (`openai-codex`).
    OpenAiCodexOAuth,
    /// Built-in `openai` (uses `OPENAI_API_KEY` if present, falls back to PKCE OAuth if logged in).
    OpenAiDefault,
    /// Built-in `opencode-go` multi-wire router (Anthropic / OpenAI Responses / OpenAI Completions).
    OpenCodeGoMultiWire,
    /// Standard single-wire provider (built-in or user-declared in `harness.yaml`).
    Standard(ProviderSpec),
}

/// Normalized runtime definition of a single provider (built-in, overridden, or custom).
#[derive(Debug, Clone)]
pub struct RegisteredProvider {
    pub id: String,
    pub label: String,
    pub is_builtin: bool,
    pub is_overridden: bool,
    pub auth_hint: String,
    pub api_key_envs: Vec<String>,
    pub base_url_envs: Vec<String>,
    pub models_dev_id: Option<String>,
    pub static_models: Vec<ProviderModelSpec>,
    pub kind: ProviderKind,
}

impl RegisteredProvider {
    pub fn is_oauth(&self) -> bool {
        matches!(self.kind, ProviderKind::OpenAiCodexOAuth)
    }

    pub fn requires_auth(&self) -> bool {
        !matches!(
            &self.kind,
            ProviderKind::Standard(spec) if spec.auth == AuthScheme::None
        )
    }

    /// True when the provider should be listed in `/connect`.
    pub fn is_connectable(&self) -> bool {
        self.requires_auth()
    }

    pub fn is_local_default(&self) -> bool {
        self.is_builtin && !self.is_overridden && self.id == "local"
    }

    pub fn resolved_base_url(&self) -> Option<String> {
        for var in &self.base_url_envs {
            if let Ok(val) = std::env::var(var) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        match &self.kind {
            ProviderKind::OpenAiCodexOAuth => Some("https://chatgpt.com/backend-api".to_string()),
            ProviderKind::OpenAiDefault => Some("https://api.openai.com/v1".to_string()),
            ProviderKind::OpenCodeGoMultiWire => {
                Some("https://opencode.ai/inference/go/openai/v1".to_string())
            }
            ProviderKind::Standard(spec) => Some(spec.base_url.clone()),
        }
    }

    pub fn extra_headers_vec(&self) -> Vec<(String, String)> {
        match &self.kind {
            ProviderKind::Standard(spec) => spec
                .extra_headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether `/model refresh` should query `{base_url}/models` for live model discovery.
    pub fn should_probe_openai_models(&self) -> bool {
        if self.is_builtin && !self.is_overridden {
            return matches!(self.id.as_str(), "openai" | "openrouter" | "vercel");
        }
        match &self.kind {
            ProviderKind::Standard(spec) => {
                matches!(
                    spec.wire,
                    WireProtocol::OpenaiCompletions | WireProtocol::OpenaiResponses
                ) && spec.models.is_empty()
                    && spec.models_dev_id.is_none()
            }
            _ => false,
        }
    }

    /// Returns the OpenAI-compatible `/models` endpoint URL when live probing is supported.
    pub fn models_discovery_url(&self) -> Option<String> {
        if !self.should_probe_openai_models() {
            return None;
        }
        if self.is_builtin && !self.is_overridden && self.id == "vercel" {
            return Some("https://ai-gateway.vercel.sh/v1/models".to_string());
        }
        let base = self.resolved_base_url()?;
        let trimmed = base.trim_end_matches('/');
        let root = trimmed
            .strip_suffix("/chat/completions")
            .or_else(|| trimmed.strip_suffix("/responses"))
            .unwrap_or(trimmed);
        Some(format!("{root}/models"))
    }
}

/// Single source of truth for all providers (7 minimal built-ins + `harness.yaml` overrides/customs).
#[derive(Debug, Clone)]
pub struct ProviderRegistry {
    providers: Vec<RegisteredProvider>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::from_config(&HarnessConfig::default())
    }
}

impl ProviderRegistry {
    pub fn from_config(cfg: &HarnessConfig) -> Self {
        let mut providers = builtin_providers();
        let mut overrides: BTreeMap<String, ProviderSpec> = cfg.providers.clone();

        // Apply overrides in-place onto built-in providers (except reserved `openai-codex`).
        for entry in &mut providers {
            if entry.id == "openai-codex" {
                continue;
            }
            if let Some(spec) = overrides.remove(&entry.id) {
                let mut updated = registered_from_spec(entry.id.clone(), spec, true, true);
                if updated.label == entry.id {
                    updated.label = entry.label.clone();
                }
                if updated.models_dev_id.is_none() {
                    updated.models_dev_id = entry.models_dev_id.clone();
                }
                *entry = updated;
            }
        }

        // Append custom providers in deterministic alphabetical order.
        for (id, spec) in overrides {
            if id == "openai-codex" {
                continue;
            }
            providers.push(registered_from_spec(id, spec, false, false));
        }

        Self { providers }
    }

    pub fn normalize_id(raw: &str) -> &str {
        match raw.trim() {
            "vercel-ai-gateway" => "vercel",
            other => other,
        }
    }

    pub fn get(&self, id: &str) -> Option<&RegisteredProvider> {
        let canonical = Self::normalize_id(id);
        self.providers.iter().find(|p| p.id == canonical)
    }

    pub fn all(&self) -> &[RegisteredProvider] {
        &self.providers
    }

    pub fn connectable(&self) -> Vec<&RegisteredProvider> {
        self.providers
            .iter()
            .filter(|p| p.is_connectable())
            .collect()
    }

    pub fn is_connected(&self, auth: &AuthStore, id: &str) -> bool {
        let Some(entry) = self.get(id) else {
            return false;
        };
        match &entry.kind {
            ProviderKind::OpenAiCodexOAuth => {
                auth.load().ok().and_then(|s| s.openai_codex).is_some()
            }
            ProviderKind::OpenAiDefault | ProviderKind::OpenCodeGoMultiWire => auth
                .resolve_api_key_owned(&entry.id, &entry.api_key_envs)
                .is_some(),
            ProviderKind::Standard(spec) => match spec.auth {
                AuthScheme::None => true,
                AuthScheme::ApiKey => auth
                    .resolve_api_key_owned(&entry.id, &entry.api_key_envs)
                    .is_some(),
            },
        }
    }

    pub fn resolve_api_key(&self, auth: &AuthStore, id: &str) -> Option<String> {
        let entry = self.get(id)?;
        auth.resolve_api_key_owned(&entry.id, &entry.api_key_envs)
    }

    pub fn supported_ids_display(&self) -> String {
        self.providers
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn registered_from_spec(
    id: String,
    spec: ProviderSpec,
    is_builtin: bool,
    is_overridden: bool,
) -> RegisteredProvider {
    let label = spec
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| id.clone());
    let api_key_envs: Vec<String> = spec.api_key_env.iter().cloned().collect();
    let auth_hint = match spec.auth {
        AuthScheme::None => format!("no auth ({})", spec.base_url),
        AuthScheme::ApiKey => match &spec.api_key_env {
            Some(env_name) => env_name.clone(),
            None => format!("API key (/connect {id})"),
        },
    };
    let models_dev_id = spec.models_dev_id.clone();
    let static_models = spec.models.clone();
    RegisteredProvider {
        id,
        label,
        is_builtin,
        is_overridden,
        auth_hint,
        api_key_envs,
        base_url_envs: Vec::new(),
        models_dev_id,
        static_models,
        kind: ProviderKind::Standard(spec),
    }
}

fn builtin_providers() -> Vec<RegisteredProvider> {
    vec![
        RegisteredProvider {
            id: "openai-codex".into(),
            label: "ChatGPT Plus/Pro OAuth".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "PKCE browser / device-code login".into(),
            api_key_envs: Vec::new(),
            base_url_envs: Vec::new(),
            models_dev_id: None,
            static_models: Vec::new(),
            kind: ProviderKind::OpenAiCodexOAuth,
        },
        RegisteredProvider {
            id: "opencode-go".into(),
            label: "OpenCode Go".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "OPENCODE_API_KEY".into(),
            api_key_envs: vec!["OPENCODE_API_KEY".into()],
            base_url_envs: Vec::new(),
            models_dev_id: Some("opencode-go".into()),
            static_models: Vec::new(),
            kind: ProviderKind::OpenCodeGoMultiWire,
        },
        RegisteredProvider {
            id: "vercel".into(),
            label: "Vercel AI Gateway".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "AI_GATEWAY_API_KEY".into(),
            api_key_envs: vec!["AI_GATEWAY_API_KEY".into()],
            base_url_envs: Vec::new(),
            models_dev_id: Some("vercel".into()),
            static_models: Vec::new(),
            kind: ProviderKind::Standard(ProviderSpec {
                wire: WireProtocol::AnthropicMessages,
                base_url: "https://ai-gateway.vercel.sh".into(),
                label: Some("Vercel AI Gateway".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("AI_GATEWAY_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: Some("vercel".into()),
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            }),
        },
        RegisteredProvider {
            id: "openai".into(),
            label: "OpenAI API".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "OPENAI_API_KEY".into(),
            api_key_envs: vec!["OPENAI_API_KEY".into()],
            base_url_envs: Vec::new(),
            models_dev_id: Some("openai".into()),
            static_models: Vec::new(),
            kind: ProviderKind::OpenAiDefault,
        },
        RegisteredProvider {
            id: "openrouter".into(),
            label: "OpenRouter".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "OPENROUTER_API_KEY".into(),
            api_key_envs: vec!["OPENROUTER_API_KEY".into()],
            base_url_envs: Vec::new(),
            models_dev_id: Some("openrouter".into()),
            static_models: Vec::new(),
            kind: ProviderKind::Standard(ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://openrouter.ai/api/v1".into(),
                label: Some("OpenRouter".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("OPENROUTER_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: Some("openrouter".into()),
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            }),
        },
        RegisteredProvider {
            id: "anthropic".into(),
            label: "Anthropic API".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "ANTHROPIC_API_KEY".into(),
            api_key_envs: vec!["ANTHROPIC_API_KEY".into()],
            base_url_envs: Vec::new(),
            models_dev_id: Some("anthropic".into()),
            static_models: Vec::new(),
            kind: ProviderKind::Standard(ProviderSpec {
                wire: WireProtocol::AnthropicMessages,
                base_url: "https://api.anthropic.com".into(),
                label: Some("Anthropic API".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("ANTHROPIC_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: Some("anthropic".into()),
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            }),
        },
        RegisteredProvider {
            id: "local".into(),
            label: "Local OpenAI-Compatible".into(),
            is_builtin: true,
            is_overridden: false,
            auth_hint: "BAEKJI_LOCAL_BASE_URL (default 127.0.0.1:8080/v1)".into(),
            api_key_envs: Vec::new(),
            base_url_envs: vec!["BAEKJI_LOCAL_BASE_URL".into(), "LOCAL_LLM_BASE_URL".into()],
            models_dev_id: None,
            static_models: Vec::new(),
            kind: ProviderKind::Standard(ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "http://127.0.0.1:8080/v1".into(),
                label: Some("Local OpenAI-Compatible".into()),
                auth: AuthScheme::None,
                auth_header: AuthHeader::Auto,
                api_key_env: None,
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_custom_provider_and_overrides_builtin() {
        let mut cfg = HarnessConfig::default();
        cfg.providers.insert(
            "anthropic".into(),
            ProviderSpec {
                wire: WireProtocol::AnthropicMessages,
                base_url: "https://corp-proxy.internal/anthropic".into(),
                label: None,
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("CORP_ANTHROPIC_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            },
        );
        cfg.providers.insert(
            "zai-coding".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://api.z.ai/api/coding/paas/v4".into(),
                label: Some("Z.ai GLM Coding Plan".into()),
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("ZAI_API_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: Some("zai".into()),
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Standard,
            },
        );
        cfg.providers.insert(
            "private-gw".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://gw.internal/v1".into(),
                label: None,
                auth: AuthScheme::ApiKey,
                auth_header: AuthHeader::Auto,
                api_key_env: Some("GW_KEY".into()),
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Auto,
            },
        );
        cfg.validate().unwrap();
        let reg = ProviderRegistry::from_config(&cfg);

        let anth = reg.get("anthropic").unwrap();
        assert!(anth.is_builtin);
        assert!(anth.is_overridden);
        assert_eq!(
            anth.resolved_base_url().as_deref(),
            Some("https://corp-proxy.internal/anthropic")
        );
        assert_eq!(anth.api_key_envs, vec!["CORP_ANTHROPIC_KEY"]);
        assert_eq!(anth.models_dev_id.as_deref(), Some("anthropic"));

        let zai = reg.get("zai-coding").unwrap();
        assert!(!zai.is_builtin);
        assert!(zai.is_connectable());
        assert!(!zai.should_probe_openai_models()); // has models_dev_id

        let gw = reg.get("private-gw").unwrap();
        assert!(gw.should_probe_openai_models());
        assert_eq!(
            gw.models_discovery_url().as_deref(),
            Some("https://gw.internal/v1/models")
        );

        let auth = AuthStore::new(std::env::temp_dir().join("baekji-nonexistent-auth.json"));
        assert!(!reg.is_connected(&auth, "zai-coding"));
        assert!(reg.is_connected(&auth, "local"));
    }
}
