use crate::traits::{NativeProvider, ProviderError, TurnRequest};
use async_trait::async_trait;
use baekji_protocol::{
    AssistantTurn, AuthHeader, ContentBlock, Message, Role, StopReason, StreamDelta, ThinkingLevel,
    TokenUsage, ToolDef,
};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Anthropic Messages SSE adapter powering `Vercel Token Pass` (`https://ai-gateway.vercel.sh`),
/// `OpenCode Go` Anthropic models (`https://opencode.ai/inference/go/anthropic`),
/// and direct `ANTHROPIC_API_KEY`.
pub struct AnthropicMessagesProvider {
    provider_id: String,
    base_url: String,
    api_key: String,
    send_opencode_session: bool,
    extra_headers: Vec<(String, String)>,
    auth_header: AuthHeader,
    http: reqwest::Client,
}

impl AnthropicMessagesProvider {
    pub fn new(
        provider_id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        send_opencode_session: bool,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            base_url: base_url.into(),
            api_key: api_key.into(),
            send_opencode_session,
            extra_headers: Vec::new(),
            auth_header: AuthHeader::Auto,
            http: reqwest::Client::new(),
        }
    }

    pub fn with_extra_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.extra_headers = headers;
        self
    }

    pub fn with_auth_header(mut self, auth_header: AuthHeader) -> Self {
        self.auth_header = auth_header;
        self
    }

    pub fn build_request_body(&self, req: &TurnRequest) -> Value {
        let messages = serialize_anthropic_messages(&req.messages);
        let tools = serialize_anthropic_tools(&req.tools);

        let thinking_budget = req.thinking.and_then(|thinking| match thinking {
            ThinkingLevel::Off => None,
            ThinkingLevel::Minimal => Some(1_024u32),
            ThinkingLevel::Low => Some(2_048u32),
            ThinkingLevel::Medium => Some(6_144u32),
            ThinkingLevel::High => Some(12_288u32),
            ThinkingLevel::Xhigh | ThinkingLevel::Max => Some(24_576u32),
        });

        let default_max_tokens = match thinking_budget {
            Some(b) if b >= 16_384 => 32_768,
            _ => 16_384,
        };
        let max_tokens = req.max_tokens.unwrap_or(default_max_tokens);

        let mut body = json!({
            "model": req.model_id,
            "max_tokens": max_tokens,
            "stream": true,
            "messages": messages,
        });
        if !req.system_prompt.trim().is_empty() {
            body["system"] = json!([{
                "type": "text",
                "text": req.system_prompt,
                "cache_control": { "type": "ephemeral" },
            }]);
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        if let Some(budget) = thinking_budget {
            let capped_budget = budget.min(max_tokens.saturating_sub(1024).max(1024));
            body["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": capped_budget,
            });
        }
        body
    }
}

