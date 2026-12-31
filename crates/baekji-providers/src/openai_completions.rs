use crate::traits::{NativeProvider, ProviderError, TurnRequest};
use async_trait::async_trait;
use baekji_protocol::{
    AssistantTurn, AuthHeader, ContentBlock, Message, ReasoningStyle, Role, StopReason,
    StreamDelta, ThinkingLevel, TokenUsage, ToolDef,
};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// OpenAI Chat Completions SSE adapter for OpenAI-compatible gateways and local servers
/// (`llama.cpp`, `vLLM`, `Ollama`).
pub struct OpenAiCompletionsProvider {
    provider_id: String,
    base_url: String,
    api_key: String,
    send_opencode_session: bool,
    extra_headers: Vec<(String, String)>,
    auth_header: AuthHeader,
    reasoning_style: ReasoningStyle,
    http: reqwest::Client,
}

impl OpenAiCompletionsProvider {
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
            reasoning_style: ReasoningStyle::Auto,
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

    pub fn with_reasoning_style(mut self, reasoning_style: ReasoningStyle) -> Self {
        self.reasoning_style = reasoning_style;
        self
    }

    pub fn resolve_http_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }

    pub fn build_request_body(&self, req: &TurnRequest) -> Value {
        let use_deepseek = match self.reasoning_style {
            ReasoningStyle::Auto => req.model_id.to_ascii_lowercase().contains("deepseek"),
            ReasoningStyle::Deepseek => true,
            ReasoningStyle::Standard | ReasoningStyle::None => false,
        };
        let messages =
            serialize_completions_messages(&req.system_prompt, &req.messages, use_deepseek);
        let tools = serialize_completions_tools(&req.tools);

        let mut body = json!({
            "model": req.model_id,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = json!("auto");
        }
        if let Some(max_tok) = req.max_tokens {
            body["max_tokens"] = json!(max_tok);
        }
        if let Some(thinking) = req.thinking {
            match self.reasoning_style {
                ReasoningStyle::None => {}
                ReasoningStyle::Deepseek => {
                    let enabled = !matches!(thinking, ThinkingLevel::Off);
                    body["thinking"] =
                        json!({ "type": if enabled { "enabled" } else { "disabled" } });
                    if enabled {
                        let effort = match thinking {
                            ThinkingLevel::Minimal | ThinkingLevel::Low => "low",
                            ThinkingLevel::Medium => "medium",
                            ThinkingLevel::High => "high",
                            ThinkingLevel::Xhigh | ThinkingLevel::Max => "max",
                            ThinkingLevel::Off => unreachable!(),
                        };
                        body["reasoning_effort"] = json!(effort);
                    }
                }
                ReasoningStyle::Auto if use_deepseek => {
                    let enabled = !matches!(thinking, ThinkingLevel::Off);
                    body["thinking"] =
                        json!({ "type": if enabled { "enabled" } else { "disabled" } });
                    if enabled {
                        let effort = match thinking {
                            ThinkingLevel::Minimal | ThinkingLevel::Low => "low",
                            ThinkingLevel::Medium => "medium",
                            ThinkingLevel::High => "high",
                            ThinkingLevel::Xhigh | ThinkingLevel::Max => "max",
                            ThinkingLevel::Off => unreachable!(),
                        };
                        body["reasoning_effort"] = json!(effort);
                    }
                }
                ReasoningStyle::Auto | ReasoningStyle::Standard => {
                    if !matches!(thinking, ThinkingLevel::Off) {
                        body["reasoning_effort"] = json!(thinking.as_str());
                    }
                }
            }
        }
        body
    }
}

#[async_trait]
impl NativeProvider for OpenAiCompletionsProvider {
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
        let url = self.resolve_http_url();
        let body = self.build_request_body(req);

        let mut rb = self
            .http
            .post(&url)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream");
        if !self.api_key.is_empty() {
            rb = match self.auth_header {
                AuthHeader::Auto | AuthHeader::Bearer => rb.bearer_auth(&self.api_key),
                AuthHeader::XApiKey => rb.header("x-api-key", &self.api_key),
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
            let retry_after_ms = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|secs| secs.saturating_mul(1_000).min(60_000));
            let text = resp.text().await.unwrap_or_default();
            let mut err = ProviderError::classify_http(&self.provider_id, status, &text);
            if let ProviderError::RateLimited {
                retry_after_ms: ref mut slot,
                ..
            } = err
            {
                *slot = retry_after_ms;
            }
            return Err(err);
        }

