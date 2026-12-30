use crate::messages::{ContentBlock, StopReason};
use crate::usage::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StreamDelta {
    TextDelta(String),
    ThinkingDelta(String),
    ToolCallStart {
        id: String,
        name: String,
    },
    ToolCallDelta {
        id: String,
        args_delta: String,
    },
    ToolExecStart {
        id: String,
        name: String,
        summary: String,
        detail: Option<String>,
    },
    ToolExecEnd {
        id: String,
        name: String,
        is_error: bool,
        duration_ms: u64,
        summary: String,
        preview: Vec<String>,
    },
    BackgroundNotice(String),
    Status(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EvalStreamEvent {
    Thinking(String),
    Text(String),
    ToolUse { name: String, summary: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalVerdict {
    pub passed: bool,
    pub summary: String,
    pub raw_output: String,
    pub model: String,
}

/// Pi-compatible `--mode json` JSONL event format so existing `bench/` ledger and trace
/// parsers work cleanly with zero ad-hoc translation layers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JsonStreamEvent {
    Session {
        id: String,
        cwd: String,
        model: String,
        provider: String,
    },
    MessageStart {
        message: Value,
    },
    MessageUpdate {
        delta: String,
        kind: String,
    },
    MessageEnd {
        message: Value,
    },
    ToolExecutionStart {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        args: Value,
    },
    ToolExecutionEnd {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        #[serde(rename = "isError")]
        is_error: bool,
        result: Value,
    },
    AgentEnd {
        steps: usize,
        stop_reason: StopReason,
        usage: TokenUsage,
        #[serde(default)]
        shadow_launches: usize,
        #[serde(default)]
        shadow_coalesce_hits: usize,
    },
}

impl JsonStreamEvent {
    pub fn assistant_message_start() -> Self {
        Self::MessageStart {
            message: json!({ "role": "assistant", "content": [] }),
        }
    }

    pub fn assistant_message_end(
        content: &[ContentBlock],
        usage: &TokenUsage,
        stop_reason: StopReason,
        error_message: Option<&str>,
    ) -> Self {
        let total_tokens =
            usage.input + usage.output + usage.reasoning + usage.cache_read + usage.cache_write;
        let mut msg = json!({
            "role": "assistant",
            "content": content,
            "usage": {
                "input": usage.input,
                "output": usage.output,
                "reasoning": usage.reasoning,
                "cacheRead": usage.cache_read,
                "cacheWrite": usage.cache_write,
                "totalTokens": total_tokens,
            },
            "stopReason": match stop_reason {
                StopReason::Stop => "stop",
                StopReason::ToolUse => "toolUse",
                StopReason::Length => "length",
                StopReason::Aborted => "aborted",
                StopReason::Error => "error",
            }
        });
        if let Some(err) = error_message {
            msg["errorMessage"] = json!(err);
        }
        Self::MessageEnd { message: msg }
    }

    pub fn custom_notice(custom_type: &str, text: &str, details: Value) -> Self {
        Self::MessageStart {
            message: json!({
                "role": "custom",
                "customType": custom_type,
                "content": [{ "type": "text", "text": text }],
                "details": details,
            }),
        }
    }
}
