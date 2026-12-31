use crate::auth::{OAuthCredentials, OpenAiPkceClient};
use crate::responses_wire::{
    ResponsesAccumulator, count_assistant_output_items, serialize_responses_input,
    serialize_responses_tools,
};
use crate::traits::{NativeProvider, ProviderError, TurnRequest};
use async_trait::async_trait;
use baekji_protocol::{AssistantTurn, AuthHeader, StreamDelta, ThinkingLevel, TransportMode};
use eventsource_stream::Eventsource;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

const OPENAI_BETA_WS: &str = "responses_websockets=2026-02-06";

#[derive(Clone)]
pub enum ResponsesAuth {
    ApiKey {
        api_key: String,
        extra_headers: Vec<(String, String)>,
        auth_header: AuthHeader,
    },
    CodexOAuth(Arc<OpenAiPkceClient>),
}

struct WsSessionState {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    last_response_id: Option<String>,
    last_input_len: usize,
}

pub struct OpenAiResponsesProvider {
    provider_id: String,
    base_url: String,
    auth: ResponsesAuth,
    http: reqwest::Client,
    ws_state: Mutex<Option<WsSessionState>>,
    is_codex_backend: bool,
}

impl OpenAiResponsesProvider {
    pub fn codex_oauth(base_url: impl Into<String>, oauth: Arc<OpenAiPkceClient>) -> Self {
        Self {
            provider_id: "openai-codex".to_string(),
            base_url: base_url.into(),
            auth: ResponsesAuth::CodexOAuth(oauth),
            http: reqwest::Client::new(),
            ws_state: Mutex::new(None),
            is_codex_backend: true,
        }
    }

