use async_trait::async_trait;
use baekji_protocol::{
    AssistantTurn, EvalStreamEvent, EvalVerdict, Message, StreamDelta, ThinkingLevel, ToolDef,
    TransportMode,
};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("authentication missing or expired for provider '{provider}': {message}")]
    Auth { provider: String, message: String },
    #[error("terminal quota exhausted for provider '{provider}': {message}")]
    QuotaExhausted { provider: String, message: String },
    #[error("rate limited (HTTP {status}): {message}")]
    RateLimited {
        status: u16,
        message: String,
        retry_after_ms: Option<u64>,
    },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("request cancelled")]
    Cancelled,
}

impl ProviderError {
    pub fn is_terminal_quota(&self) -> bool {
        matches!(self, Self::QuotaExhausted { .. })
    }

    pub fn classify_http(provider: &str, status: u16, body: &str) -> Self {
        let lower = body.to_ascii_lowercase();
        let terminal_quota = status == 429
            && (lower.contains("gousagelimiterr")
                || lower.contains("gousagelimiterror")
                || lower.contains("freeusagelimiterror")
                || lower.contains("usage_limit_reached")
                || lower.contains("usage_not_included")
                || lower.contains("monthly usage limit reached")
                || lower.contains("insufficient_quota")
                || lower.contains("out of budget")
                || lower.contains("quota exceeded")
                || lower.contains("billing"));
        if terminal_quota {
            return Self::QuotaExhausted {
                provider: provider.to_string(),
                message: body.chars().take(400).collect(),
            };
        }
        if status == 401 || status == 403 {
            return Self::Auth {
                provider: provider.to_string(),
                message: format!(
                    "HTTP {status}: {}",
                    body.chars().take(300).collect::<String>()
                ),
            };
        }
        if status == 429 {
            return Self::RateLimited {
                status,
                message: body.chars().take(400).collect(),
                retry_after_ms: None,
            };
        }
        Self::Transport(format!(
            "HTTP {status}: {}",
            body.chars().take(400).collect::<String>()
        ))
    }
}

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub session_id: String,
    pub model_id: String,
    pub system_prompt: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub thinking: Option<ThinkingLevel>,
    pub max_tokens: Option<u32>,
    pub transport: TransportMode,
}

#[async_trait]
pub trait NativeProvider: Send + Sync {
    fn provider_id(&self) -> &str;
    fn supports_openai_lark_grammar(&self, model_id: &str) -> bool;

    async fn stream_turn(
        &self,
        req: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<StreamDelta>,
        cancel: CancellationToken,
    ) -> Result<AssistantTurn, ProviderError>;

    /// Releases persistent sockets immediately (eliminating Pi's 2.18s idle drain).
    async fn close(&self) {}
}

#[async_trait]
pub trait DelegatedEvaluator: Send + Sync {
    async fn evaluate_diff(
        &self,
        cwd: &std::path::Path,
        spec_summary: &str,
        git_diff: &str,
        verify_summary: &str,
        event_tx: mpsc::UnboundedSender<EvalStreamEvent>,
        cancel: CancellationToken,
    ) -> Result<EvalVerdict, ProviderError>;
}
