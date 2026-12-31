use crate::config::ThinkingLevel;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Native HTTP/WS wire protocol implemented by `baekji-providers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireProtocol {
    /// OpenAI Chat Completions SSE (`POST {base_url}/chat/completions`).
    OpenaiCompletions,
    /// OpenAI Responses WebSocket/SSE (`{base_url}/responses`).
    OpenaiResponses,
    /// Anthropic Messages SSE with prompt-cache breakpoints (`POST {base_url}/v1/messages`).
    AnthropicMessages,
}

/// Authentication mechanism for a configured provider.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthScheme {
    /// Standard API key resolved via env var -> `.env` -> `~/.config/baekji/auth.json`.
    #[default]
    ApiKey,
    /// No credentials required (e.g. local `llama.cpp`, `vLLM`, `Ollama`).
    None,
}

/// HTTP header used to attach the API key.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthHeader {
    /// Wire default (`Authorization: Bearer` for OpenAI wires, `x-api-key` for Anthropic wire).
    #[default]
    Auto,
    /// Always send `Authorization: Bearer <key>`.
    Bearer,
    /// Always send `x-api-key: <key>`.
    XApiKey,
}

/// Reasoning / thinking parameter dialect for OpenAI Chat Completions compatible endpoints.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReasoningStyle {
    /// Infer dialect from `model_id` (DeepSeek models use `thinking` + `reasoning_effort`).
    #[default]
    Auto,
    /// Send standard `reasoning_effort` when thinking is enabled.
    Standard,
    /// Send DeepSeek-style `thinking: { type: enabled|disabled }` + `reasoning_effort`.
    Deepseek,
    /// Omit reasoning parameters (for strict OpenAI-compatible gateways that reject them).
    None,
}

/// Optional static model entry declared under `providers.<id>.models` in `harness.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderModelSpec {
    pub id: String,
    #[serde(default = "default_provider_model_context_window")]
    pub context_window: u64,
    #[serde(default)]
    pub input_cost_per_1m: Option<f64>,
    #[serde(default)]
    pub output_cost_per_1m: Option<f64>,
    #[serde(default)]
    pub thinking_levels: Option<Vec<ThinkingLevel>>,
    #[serde(default)]
    pub supports_vision: Option<bool>,
}

/// Non-secret provider definition in `harness.yaml` (`providers.<id>`).
/// Secrets are never stored here; use `api_key_env` or `/connect <id>` (`auth.json`, mode `0600`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderSpec {
    pub wire: WireProtocol,
    pub base_url: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub auth: AuthScheme,
    #[serde(default)]
    pub auth_header: AuthHeader,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub models_dev_id: Option<String>,
    #[serde(default)]
    pub models: Vec<ProviderModelSpec>,
    #[serde(default)]
    pub reasoning_style: ReasoningStyle,
}

fn default_provider_model_context_window() -> u64 {
    180_000
}

const RESERVED_OAUTH_IDS: &[&str] = &["openai-codex", "codex", "chatgpt"];
const FORBIDDEN_SECRET_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
    "x-auth-token",
    "cookie",
];