    pub fn api_key(
        provider_id: impl Into<String>,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        extra_headers: Vec<(String, String)>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            base_url: base_url.into(),
            auth: ResponsesAuth::ApiKey {
                api_key: api_key.into(),
                extra_headers,
                auth_header: AuthHeader::Auto,
            },
            http: reqwest::Client::new(),
            ws_state: Mutex::new(None),
            is_codex_backend: false,
        }
    }

    pub fn with_auth_header(mut self, header: AuthHeader) -> Self {
        if let ResponsesAuth::ApiKey { auth_header, .. } = &mut self.auth {
            *auth_header = header;
        }
        self
    }

    fn resolve_http_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if self.is_codex_backend {
            if base.ends_with("/codex/responses") {
                base.to_string()
            } else if base.ends_with("/codex") {
                format!("{base}/responses")
            } else {
                format!("{base}/codex/responses")
            }
        } else if base.ends_with("/responses") {
            base.to_string()
        } else {
            format!("{base}/responses")
        }
    }

    fn resolve_ws_url(&self) -> String {
        let http_url = self.resolve_http_url();
        if let Some(rest) = http_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = http_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            http_url
        }
    }

    async fn resolve_bearer_and_account(&self) -> Result<(String, Option<String>), ProviderError> {
        match &self.auth {
            ResponsesAuth::ApiKey { api_key, .. } => Ok((api_key.clone(), None)),
            ResponsesAuth::CodexOAuth(client) => {
                let creds: OAuthCredentials =
                    client
                        .get_valid_credentials()
                        .await
                        .map_err(|e| ProviderError::Auth {
                            provider: self.provider_id.clone(),
                            message: e.to_string(),
                        })?;
                Ok((creds.access, Some(creds.account_id)))
            }
        }
    }

    pub fn build_request_body(&self, req: &TurnRequest, enable_grammar: bool) -> Value {
        let input = serialize_responses_input(&req.system_prompt, &req.messages);
        let tools = serialize_responses_tools(&req.tools, enable_grammar);

        let mut body = json!({
            "model": req.model_id,
            "store": false,
            "stream": true,
            "input": input,
            "text": { "verbosity": "low" },
            "include": ["reasoning.encrypted_content"],
            "prompt_cache_key": req.session_id,
            "tool_choice": "auto",
            "parallel_tool_calls": true,
        });

        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        if let Some(max_tok) = req.max_tokens {
            body["max_output_tokens"] = json!(max_tok.max(16));
        }
        if let Some(thinking) = req.thinking {
            let effort = match thinking {
                ThinkingLevel::Off => "none",
                ThinkingLevel::Minimal => "low",
                ThinkingLevel::Low => "low",
                ThinkingLevel::Medium => "medium",
                ThinkingLevel::High => "high",
                ThinkingLevel::Xhigh => "xhigh",
                ThinkingLevel::Max => "max",
            };
            body["reasoning"] = json!({
                "effort": effort,
                "summary": "auto"
            });
        }
        body
    }

    async fn run_websocket_turn(
        &self,
        req: &TurnRequest,
        full_body: &Value,
        token: &str,
        account_id: Option<&str>,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        cancel: &CancellationToken,
    ) -> Result<AssistantTurn, ProviderError> {
        let mut guard = self.ws_state.lock().await;
        if guard.is_none() {
            let ws_url = self.resolve_ws_url();
            let mut ws_req = ws_url
                .into_client_request()
                .map_err(|e| ProviderError::Transport(e.to_string()))?;
            let headers = ws_req.headers_mut();
            let auth_header = match &self.auth {
                ResponsesAuth::ApiKey { auth_header, .. } => *auth_header,
                ResponsesAuth::CodexOAuth(_) => AuthHeader::Bearer,
            };
            if !token.is_empty() {
                match auth_header {
                    AuthHeader::Auto | AuthHeader::Bearer => {
                        headers.insert(
                            "Authorization",
                            format!("Bearer {token}")
                                .parse()
                                .map_err(|e| ProviderError::Protocol(format!("{e}")))?,
                        );
                    }
                    AuthHeader::XApiKey => {
                        headers.insert(
                            "x-api-key",
                            token
                                .parse()
                                .map_err(|e| ProviderError::Protocol(format!("{e}")))?,
                        );
                    }
                }
            }
            if let ResponsesAuth::ApiKey { extra_headers, .. } = &self.auth {
                for (k, v) in extra_headers {
                    if let (Ok(name), Ok(val)) = (
                        tokio_tungstenite::tungstenite::http::header::HeaderName::from_bytes(
                            k.as_bytes(),
                        ),
                        v.parse(),
                    ) {
                        headers.insert(name, val);
                    }
                }
            }
            headers.insert(
                "OpenAI-Beta",
                OPENAI_BETA_WS
                    .parse()
                    .map_err(|e| ProviderError::Protocol(format!("{e}")))?,
            );
            headers.insert(
                "session-id",
                req.session_id
                    .parse()
                    .map_err(|e| ProviderError::Protocol(format!("{e}")))?,
            );
            headers.insert(
                "x-client-request-id",
                req.session_id
                    .parse()
                    .map_err(|e| ProviderError::Protocol(format!("{e}")))?,
            );
            if let Some(acc) = account_id {
                headers.insert(
                    "chatgpt-account-id",
                    acc.parse()
                        .map_err(|e| ProviderError::Protocol(format!("{e}")))?,
                );
            }
            let (ws_stream, _) = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                res = connect_async(ws_req) => res.map_err(|e| ProviderError::Transport(format!("WS connect failed: {e}")))?,
            };
            *guard = Some(WsSessionState {
                stream: ws_stream,
                last_response_id: None,
                last_input_len: 0,
            });
        }

        let mut state = guard.take().expect("ws state initialized");
        let full_input = full_body["input"].as_array().cloned().unwrap_or_default();
        let mut payload = full_body.clone();
        if let Some(prev_id) = &state.last_response_id
            && full_input.len() > state.last_input_len
        {
            let delta_slice = full_input[state.last_input_len..].to_vec();
            payload["previous_response_id"] = json!(prev_id);
            payload["input"] = Value::Array(delta_slice);
        }
        payload["type"] = json!("response.create");

        if let Err(e) = state
            .stream
            .send(WsMessage::Text(payload.to_string().into()))
            .await
        {
            return Err(ProviderError::Transport(format!("WS send failed: {e}")));
        }

        let mut acc = ResponsesAccumulator::default();
        let mut socket_alive = true;
        loop {
            let next_msg = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(ProviderError::Cancelled);
                }
                msg = state.stream.next() => msg,
            };
            match next_msg {
                Some(Ok(WsMessage::Text(txt))) => {
                    let ev: Value = serde_json::from_str(&txt)
                        .map_err(|e| ProviderError::Protocol(format!("invalid WS JSON: {e}")))?;
                    if acc.consume_event(&ev, delta_tx, &self.provider_id)? {
                        break;
                    }
                }
                Some(Ok(WsMessage::Ping(p))) => {
                    let _ = state.stream.send(WsMessage::Pong(p)).await;
                }
                Some(Ok(WsMessage::Close(_))) | None => {
                    socket_alive = false;
                    if acc.completed {
                        break;
                    }
                    return Err(ProviderError::Transport(
                        "WebSocket closed before response.completed".into(),
                    ));
                }
                Some(Err(e)) => {
                    return Err(ProviderError::Transport(format!("WS read error: {e}")));
                }
                _ => {}
            }
        }

        let turn = acc.finish();
        if socket_alive {
            if let Some(ref rid) = turn.response_id {
                state.last_response_id = Some(rid.clone());
                // Next turn will append assistant output items + new tool outputs after current full_input.
                state.last_input_len =
                    full_input.len() + count_assistant_output_items(&turn.message);
            }
            *guard = Some(state);
        }
        Ok(turn)
    }

    async fn run_sse_turn(
        &self,
        req: &TurnRequest,
        body: &Value,
        token: &str,
        account_id: Option<&str>,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        cancel: &CancellationToken,
    ) -> Result<AssistantTurn, ProviderError> {
        let mut rb = self
            .http
            .post(self.resolve_http_url())
            .header("accept", "text/event-stream")
            .header("content-type", "application/json")
            .header("session-id", &req.session_id)
            .header("x-client-request-id", &req.session_id);
        let auth_header = match &self.auth {
            ResponsesAuth::ApiKey { auth_header, .. } => *auth_header,
            ResponsesAuth::CodexOAuth(_) => AuthHeader::Bearer,
        };
        if !token.is_empty() {
            rb = match auth_header {
                AuthHeader::Auto | AuthHeader::Bearer => rb.bearer_auth(token),
                AuthHeader::XApiKey => rb.header("x-api-key", token),
            };
        }

        if self.is_codex_backend {
            rb = rb.header("OpenAI-Beta", "responses=experimental");
        }
        if let Some(acc) = account_id {
            rb = rb.header("chatgpt-account-id", acc);
        }
        if let ResponsesAuth::ApiKey { extra_headers, .. } = &self.auth {
            for (k, v) in extra_headers {
                rb = rb.header(k, v);
            }
            if self.provider_id == "opencode-go" {
                rb = rb.header("x-opencode-session", &req.session_id);
            }
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
            r = rb.json(body).send() => r.map_err(|e| ProviderError::Transport(e.to_string()))?,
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
        let mut acc = ResponsesAccumulator::default();
        loop {
            let ev = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                item = sse.next() => item,
            };
            match ev {
                Some(Ok(msg)) => {
                    let data = msg.data.trim();
                    if data.is_empty() || data == "[DONE]" {
                        continue;
                    }
                    let parsed: Value = serde_json::from_str(data)
                        .map_err(|e| ProviderError::Protocol(format!("invalid SSE JSON: {e}")))?;
                    if acc.consume_event(&parsed, delta_tx, &self.provider_id)? {
                        break;
                    }
                }
                Some(Err(e)) => {
                    return Err(ProviderError::Transport(format!("SSE read error: {e}")));
                }
                None => break,
            }
        }
        Ok(acc.finish())
    }
}

