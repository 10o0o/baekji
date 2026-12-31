use crate::traits::{DelegatedEvaluator, NativeProvider, ProviderError, TurnRequest};
use async_trait::async_trait;
use baekji_protocol::{
    EvalStreamEvent, EvalVerdict, Message, ModelRef, StreamDelta, TransportMode,
};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Provider-agnostic read-only diff reviewer backed by whichever `NativeProvider`
/// the user has connected (zero external CLI dependency).
pub struct NativeProviderEvaluator {
    provider: Arc<dyn NativeProvider>,
    model: ModelRef,
}

impl NativeProviderEvaluator {
    pub fn new(provider: Arc<dyn NativeProvider>, model: ModelRef) -> Self {
        Self { provider, model }
    }

    pub fn build_eval_prompt(spec_summary: &str, git_diff: &str, verify_summary: &str) -> String {
        let diff_trimmed: String = git_diff.chars().take(48_000).collect();
        format!(
            "You are an independent, read-only senior code reviewer. Do NOT edit files.\n\
             Audit the change strictly against the spec and verification summary below.\n\
             Respond concisely in the same language as the spec (default English) and end with a single verdict line: `VERDICT: PASS` or `VERDICT: FAIL`.\n\n\
             ## Spec / Task\n{spec_summary}\n\n\
             ## Verification Output\n{verify_summary}\n\n\
             ## Git Diff\n```diff\n{diff_trimmed}\n```\n"
        )
    }

    pub fn parse_verdict(raw_output: &str, model: &str) -> EvalVerdict {
        let upper = raw_output.to_ascii_uppercase();
        let passed = upper.contains("VERDICT: PASS") && !upper.contains("VERDICT: FAIL");
        let summary = raw_output
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("(no evaluator output)")
            .to_string();
        EvalVerdict {
            passed,
            summary,
            raw_output: raw_output.to_string(),
            model: model.to_string(),
        }
    }
}

#[async_trait]
impl DelegatedEvaluator for NativeProviderEvaluator {
    async fn evaluate_diff(
        &self,
        _cwd: &Path,
        spec_summary: &str,
        git_diff: &str,
        verify_summary: &str,
        event_tx: mpsc::UnboundedSender<EvalStreamEvent>,
        cancel: CancellationToken,
    ) -> Result<EvalVerdict, ProviderError> {
        let prompt = Self::build_eval_prompt(spec_summary, git_diff, verify_summary);
        let req = TurnRequest {
            session_id: "review-readonly".to_string(),
            model_id: self.model.model_id.clone(),
            system_prompt: "You are a strict, read-only senior code reviewer. Never propose shell executions; audit the diff and end with `VERDICT: PASS` or `VERDICT: FAIL`.".to_string(),
            messages: vec![Message::user(prompt)],
            tools: Vec::new(),
            thinking: self.model.thinking,
            max_tokens: Some(4096),
            transport: TransportMode::Auto,
        };
        let (dtx, mut drx) = mpsc::unbounded_channel();
        let fwd_tx = event_tx.clone();
        let forwarder = tokio::spawn(async move {
            let mut line_buf = String::new();
            while let Some(delta) = drx.recv().await {
                match delta {
                    StreamDelta::TextDelta(t) => {
                        line_buf.push_str(&t);
                        if let Some(pos) = line_buf.rfind('\n') {
                            let ready = line_buf[..pos].to_string();
                            line_buf = line_buf[pos + 1..].to_string();
                            if !ready.is_empty() {
                                let _ = fwd_tx.send(EvalStreamEvent::Text(ready));
                            }
                        }
                    }
                    StreamDelta::ThinkingDelta(t) if !t.is_empty() => {
                        let _ = fwd_tx.send(EvalStreamEvent::Thinking(t));
                    }
                    _ => {}
                }
            }
            if !line_buf.is_empty() {
                let _ = fwd_tx.send(EvalStreamEvent::Text(line_buf));
            }
        });

        let turn = self.provider.stream_turn(&req, dtx, cancel).await?;
        let _ = forwarder.await;
        let full_text = turn.message.plain_text();
        Ok(Self::parse_verdict(&full_text, &self.model.canonical_key()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pass_and_fail_verdicts() {
        let ok = NativeProviderEvaluator::parse_verdict(
            "검토 완료: 문제 없음\nVERDICT: PASS",
            "openai/gpt-6.2-sol",
        );
        assert!(ok.passed);
        let fail = NativeProviderEvaluator::parse_verdict(
            "누락된 엣지케이스 발견\nVERDICT: FAIL",
            "openai/gpt-6.2-sol",
        );
        assert!(!fail.passed);
    }

    #[test]
    fn handles_rate_limit_mention_inside_valid_verdict() {
        let v = NativeProviderEvaluator::parse_verdict(
            "rate limit 헤더 검사가 누락되었습니다.\nVERDICT: FAIL",
            "opencode-go/deepseek-v4.1-flash",
        );
        assert!(!v.passed);
    }
}