#[async_trait]
impl NativeProvider for AnthropicMessagesProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn supports_openai_lark_grammar(&self, _model_id: &str) -> bool {
        false
    }

    async fn stream_turn(
        &self,
        req: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<StreamDelta>,
        cancel: CancellationToken,
    ) -> Result<AssistantTurn, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        let url = if base.ends_with("/v1/messages") {
            base.to_string()
        } else if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        };

        let body = self.build_request_body(req);
        let mut rb = self
            .http
            .post(&url)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream");
        if !self.api_key.is_empty() {
            rb = match self.auth_header {
                AuthHeader::Auto | AuthHeader::XApiKey => rb.header("x-api-key", &self.api_key),
                AuthHeader::Bearer => rb.bearer_auth(&self.api_key),
            };
        }
        for (k, v) in &self.extra_headers {
            rb = rb.header(k, v);
        }
        if self.send_opencode_session {
            rb = rb.header("x-opencode-session", &req.session_id);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            r = rb.json(&body).send() => r.map_err(|e| ProviderError::Transport(e.to_string()))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(ProviderError::classify_http(
                &self.provider_id,
                status,
                &text,
            ));
        }

        let mut sse = resp.bytes_stream().eventsource();
        let mut blocks: BTreeMap<usize, AnthBlock> = BTreeMap::new();
        let mut usage = TokenUsage::default();
        let mut stop_reason_raw = String::new();

        loop {
            let ev = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                item = sse.next() => item,
            };
            let Some(item) = ev else { break };
            let msg =
                item.map_err(|e| ProviderError::Transport(format!("Anthropic SSE error: {e}")))?;
            let data = msg.data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let parsed: Value = serde_json::from_str(data)
                .map_err(|e| ProviderError::Protocol(format!("invalid Anthropic SSE JSON: {e}")))?;
            let etype = parsed["type"].as_str().unwrap_or("");
            match etype {
                "error" => {
                    let emsg = parsed["error"]["message"]
                        .as_str()
                        .unwrap_or("Anthropic stream error");
                    return Err(ProviderError::classify_http(&self.provider_id, 429, emsg));
                }
                "message_start" => {
                    if let Some(u) = parsed["message"].get("usage") {
                        apply_anthropic_usage(&mut usage, u);
                    }
                }
                "content_block_start" => {
                    let idx = parsed["index"].as_u64().unwrap_or(0) as usize;
                    let cb = &parsed["content_block"];
                    match cb["type"].as_str().unwrap_or("") {
                        "text" => {
                            blocks.insert(idx, AnthBlock::Text(String::new()));
                        }
                        "thinking" => {
                            blocks.insert(idx, AnthBlock::Thinking(String::new(), None));
                        }
                        "tool_use" => {
                            let id = cb["id"].as_str().unwrap_or("").to_string();
                            let name = cb["name"].as_str().unwrap_or("").to_string();
                            let _ = delta_tx.send(StreamDelta::ToolCallStart {
                                id: id.clone(),
                                name: name.clone(),
                            });
                            blocks.insert(
                                idx,
                                AnthBlock::ToolUse {
                                    id,
                                    name,
                                    args: String::new(),
                                },
                            );
                        }
                        _ => {}
                    }
                }
                "content_block_delta" => {
                    let idx = parsed["index"].as_u64().unwrap_or(0) as usize;
                    let delta = &parsed["delta"];
                    match delta["type"].as_str().unwrap_or("") {
                        "text_delta" => {
                            if let Some(t) = delta["text"].as_str() {
                                if let Some(AnthBlock::Text(buf)) = blocks.get_mut(&idx) {
                                    buf.push_str(t);
                                }
                                let _ = delta_tx.send(StreamDelta::TextDelta(t.to_string()));
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta["thinking"].as_str() {
                                if let Some(AnthBlock::Thinking(buf, _)) = blocks.get_mut(&idx) {
                                    buf.push_str(t);
                                }
                                let _ = delta_tx.send(StreamDelta::ThinkingDelta(t.to_string()));
                            }
                        }
                        "signature_delta" => {
                            if let Some(sig) = delta["signature"].as_str()
                                && let Some(AnthBlock::Thinking(_, s)) = blocks.get_mut(&idx)
                            {
                                s.get_or_insert_with(String::new).push_str(sig);
                            }
                        }
                        "input_json_delta" => {
                            if let Some(pj) = delta["partial_json"].as_str()
                                && let Some(AnthBlock::ToolUse { id, args, .. }) =
                                    blocks.get_mut(&idx)
                            {
                                args.push_str(pj);
                                let _ = delta_tx.send(StreamDelta::ToolCallDelta {
                                    id: id.clone(),
                                    args_delta: pj.to_string(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                "message_delta" => {
                    if let Some(sr) = parsed["delta"]["stop_reason"].as_str() {
                        stop_reason_raw = sr.to_string();
                    }
                    if let Some(u) = parsed.get("usage") {
                        apply_anthropic_usage(&mut usage, u);
                    }
                }
                "message_stop" => break,
                _ => {}
            }
        }

        let mut content = Vec::new();
        for (_, b) in blocks {
            match b {
                AnthBlock::Text(t) if !t.is_empty() => content.push(ContentBlock::Text { text: t }),
                AnthBlock::Thinking(t, sig) => content.push(ContentBlock::Thinking {
                    thinking: t,
                    signature: sig,
                    encrypted_content: None,
                    item_id: None,
                }),
                AnthBlock::ToolUse { id, name, args } => {
                    let parsed_args = if args.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&args).unwrap_or_else(|_| json!({ "raw": args }))
                    };
                    content.push(ContentBlock::ToolCall {
                        id,
                        name,
                        arguments: parsed_args,
                        raw_input: None,
                        is_custom_grammar: false,
                    });
                }
                _ => {}
            }
        }
        let stop_reason = match stop_reason_raw.as_str() {
            "tool_use" => StopReason::ToolUse,
            "max_tokens" => StopReason::Length,
            _ if content
                .iter()
                .any(|c| matches!(c, ContentBlock::ToolCall { .. })) =>
            {
                StopReason::ToolUse
            }
            _ => StopReason::Stop,
        };
        let message = Message {
            role: Role::Assistant,
            content,
            tool_result: None,
            custom_type: None,
            usage: Some(usage.clone()),
            stop_reason: Some(stop_reason),
            response_id: None,
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        };
        Ok(AssistantTurn {
            message,
            usage,
            stop_reason,
            response_id: None,
            error_message: None,
        })
    }
}

enum AnthBlock {
    Text(String),
    Thinking(String, Option<String>),
    ToolUse {
        id: String,
        name: String,
        args: String,
    },
}

fn serialize_anthropic_tools(tools: &[ToolDef]) -> Vec<Value> {
    let mut out: Vec<Value> = tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.parameters,
            })
        })
        .collect();
    if let Some(last) = out.last_mut() {
        last["cache_control"] = json!({ "type": "ephemeral" });
    }
    out
}