#[async_trait]
impl NativeProvider for OpenAiResponsesProvider {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn supports_openai_lark_grammar(&self, model_id: &str) -> bool {
        let m = model_id.to_ascii_lowercase();
        self.is_codex_backend || m.contains("gpt-6") || m.contains("codex")
    }

    async fn stream_turn(
        &self,
        req: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<StreamDelta>,
        cancel: CancellationToken,
    ) -> Result<AssistantTurn, ProviderError> {
        let (token, account_id) = self.resolve_bearer_and_account().await?;
        let enable_grammar = self.supports_openai_lark_grammar(&req.model_id);
        let body = self.build_request_body(req, enable_grammar);

        let try_ws = self.is_codex_backend
            && matches!(
                req.transport,
                TransportMode::Auto | TransportMode::Websocket
            );
        if try_ws {
            match self
                .run_websocket_turn(
                    req,
                    &body,
                    &token,
                    account_id.as_deref(),
                    &delta_tx,
                    &cancel,
                )
                .await
            {
                Ok(turn) => return Ok(turn),
                Err(ProviderError::Cancelled) => return Err(ProviderError::Cancelled),
                Err(e) if e.is_terminal_quota() => return Err(e),
                Err(e) if matches!(req.transport, TransportMode::Websocket) => return Err(e),
                Err(_) => {
                    // Clean fallback to SSE when WebSocket handshake or mid-flight fails.
                }
            }
        }
        self.run_sse_turn(
            req,
            &body,
            &token,
            account_id.as_deref(),
            &delta_tx,
            &cancel,
        )
        .await
    }

    async fn close(&self) {
        let mut guard = self.ws_state.lock().await;
        if let Some(mut st) = guard.take() {
            let _ = st.stream.close(None).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::Message;

    #[test]
    fn passes_xhigh_and_max_reasoning_effort_to_responses_body() {
        let provider = OpenAiResponsesProvider::api_key(
            "openai-codex",
            "https://chatgpt.com/backend-api/codex/responses",
            "test-key",
            vec![],
        );
        for (level, expected) in [
            (ThinkingLevel::High, "high"),
            (ThinkingLevel::Xhigh, "xhigh"),
            (ThinkingLevel::Max, "max"),
        ] {
            let req = TurnRequest {
                session_id: "s1".into(),
                model_id: "gpt-6.3-astra".into(),
                system_prompt: "sys".into(),
                messages: vec![Message::user("hi")],
                tools: vec![],
                thinking: Some(level),
                max_tokens: None,
                transport: TransportMode::Auto,
            };
            let body = provider.build_request_body(&req, true);
            assert_eq!(body["reasoning"]["effort"], expected);
        }
    }
}