        let mut sse = resp.bytes_stream().eventsource();
        let mut text_buf = String::new();
        let mut reasoning_buf = String::new();
        let mut tools_by_idx: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = String::new();

        loop {
            let ev = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                item = sse.next() => item,
            };
            let Some(item) = ev else { break };
            let msg = item.map_err(|e| ProviderError::Transport(format!("SSE error: {e}")))?;
            let data = msg.data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let parsed: Value = serde_json::from_str(data).map_err(|e| {
                ProviderError::Protocol(format!("invalid completions SSE JSON: {e}"))
            })?;

            if let Some(u) = parsed.get("usage").filter(|v| v.is_object()) {
                let prompt_tok = u["prompt_tokens"].as_u64().unwrap_or(0);
                let cached = u["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .or_else(|| u["prompt_cache_hit_tokens"].as_u64())
                    .unwrap_or(0);
                let comp_tok = u["completion_tokens"].as_u64().unwrap_or(0);
                let reas_tok = u["completion_tokens_details"]["reasoning_tokens"]
                    .as_u64()
                    .unwrap_or(0);
                usage = TokenUsage {
                    input: prompt_tok.saturating_sub(cached),
                    output: comp_tok.saturating_sub(reas_tok),
                    reasoning: reas_tok,
                    cache_read: cached,
                    cache_write: 0,
                };
            }

            if let Some(choice) = parsed["choices"].as_array().and_then(|c| c.first()) {
                if let Some(fr) = choice["finish_reason"].as_str() {
                    finish_reason = fr.to_string();
                }
                let delta = &choice["delta"];
                if let Some(r) = delta["reasoning_content"]
                    .as_str()
                    .or_else(|| delta["reasoning"].as_str())
                {
                    reasoning_buf.push_str(r);
                    let _ = delta_tx.send(StreamDelta::ThinkingDelta(r.to_string()));
                }
                if let Some(c) = delta["content"].as_str() {
                    text_buf.push_str(c);
                    let _ = delta_tx.send(StreamDelta::TextDelta(c.to_string()));
                }
                if let Some(tcs) = delta["tool_calls"].as_array() {
                    for tc in tcs {
                        let idx = tc["index"].as_u64().unwrap_or(0) as usize;
                        let entry = tools_by_idx
                            .entry(idx)
                            .or_insert_with(|| (String::new(), String::new(), String::new()));
                        if let Some(id) = tc["id"].as_str() {
                            entry.0 = id.to_string();
                        }
                        if let Some(name) = tc["function"]["name"].as_str() {
                            entry.1.push_str(name);
                            let _ = delta_tx.send(StreamDelta::ToolCallStart {
                                id: entry.0.clone(),
                                name: entry.1.clone(),
                            });
                        }
                        if let Some(args) = tc["function"]["arguments"].as_str() {
                            entry.2.push_str(args);
                            let _ = delta_tx.send(StreamDelta::ToolCallDelta {
                                id: entry.0.clone(),
                                args_delta: args.to_string(),
                            });
                        }
                    }
                }
            }
        }

        let mut content = Vec::new();
        if !reasoning_buf.is_empty() {
            content.push(ContentBlock::Thinking {
                thinking: reasoning_buf,
                signature: None,
                encrypted_content: None,
                item_id: None,
            });
        }
        if !text_buf.is_empty() {
            content.push(ContentBlock::Text { text: text_buf });
        }
        for (_, (id, name, args_raw)) in tools_by_idx {
            let arguments =
                serde_json::from_str(&args_raw).unwrap_or_else(|_| json!({ "raw": args_raw }));
            content.push(ContentBlock::ToolCall {
                id,
                name,
                arguments,
                raw_input: None,
                is_custom_grammar: false,
            });
        }
        let stop_reason = match finish_reason.as_str() {
            "tool_calls" => StopReason::ToolUse,
            "length" => StopReason::Length,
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

fn serialize_completions_tools(tools: &[ToolDef]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                }
            })
        })
        .collect()
}

