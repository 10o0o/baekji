use crate::usage::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    ToolResult,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<String>,
    #[serde(default)]
    pub is_custom_grammar: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        media_type: String,
        data_base64: String,
    },
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_input: Option<String>,
        #[serde(default)]
        is_custom_grammar: bool,
    },
}

impl ContentBlock {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text { text: s.into() }
    }

    pub fn image(media_type: impl Into<String>, data_base64: impl Into<String>) -> Self {
        Self::Image {
            media_type: media_type.into(),
            data_base64: data_base64.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResultData {
    pub tool_call_id: String,
    pub tool_name: String,
    pub content: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub is_custom_grammar: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default)]
    pub content: Vec<ContentBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<ToolResultData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    pub timestamp_ms: i64,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self::user_with_blocks(vec![ContentBlock::text(text)])
    }

    pub fn user_with_blocks(content: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::User,
            content,
            tool_result: None,
            custom_type: None,
            usage: None,
            stop_reason: None,
            response_id: None,
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        }
    }

    pub fn custom(custom_type: impl Into<String>, text: impl Into<String>) -> Self {
        Self::custom_with_blocks(custom_type, vec![ContentBlock::text(text)])
    }

    pub fn custom_with_blocks(custom_type: impl Into<String>, content: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::Custom,
            content,
            tool_result: None,
            custom_type: Some(custom_type.into()),
            usage: None,
            stop_reason: None,
            response_id: None,
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        }
    }

    pub fn tool_result(result: ToolResultData) -> Self {
        let text = result.content.clone();
        Self {
            role: Role::ToolResult,
            content: vec![ContentBlock::text(text)],
            tool_result: Some(result),
            custom_type: None,
            usage: None,
            stop_reason: None,
            response_id: None,
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        }
    }

    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for b in &self.content {
            if let ContentBlock::Text { text } = b {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                    raw_input,
                    is_custom_grammar,
                } => Some(ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                    raw_input: raw_input.clone(),
                    is_custom_grammar: *is_custom_grammar,
                }),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Stop,
    ToolUse,
    Length,
    Aborted,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstrainedGrammar {
    pub syntax: String,
    pub definition: String,
    pub input_property: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openai_lark_grammar: Option<ConstrainedGrammar>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantTurn {
    pub message: Message,
    pub usage: TokenUsage,
    pub stop_reason: StopReason,
    pub response_id: Option<String>,
    pub error_message: Option<String>,
}
