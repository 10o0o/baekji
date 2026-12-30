use crate::traits::{DelegatedEvaluator, NativeProvider, ProviderError, TurnRequest};
use async_trait::async_trait;
use baekji_protocol::{
    EvalStreamEvent, EvalVerdict, Message, ModelRef, StreamDelta, TransportMode,
};
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Sanctioned Claude Pro/Max subscription bridge via the unmodified official `claude` CLI
/// (`claude -p --output-format stream-json --permission-mode plan`).
/// Strictly isolated to independent diff evaluation (`/eval`, `--eval`) — never extracts OAuth tokens.
pub struct ClaudeCliEvaluator {
    binary: String,
    model: String,
}

impl ClaudeCliEvaluator {
    pub fn new(binary: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
            model: model.into(),
        }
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

    pub fn finalize_output(
        exit_success: bool,
        stdout_text: &str,
        stderr_text: &str,
        model: &str,
    ) -> Result<EvalVerdict, ProviderError> {
        let upper = stdout_text.to_ascii_uppercase();
        let has_verdict = upper.contains("VERDICT: PASS") || upper.contains("VERDICT: FAIL");
        let combined = if stderr_text.trim().is_empty() {
            stdout_text.trim().to_string()
        } else if stdout_text.trim().is_empty() {
            stderr_text.trim().to_string()
        } else {
            format!("{}\n{}", stdout_text.trim(), stderr_text.trim())
        };
        let lower = combined.to_ascii_lowercase();
        let looks_like_quota = lower.contains("weekly limit")
            || lower.contains("you've hit your")
            || lower.contains("usage limit")
            || lower.contains("rate limit")
            || lower.contains("quota exceeded")
            || lower.contains("out of usage")
            || (lower.contains("limit") && lower.contains("resets "));

        if !has_verdict && looks_like_quota {
            return Err(ProviderError::QuotaExhausted {
                provider: "claude".to_string(),
                message: combined.chars().take(400).collect(),
            });
        }
        if !exit_success && !has_verdict {
            let detail = if combined.is_empty() {
                "claude evaluator exited with non-zero status without verdict".to_string()
            } else {
                combined.chars().take(400).collect()
            };
            return Err(ProviderError::Transport(detail));
        }
        Ok(Self::parse_verdict(stdout_text, model))
    }
}

#[async_trait]
impl DelegatedEvaluator for ClaudeCliEvaluator {
    async fn evaluate_diff(
        &self,
        cwd: &Path,
        spec_summary: &str,
        git_diff: &str,
        verify_summary: &str,
        event_tx: mpsc::UnboundedSender<EvalStreamEvent>,
        cancel: CancellationToken,
    ) -> Result<EvalVerdict, ProviderError> {
        let prompt = Self::build_eval_prompt(spec_summary, git_diff, verify_summary);
        let mut child = Command::new(&self.binary)
            .current_dir(cwd)
            .args([
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--permission-mode",
                "plan",
                "--model",
                &self.model,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                ProviderError::Transport(format!(
                    "failed to spawn official '{}' CLI (ensure `claude` is installed and signed in via `claude auth login`): {e}",
                    self.binary
                ))
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(prompt.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Transport("claude stdout unavailable".into()))?;
        let stderr_pipe = child.stderr.take();
        let stderr_task = tokio::spawn(async move {
            let mut buf = String::new();
            if let Some(se) = stderr_pipe {
                let mut reader = BufReader::new(se);
                let _ = tokio::io::AsyncReadExt::read_to_string(&mut reader, &mut buf).await;
            }
            buf
        });
        let mut reader = BufReader::new(stdout).lines();
        let mut accumulated = String::new();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = child.kill().await;
                    return Err(ProviderError::Cancelled);
                }
                line = reader.next_line() => line.map_err(|e| ProviderError::Transport(e.to_string()))?,
            };
            let Some(line) = next else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if let Some(ev_type) = val["type"].as_str() {
                    match ev_type {
                        "assistant" => {
                            if let Some(blocks) = val["message"]["content"].as_array() {
                                for b in blocks {
                                    match b["type"].as_str().unwrap_or("") {
                                        "text" => {
                                            if let Some(t) = b["text"].as_str() {
                                                accumulated.push_str(t);
                                                accumulated.push('\n');
                                                let _ = event_tx
                                                    .send(EvalStreamEvent::Text(t.to_string()));
                                            }
                                        }
                                        "thinking" => {
                                            if let Some(t) = b["thinking"].as_str() {
                                                let _ = event_tx
                                                    .send(EvalStreamEvent::Thinking(t.to_string()));
                                            }
                                        }
                                        "tool_use" => {
                                            let name = b["name"].as_str().unwrap_or("tool");
                                            let _ = event_tx.send(EvalStreamEvent::ToolUse {
                                                name: name.to_string(),
                                                summary: b["input"].to_string(),
                                            });
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        "result" => {
                            if let Some(res_text) = val["result"].as_str()
                                && accumulated.trim().is_empty()
                            {
                                accumulated.push_str(res_text);
                                let _ = event_tx.send(EvalStreamEvent::Text(res_text.to_string()));
                            }
                        }
                        _ => {}
                    }
                }
            } else {
                accumulated.push_str(trimmed);
                accumulated.push('\n');
            }
        }

        let status = child
            .wait()
            .await
            .map_err(|e| ProviderError::Transport(e.to_string()))?;
        let stderr_text = stderr_task.await.unwrap_or_default();
        Self::finalize_output(status.success(), &accumulated, &stderr_text, &self.model)
    }
}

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
        let prompt = ClaudeCliEvaluator::build_eval_prompt(spec_summary, git_diff, verify_summary);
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
        Ok(ClaudeCliEvaluator::parse_verdict(
            &full_text,
            &self.model.canonical_key(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pass_and_fail_verdicts() {
        let ok = ClaudeCliEvaluator::parse_verdict("검토 완료: 문제 없음\nVERDICT: PASS", "opus");
        assert!(ok.passed);
        let fail =
            ClaudeCliEvaluator::parse_verdict("누락된 엣지케이스 발견\nVERDICT: FAIL", "opus");
        assert!(!fail.passed);
    }

    #[test]
    fn detects_weekly_limit_as_quota_exhausted_not_fail_verdict() {
        let err = ClaudeCliEvaluator::finalize_output(
            false,
            "You've hit your weekly limit · resets Dec 31, 7pm (Asia/Seoul)",
            "",
            "opus",
        )
        .expect_err("weekly limit must return QuotaExhausted");
        assert!(err.is_terminal_quota(), "got {err:?}");
    }

    #[test]
    fn does_not_misclassify_rate_limit_mention_inside_valid_verdict() {
        let v = ClaudeCliEvaluator::finalize_output(
            true,
            "rate limit 헤더 검사가 누락되었습니다.\nVERDICT: FAIL",
            "",
            "opus",
        )
        .expect("explicit VERDICT: FAIL must remain a normal EvalVerdict");
        assert!(!v.passed);
    }

    #[test]
    fn errors_on_nonzero_exit_without_verdict() {
        let err = ClaudeCliEvaluator::finalize_output(
            false,
            "",
            "authentication required; run claude auth login",
            "opus",
        )
        .expect_err("non-zero exit without verdict must return error");
        assert!(matches!(err, ProviderError::Transport(_)));
    }
}