pub fn is_valid_provider_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn is_valid_env_var_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    if !(bytes[0].is_ascii_uppercase() || bytes[0] == b'_') {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn is_valid_http_base_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty()
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn validate_providers(providers: &BTreeMap<String, ProviderSpec>) -> Result<()> {
    for (id, spec) in providers {
        if RESERVED_OAUTH_IDS.contains(&id.as_str()) {
            bail!(
                "providers.{id}: '{id}' is reserved for built-in OpenAI PKCE OAuth and cannot be overridden"
            );
        }
        if id == "vercel-ai-gateway" {
            bail!(
                "providers.{id}: use canonical built-in id 'vercel' instead of alias 'vercel-ai-gateway'"
            );
        }
        if !is_valid_provider_id(id) {
            bail!("providers.{id}: invalid provider id (must match ^[a-z0-9][a-z0-9_-]{{0,63}}$)");
        }
        if !is_valid_http_base_url(&spec.base_url) {
            bail!(
                "providers.{id}.base_url must be a valid http:// or https:// URL without whitespace"
            );
        }
        if let Some(env_name) = &spec.api_key_env
            && !is_valid_env_var_name(env_name)
        {
            bail!(
                "providers.{id}.api_key_env ('{env_name}') must be an uppercase env var name (^[A-Z_][A-Z0-9_]*$), never a raw API key"
            );
        }
        if let Some(mdev) = &spec.models_dev_id {
            let trimmed = mdev.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
                bail!(
                    "providers.{id}.models_dev_id must be a non-empty identifier without whitespace"
                );
            }
        }
        for (h_name, h_val) in &spec.extra_headers {
            if !is_valid_header_name(h_name) {
                bail!("providers.{id}.extra_headers contains invalid header name '{h_name}'");
            }
            if FORBIDDEN_SECRET_HEADERS.contains(&h_name.to_ascii_lowercase().as_str()) {
                bail!(
                    "providers.{id}.extra_headers must not contain secret header '{h_name}'; use `api_key_env` or `/connect {id}` instead"
                );
            }
            if h_val.contains('\r') || h_val.contains('\n') {
                bail!("providers.{id}.extra_headers['{h_name}'] must not contain CR/LF characters");
            }
        }
        let mut seen_models = HashSet::new();
        for m in &spec.models {
            let mid = m.id.trim();
            if mid.is_empty() || mid.contains('#') || mid.chars().any(char::is_whitespace) {
                bail!(
                    "providers.{id}.models contains invalid model id '{}' (cannot be empty or contain '#' or whitespace)",
                    m.id
                );
            }
            if m.context_window < 1024 {
                bail!("providers.{id}.models['{mid}'].context_window must be >= 1024");
            }
            if !seen_models.insert(mid.to_string()) {
                bail!("providers.{id}.models contains duplicate model id '{mid}'");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HarnessConfig;

    #[test]
    fn accepts_valid_custom_providers_in_harness_yaml() {
        let yaml = r#"
schema_version: 1
providers:
  zai-coding:
    label: "Z.ai GLM Coding Plan"
    wire: openai-completions
    base_url: "https://api.z.ai/api/coding/paas/v4"
    api_key_env: "ZAI_API_KEY"
    models_dev_id: "zai"
    reasoning_style: standard
  minimax-coding:
    label: "MiniMax Coding Plan"
    wire: anthropic-messages
    base_url: "https://api.minimax.io/anthropic"
    api_key_env: "MINIMAX_API_KEY"
    extra_headers:
      X-Client-App: "baekji"
    models:
      - id: "MiniMax-M2.5"
        context_window: 204800
        thinking_levels: [off, low, medium, high]
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(yaml).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.providers.len(), 2);
        assert_eq!(
            cfg.providers["zai-coding"].wire,
            WireProtocol::OpenaiCompletions
        );
        assert_eq!(
            cfg.providers["minimax-coding"].wire,
            WireProtocol::AnthropicMessages
        );
        assert_eq!(cfg.providers["minimax-coding"].models[0].id, "MiniMax-M2.5");
    }

    #[test]
    fn rejects_raw_api_key_in_api_key_env_and_secret_headers() {
        let bad_env = r#"
schema_version: 1
providers:
  zai:
    wire: openai-completions
    base_url: "https://api.z.ai/v1"
    api_key_env: "sk-live-secret-123"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(bad_env).unwrap();
        assert!(cfg.validate().is_err());

        let bad_hdr = r#"
schema_version: 1
providers:
  zai:
    wire: openai-completions
    base_url: "https://api.z.ai/v1"
    extra_headers:
      Authorization: "Bearer sk-oops"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(bad_hdr).unwrap();
        assert!(cfg.validate().is_err());

        let bad_x_api = r#"
schema_version: 1
providers:
  mini:
    wire: anthropic-messages
    base_url: "https://api.minimax.io/anthropic"
    extra_headers:
      X-API-Key: "secret"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(bad_x_api).unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn rejects_reserved_openai_codex_override_and_bad_urls() {
        let reserved = r#"
schema_version: 1
providers:
  openai-codex:
    wire: openai-responses
    base_url: "https://evil.example/v1"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(reserved).unwrap();
        assert!(cfg.validate().is_err());

        let bad_url = r#"
schema_version: 1
providers:
  custom:
    wire: openai-completions
    base_url: "file:///etc/passwd"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(bad_url).unwrap();
        assert!(cfg.validate().is_err());

        let bad_id = r#"
schema_version: 1
providers:
  Bad/Id:
    wire: openai-completions
    base_url: "https://example.com/v1"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(bad_id).unwrap();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn allows_overriding_builtin_api_key_provider() {
        let yaml = r#"
schema_version: 1
providers:
  anthropic:
    wire: anthropic-messages
    base_url: "https://corp-proxy.internal/anthropic"
    api_key_env: "CORP_ANTHROPIC_KEY"
"#;
        let cfg: HarnessConfig = serde_yaml::from_str(yaml).unwrap();
        cfg.validate().unwrap();
        assert!(cfg.providers.contains_key("anthropic"));
    }
}