pub fn serialize_completions_messages(
    system_prompt: &str,
    messages: &[Message],
    preserve_deepseek_reasoning: bool,
) -> Vec<Value> {
    let mut out = Vec::new();
    if !system_prompt.trim().is_empty() {
        out.push(json!({ "role": "system", "content": system_prompt }));
    }
    for msg in messages {
        match msg.role {
            Role::System => out.push(json!({ "role": "system", "content": msg.plain_text() })),
            Role::User | Role::Custom => {
                let has_image = msg
                    .content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::Image { .. }));
                if has_image {
                    let mut parts = Vec::new();
                    for b in &msg.content {
                        match b {
                            ContentBlock::Text { text } if !text.is_empty() => {
                                parts.push(json!({ "type": "text", "text": text }));
                            }
                            ContentBlock::Image {
                                media_type,
                                data_base64,
                            } => {
                                parts.push(json!({
                                    "type": "image_url",
                                    "image_url": {
                                        "url": format!("data:{media_type};base64,{data_base64}"),
                                    }
                                }));
                            }
                            _ => {}
                        }
                    }
                    out.push(json!({ "role": "user", "content": parts }));
                } else {
                    out.push(json!({ "role": "user", "content": msg.plain_text() }));
                }
            }
            Role::Assistant => {
                let mut text = String::new();
                let mut reasoning = String::new();
                let mut tool_calls = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text: t } => text.push_str(t),
                        ContentBlock::Image { .. } => {}
                        ContentBlock::Thinking { thinking, .. } => reasoning.push_str(thinking),
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        } => {
                            tool_calls.push(json!({
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": arguments.to_string(),
                                }
                            }));
                        }
                    }
                }
                let mut obj = json!({ "role": "assistant" });
                if !text.is_empty() || tool_calls.is_empty() {
                    obj["content"] = json!(text);
                } else {
                    obj["content"] = Value::Null;
                }
                if !tool_calls.is_empty() {
                    obj["tool_calls"] = Value::Array(tool_calls);
                }
                if preserve_deepseek_reasoning && !reasoning.is_empty() {
                    obj["reasoning_content"] = json!(reasoning);
                }
                out.push(obj);
            }
            Role::ToolResult => {
                if let Some(tr) = &msg.tool_result {
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": tr.tool_call_id,
                        "content": tr.content,
                    }));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_reasoning_content_for_deepseek_assistant_messages() {
        let assistant = Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::Thinking {
                    thinking: "step by step".into(),
                    signature: None,
                    encrypted_content: None,
                    item_id: None,
                },
                ContentBlock::ToolCall {
                    id: "call_1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "README.md"}),
                    raw_input: None,
                    is_custom_grammar: false,
                },
            ],
            tool_result: None,
            custom_type: None,
            usage: None,
            stop_reason: Some(StopReason::ToolUse),
            response_id: None,
            timestamp_ms: 0,
        };
        let msgs = serialize_completions_messages("sys", &[assistant], true);
        assert_eq!(msgs[1]["reasoning_content"], "step by step");
        assert_eq!(msgs[1]["tool_calls"][0]["function"]["name"], "read");
    }

    #[test]
    fn serializes_user_image_blocks_as_image_url() {
        let msg = Message::user_with_blocks(vec![
            ContentBlock::text("inspect ui"),
            ContentBlock::image("image/png", "BBBB"),
        ]);
        let msgs = serialize_completions_messages("sys", &[msg], false);
        let parts = msgs[1]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,BBBB");
    }

    #[test]
    fn serializes_tool_result_followed_by_custom_tool_image_cleanly() {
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

        let msgs = serialize_completions_messages("sys", &[assistant, tr, img], true);
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "call_img");
        assert_eq!(msgs[3]["role"], "user");
        let parts = msgs[3]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,QUFB");
    }

    #[test]
    fn sets_deepseek_thinking_and_reasoning_effort_levels() {
        let prov =
            OpenAiCompletionsProvider::new("opencode-go", "https://example.invalid", "k", true);
        let make_req = |level: ThinkingLevel| TurnRequest {
            session_id: "s1".into(),
            model_id: "deepseek-v4.1-flash".into(),
            system_prompt: "sys".into(),
            messages: vec![Message::user("hi")],
            tools: vec![],
            thinking: Some(level),
            max_tokens: None,
            transport: baekji_protocol::TransportMode::Auto,
        };

        let off = prov.build_request_body(&make_req(ThinkingLevel::Off));
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());

        for (lvl, expected) in [
            (ThinkingLevel::Low, "low"),
            (ThinkingLevel::High, "high"),
            (ThinkingLevel::Xhigh, "max"),
            (ThinkingLevel::Max, "max"),
        ] {
            let body = prov.build_request_body(&make_req(lvl));
            assert_eq!(body["thinking"]["type"], "enabled");
            assert_eq!(body["reasoning_effort"], expected);
        }
    }
}