/// Converts harness messages to strictly alternating `user`/`assistant` Anthropic Messages
/// with an ephemeral prompt-cache breakpoint on the latest user/tool_result turn.
pub fn serialize_anthropic_messages(messages: &[Message]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for msg in messages {
        match msg.role {
            Role::System => {}
            Role::User | Role::Custom => {
                let has_image = msg
                    .content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::Image { .. }));
                if has_image {
                    for b in &msg.content {
                        match b {
                            ContentBlock::Text { text } if !text.is_empty() => {
                                push_merged_role(
                                    &mut out,
                                    "user",
                                    json!({ "type": "text", "text": text }),
                                );
                            }
                            ContentBlock::Image {
                                media_type,
                                data_base64,
                            } => {
                                push_merged_role(
                                    &mut out,
                                    "user",
                                    json!({
                                        "type": "image",
                                        "source": {
                                            "type": "base64",
                                            "media_type": media_type,
                                            "data": data_base64,
                                        }
                                    }),
                                );
                            }
                            _ => {}
                        }
                    }
                } else {
                    let block = json!({ "type": "text", "text": msg.plain_text() });
                    push_merged_role(&mut out, "user", block);
                }
            }
            Role::ToolResult => {
                if let Some(tr) = &msg.tool_result {
                    let block = json!({
                        "type": "tool_result",
                        "tool_use_id": tr.tool_call_id,
                        "content": tr.content,
                        "is_error": tr.is_error,
                    });
                    push_merged_role(&mut out, "user", block);
                }
            }
            Role::Assistant => {
                for b in &msg.content {
                    match b {
                        ContentBlock::Thinking {
                            thinking,
                            signature,
                            ..
                        } => {
                            let mut obj = json!({ "type": "thinking", "thinking": thinking });
                            if let Some(sig) = signature {
                                obj["signature"] = json!(sig);
                            }
                            push_merged_role(&mut out, "assistant", obj);
                        }
                        ContentBlock::Text { text } if !text.is_empty() => {
                            push_merged_role(
                                &mut out,
                                "assistant",
                                json!({ "type": "text", "text": text }),
                            );
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            push_merged_role(
                                &mut out,
                                "assistant",
                                json!({
                                    "type": "tool_use",
                                    "id": id,
                                    "name": name,
                                    "input": arguments,
                                }),
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if let Some(last_user) = out.iter_mut().rev().find(|m| m["role"] == "user")
        && let Some(arr) = last_user["content"].as_array_mut()
        && let Some(last_block) = arr.last_mut()
    {
        last_block["cache_control"] = json!({ "type": "ephemeral" });
    }
    out
}

fn apply_anthropic_usage(usage: &mut TokenUsage, u: &Value) {
    if let Some(inp) = u.get("input_tokens").and_then(Value::as_u64) {
        usage.input = inp;
    }
    if let Some(out) = u.get("output_tokens").and_then(Value::as_u64) {
        usage.output = out;
    }
    if let Some(cr) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
        usage.cache_read = cr;
    }
    if let Some(cw) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
        usage.cache_write = cw;
    }
}

fn push_merged_role(out: &mut Vec<Value>, role: &str, block: Value) {
    if let Some(prev) = out.last_mut()
        && prev["role"] == role
        && let Some(arr) = prev["content"].as_array_mut()
    {
        arr.push(block);
        return;
    }
    out.push(json!({
        "role": role,
        "content": [block],
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::ToolResultData;

    #[test]
    fn merges_consecutive_tool_results_and_marks_cache_breakpoint() {
        let m1 = Message::tool_result(ToolResultData {
            tool_call_id: "t1".into(),
            tool_name: "read".into(),
            content: "a".into(),
            is_error: false,
            is_custom_grammar: false,
            details: None,
        });
        let m2 = Message::tool_result(ToolResultData {
            tool_call_id: "t2".into(),
            tool_name: "grep".into(),
            content: "b".into(),
            is_error: false,
            is_custom_grammar: false,
            details: None,
        });
        let serialized = serialize_anthropic_messages(&[m1, m2]);
        assert_eq!(serialized.len(), 1);
        assert_eq!(serialized[0]["role"], "user");
        let blocks = serialized[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn merges_vercel_gateway_usage_from_message_delta() {
        let mut usage = TokenUsage::default();
        // Vercel AI Gateway sends zeros in message_start and real totals in message_delta.
        apply_anthropic_usage(
            &mut usage,
            &json!({
                "input_tokens": 0,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
            }),
        );
        apply_anthropic_usage(
            &mut usage,
            &json!({
                "input_tokens": 412,
                "output_tokens": 88,
                "cache_read_input_tokens": 1280,
                "cache_creation_input_tokens": 0,
            }),
        );
        assert_eq!(usage.input, 412);
        assert_eq!(usage.output, 88);
        assert_eq!(usage.cache_read, 1280);
        assert_eq!(usage.cache_write, 0);

        // Native Anthropic sends input in message_start and only output in message_delta.
        let mut native = TokenUsage::default();
        apply_anthropic_usage(
            &mut native,
            &json!({
                "input_tokens": 900,
                "cache_read_input_tokens": 2048,
                "cache_creation_input_tokens": 128,
            }),
        );
        apply_anthropic_usage(&mut native, &json!({ "output_tokens": 55 }));
        assert_eq!(native.input, 900);
        assert_eq!(native.output, 55);
        assert_eq!(native.cache_read, 2048);
        assert_eq!(native.cache_write, 128);
    }

    #[test]
    fn raises_default_max_tokens_when_max_thinking_budget_requested() {
        let p =
            AnthropicMessagesProvider::new("vercel", "https://ai-gateway.vercel.sh", "k", false);
        let req = TurnRequest {
            session_id: "s1".into(),
            model_id: "deepseek/deepseek-v4.1-flash-1214".into(),
            system_prompt: "sys".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            thinking: Some(ThinkingLevel::Max),
            max_tokens: None,
            transport: baekji_protocol::TransportMode::Auto,
        };
        let body = p.build_request_body(&req);
        assert_eq!(body["max_tokens"], 32_768);
        assert_eq!(body["thinking"]["budget_tokens"], 24_576);
    }

    #[test]
    fn serializes_user_image_blocks_as_base64_source() {
        let msg = Message::user_with_blocks(vec![
            ContentBlock::text("check table"),
            ContentBlock::image("image/png", "CCCC"),
        ]);
        let msgs = serialize_anthropic_messages(&[msg]);
        let parts = msgs[0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image");
        assert_eq!(parts[1]["source"]["type"], "base64");
        assert_eq!(parts[1]["source"]["media_type"], "image/png");
        assert_eq!(parts[1]["source"]["data"], "CCCC");
    }

    #[test]
    fn merges_tool_result_before_custom_tool_image_in_single_user_turn() {
        let assistant = Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolCall {
                id: "call_img".into(),
                name: "read".into(),
                arguments: json!({"path": "render.png"}),
                raw_input: None,
                is_custom_grammar: false,
            }],
            tool_result: None,
            custom_type: None,
            usage: None,
            stop_reason: Some(StopReason::ToolUse),
            response_id: None,
            timestamp_ms: 0,
        };
        let tr = Message::tool_result(baekji_protocol::ToolResultData {
            tool_call_id: "call_img".into(),
            tool_name: "read".into(),
            content: "Loaded image render.png (image/png, 42 bytes)".into(),
            is_error: false,
            is_custom_grammar: false,
            details: None,
        });
        let img = Message::custom_with_blocks(
            "tool_image",
            vec![
                ContentBlock::text("[Image loaded by read: render.png (image/png)]"),
                ContentBlock::image("image/png", "QUFB"),
            ],
        );

        let msgs = serialize_anthropic_messages(&[assistant, tr, img]);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "assistant");
        assert_eq!(msgs[1]["role"], "user");
        let parts = msgs[1]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "tool_result");
        assert_eq!(parts[0]["tool_use_id"], "call_img");
        assert_eq!(parts[1]["type"], "text");
        assert_eq!(parts[2]["type"], "image");
        assert_eq!(parts[2]["source"]["data"], "QUFB");
    }
}
