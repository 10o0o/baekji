use crate::traits::ProviderError;
use baekji_protocol::{
    AssistantTurn, ContentBlock, Message, Role, StopReason, StreamDelta, TokenUsage, ToolDef,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

pub(crate) fn serialize_responses_tools(tools: &[ToolDef], enable_grammar: bool) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            if enable_grammar && let Some(grammar) = &t.openai_lark_grammar {
                json!({
                    "type": "custom",
                    "name": t.name,
                    "description": t.description,
                    "format": {
                        "type": "grammar",
                        "syntax": grammar.syntax,
                        "definition": grammar.definition,
                    }
                })
            } else {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                    "strict": false,
                })
            }
        })
        .collect()
}

pub fn serialize_responses_input(system_prompt: &str, messages: &[Message]) -> Vec<Value> {
    let mut items = Vec::new();
    // Leading developer message preserves GPT-6.2+ prefix KV-Cache across turns (#12273).
    if !system_prompt.trim().is_empty() {
        items.push(json!({
            "role": "developer",
            "content": system_prompt,
        }));
    }
    for msg in messages {
        match msg.role {
            Role::System => {
                items.push(json!({ "role": "developer", "content": msg.plain_text() }));
            }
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
                                parts.push(json!({ "type": "input_text", "text": text }));
                            }
                            ContentBlock::Image {
                                media_type,
                                data_base64,
                            } => {
                                parts.push(json!({
                                    "type": "input_image",
                                    "image_url": format!("data:{media_type};base64,{data_base64}"),
                                }));
                            }
                            _ => {}
                        }
                    }
                    if !parts.is_empty() {
                        items.push(json!({
                            "role": "user",
                            "content": parts,
                        }));
                    }
                } else {
                    items.push(json!({
                        "role": "user",
                        "content": [{ "type": "input_text", "text": msg.plain_text() }],
                    }));
                }
            }
            Role::Assistant => {
                for block in &msg.content {
                    match block {
                        ContentBlock::Thinking {
                            thinking,
                            encrypted_content: Some(enc),
                            item_id,
                            ..
                        } => {
                            let mut obj = json!({
                                "type": "reasoning",
                                "summary": if thinking.is_empty() { json!([]) } else { json!([{ "type": "summary_text", "text": thinking }]) },
                                "encrypted_content": enc,
                            });
                            if let Some(id) = item_id {
                                obj["id"] = json!(id);
                            }
                            items.push(obj);
                        }
                        ContentBlock::Text { text } if !text.is_empty() => {
                            items.push(json!({
                                "type": "message",
                                "role": "assistant",
                                "status": "completed",
                                "content": [{ "type": "output_text", "text": text }],
                            }));
                        }
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                            raw_input,
                            is_custom_grammar,
                        } => {
                            if *is_custom_grammar {
                                let input_str = raw_input.clone().unwrap_or_else(|| {
                                    arguments
                                        .get("patch")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or_default()
                                        .to_string()
                                });
                                items.push(json!({
                                    "type": "custom_tool_call",
                                    "call_id": id,
                                    "name": name,
                                    "input": input_str,
                                }));
                            } else {
                                items.push(json!({
                                    "type": "function_call",
                                    "call_id": id,
                                    "name": name,
                                    "arguments": arguments.to_string(),
                                }));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Role::ToolResult => {
                if let Some(tr) = &msg.tool_result {
                    if tr.is_custom_grammar {
                        items.push(json!({
                            "type": "custom_tool_call_output",
                            "call_id": tr.tool_call_id,
                            "output": tr.content,
                        }));
                    } else {
                        items.push(json!({
                            "type": "function_call_output",
                            "call_id": tr.tool_call_id,
                            "output": tr.content,
                        }));
                    }
                }
            }
        }
    }
    items
}

pub(crate) fn count_assistant_output_items(msg: &Message) -> usize {
    msg.content
        .iter()
        .filter(|b| match b {
            ContentBlock::Thinking {
                encrypted_content, ..
            } => encrypted_content.is_some(),
            ContentBlock::Text { text } => !text.is_empty(),
            ContentBlock::Image { .. } => false,
            ContentBlock::ToolCall { .. } => true,
        })
        .count()
}

#[derive(Default)]
struct PendingToolItem {
    call_id: String,
    name: String,
    args_buf: String,
    is_custom_grammar: bool,
}

#[derive(Default)]
pub(crate) struct ResponsesAccumulator {
    text_buf: String,
    thinking_buf: String,
    thinking_encrypted: Option<String>,
    thinking_item_id: Option<String>,
    tools_by_item_id: BTreeMap<String, PendingToolItem>,
    tool_order: Vec<String>,
    usage: TokenUsage,
    response_id: Option<String>,
    stop_reason: Option<StopReason>,
    pub(crate) completed: bool,
}

impl ResponsesAccumulator {
    pub(crate) fn consume_event(
        &mut self,
        ev: &Value,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        provider: &str,
    ) -> Result<bool, ProviderError> {
        let etype = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match etype {
            "error" => {
                let msg = ev["error"]["message"]
                    .as_str()
                    .or_else(|| ev["message"].as_str())
                    .unwrap_or("Responses stream error");
                return Err(ProviderError::classify_http(provider, 429, msg));
            }
            "response.failed" => {
                let msg = ev["response"]["error"]["message"]
                    .as_str()
                    .unwrap_or("Responses turn failed");
                return Err(ProviderError::classify_http(provider, 429, msg));
            }
            "response.output_text.delta" => {
                if let Some(d) = ev["delta"].as_str() {
                    self.text_buf.push_str(d);
                    let _ = delta_tx.send(StreamDelta::TextDelta(d.to_string()));
                }
            }
            "response.reasoning_summary_text.delta" => {
                if let Some(d) = ev["delta"].as_str() {
                    self.thinking_buf.push_str(d);
                    let _ = delta_tx.send(StreamDelta::ThinkingDelta(d.to_string()));
                }
            }
            "response.output_item.added" => {
                let item = &ev["item"];
                let item_type = item["type"].as_str().unwrap_or("");
                let item_id = item["id"].as_str().unwrap_or("").to_string();
                if item_type == "function_call" || item_type == "custom_tool_call" {
                    let call_id = item["call_id"].as_str().unwrap_or(&item_id).to_string();
                    let name = item["name"].as_str().unwrap_or("").to_string();
                    let is_custom = item_type == "custom_tool_call";
                    let initial_args = if is_custom {
                        item["input"].as_str().unwrap_or("").to_string()
                    } else {
                        item["arguments"].as_str().unwrap_or("").to_string()
                    };
                    let _ = delta_tx.send(StreamDelta::ToolCallStart {
                        id: call_id.clone(),
                        name: name.clone(),
                    });
                    if !self.tools_by_item_id.contains_key(&item_id) {
                        self.tool_order.push(item_id.clone());
                    }
                    self.tools_by_item_id.insert(
                        item_id,
                        PendingToolItem {
                            call_id,
                            name,
                            args_buf: initial_args,
                            is_custom_grammar: is_custom,
                        },
                    );
                }
            }
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                let item_id = ev["item_id"].as_str().unwrap_or("");
                if let Some(d) = ev["delta"].as_str()
                    && let Some(entry) = self.tools_by_item_id.get_mut(item_id)
                {
                    entry.args_buf.push_str(d);
                    let _ = delta_tx.send(StreamDelta::ToolCallDelta {
                        id: entry.call_id.clone(),
                        args_delta: d.to_string(),
                    });
                }
            }
            "response.output_item.done" => {
                let item = &ev["item"];
                let item_type = item["type"].as_str().unwrap_or("");
                if item_type == "reasoning" {
                    if let Some(enc) = item["encrypted_content"].as_str() {
                        self.thinking_encrypted = Some(enc.to_string());
                    }
                    if let Some(id) = item["id"].as_str() {
                        self.thinking_item_id = Some(id.to_string());
                    }
                } else if item_type == "function_call" || item_type == "custom_tool_call" {
                    let item_id = item["id"].as_str().unwrap_or("").to_string();
                    let is_custom = item_type == "custom_tool_call";
                    let call_id = item["call_id"].as_str().unwrap_or(&item_id).to_string();
                    let name = item["name"].as_str().unwrap_or("").to_string();
                    let final_raw = if is_custom {
                        item["input"].as_str()
                    } else {
                        item["arguments"].as_str()
                    };
                    if !self.tools_by_item_id.contains_key(&item_id) {
                        self.tool_order.push(item_id.clone());
                    }
                    let entry =
                        self.tools_by_item_id
                            .entry(item_id)
                            .or_insert_with(|| PendingToolItem {
                                call_id,
                                name,
                                args_buf: String::new(),
                                is_custom_grammar: is_custom,
                            });
                    if let Some(raw) = final_raw
                        && !raw.is_empty()
                    {
                        entry.args_buf = raw.to_string();
                    }
                }
            }
            "response.completed" | "response.done" | "response.incomplete" => {
                let resp = &ev["response"];
                self.response_id = resp["id"].as_str().map(String::from);
                if let Some(u) = resp.get("usage") {
                    let total_in = u["input_tokens"].as_u64().unwrap_or(0);
                    let cached = u["input_tokens_details"]["cached_tokens"]
                        .as_u64()
                        .unwrap_or(0);
                    let total_out = u["output_tokens"].as_u64().unwrap_or(0);
                    let reas = u["output_tokens_details"]["reasoning_tokens"]
                        .as_u64()
                        .unwrap_or(0);
                    self.usage = TokenUsage {
                        input: total_in.saturating_sub(cached),
                        output: total_out.saturating_sub(reas),
                        reasoning: reas,
                        cache_read: cached,
                        cache_write: 0,
                    };
                }
                self.stop_reason = Some(if etype == "response.incomplete" {
                    StopReason::Length
                } else if !self.tool_order.is_empty() {
                    StopReason::ToolUse
                } else {
                    StopReason::Stop
                });
                self.completed = true;
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }

    pub(crate) fn finish(self) -> AssistantTurn {
        let mut content = Vec::new();
        if !self.thinking_buf.is_empty() || self.thinking_encrypted.is_some() {
            content.push(ContentBlock::Thinking {
                thinking: self.thinking_buf,
                signature: None,
                encrypted_content: self.thinking_encrypted,
                item_id: self.thinking_item_id,
            });
        }
        if !self.text_buf.is_empty() {
            content.push(ContentBlock::Text {
                text: self.text_buf,
            });
        }
        for key in self.tool_order {
            if let Some(t) = self.tools_by_item_id.get(&key) {
                let (arguments, raw_input) = if t.is_custom_grammar {
                    (json!({ "patch": t.args_buf }), Some(t.args_buf.clone()))
                } else {
                    let parsed = serde_json::from_str(&t.args_buf)
                        .unwrap_or_else(|_| json!({ "raw": t.args_buf }));
                    (parsed, None)
                };
                content.push(ContentBlock::ToolCall {
                    id: t.call_id.clone(),
                    name: t.name.clone(),
                    arguments,
                    raw_input,
                    is_custom_grammar: t.is_custom_grammar,
                });
            }
        }
        let stop_reason = self.stop_reason.unwrap_or_else(|| {
            if content
                .iter()
                .any(|c| matches!(c, ContentBlock::ToolCall { .. }))
            {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }
        });
        let message = Message {
            role: Role::Assistant,
            content,
            tool_result: None,
            custom_type: None,
            usage: Some(self.usage.clone()),
            stop_reason: Some(stop_reason),
            response_id: self.response_id.clone(),
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        };
        AssistantTurn {
            message,
            usage: self.usage,
            stop_reason,
            response_id: self.response_id,
            error_message: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::ConstrainedGrammar;

    #[test]
    fn attaches_openai_lark_grammar_only_for_codex_models() {
        let tools = vec![ToolDef {
            name: "apply_patch".into(),
            description: "Apply patch".into(),
            parameters: json!({
                "type": "object",
                "properties": { "patch": { "type": "string" } },
                "required": ["patch"]
            }),
            openai_lark_grammar: Some(ConstrainedGrammar {
                syntax: "lark".into(),
                definition: "start: \"*** Begin Patch\"".into(),
                input_property: "patch".into(),
            }),
        }];
        let codex_tools = serialize_responses_tools(&tools, true);
        assert_eq!(codex_tools[0]["type"], "custom");
        assert_eq!(codex_tools[0]["format"]["syntax"], "lark");

        let standard_tools = serialize_responses_tools(&tools, false);
        assert_eq!(standard_tools[0]["type"], "function");
    }

    #[test]
    fn serializes_user_image_blocks_as_input_image() {
        let msg = Message::user_with_blocks(vec![
            ContentBlock::text("check screenshot"),
            ContentBlock::image("image/png", "AAAA"),
        ]);
        let items = serialize_responses_input("sys", &[msg]);
        let content = items[1]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "input_text");
        assert_eq!(content[1]["type"], "input_image");
        assert_eq!(content[1]["image_url"], "data:image/png;base64,AAAA");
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

        let items = serialize_responses_input("sys", &[assistant, tr, img]);
        assert_eq!(items[1]["type"], "function_call");
        assert_eq!(items[2]["type"], "function_call_output");
        assert_eq!(items[2]["call_id"], "call_img");
        assert_eq!(items[3]["role"], "user");
        let content = items[3]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "input_text");
        assert_eq!(content[1]["type"], "input_image");
        assert_eq!(content[1]["image_url"], "data:image/png;base64,QUFB");
    }
}
