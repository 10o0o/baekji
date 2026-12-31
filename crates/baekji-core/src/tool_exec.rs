use crate::agent::AgentKernel;
use crate::approval::{BashExecPlan, suggest_command_prefix};
use crate::async_bash::RunOrDetachOutcome;
use crate::checkpoint::extract_patch_target_paths;
use crate::question::{UserQuestionRequest, format_answers_for_tool_result, parse_ask_user_args};
use anyhow::{Context, Result};
use baekji_protocol::{HarnessConfig, JsonStreamEvent, StreamDelta, ToolCall, ToolResultData};
use baekji_tools::{
    BashOptions, BashSandboxMode, GrepParams, ReadCache, ReadOptions, ReadOutcome,
    detect_sandbox_backend, execute_apply_patch, execute_grep, execute_read_outcome,
    is_verifiable_code_path, looks_like_sandbox_denial, run_lean_bash,
};
use base64::Engine as _;
use futures::future::join_all;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub(crate) struct AttachedToolImage {
    pub path: String,
    pub media_type: String,
    pub data_base64: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ToolExecOutput {
    pub result: ToolResultData,
    pub attached_image: Option<AttachedToolImage>,
}

struct BgLaunchInfo {
    bg_id: u64,
    elapsed_sec: f64,
    short_cmd: String,
    preview: String,
}

enum BashExecOnce {
    Finished(baekji_tools::BashResult),
    Backgrounded(BgLaunchInfo),
}

impl AgentKernel {
    pub(crate) async fn execute_readonly_batch(
        &self,
        calls: &[ToolCall],
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        json_tx: Option<&mpsc::UnboundedSender<JsonStreamEvent>>,
    ) -> Vec<ToolExecOutput> {
        let supports_vision = self.supports_vision();
        let futs = calls.iter().map(|tc| {
            let cwd = self.cwd.clone();
            let cfg = self.cfg.clone();
            let read_cache = Arc::clone(&self.read_cache);
            let tc_clone = tc.clone();
            let dtx = delta_tx.clone();
            let jtx = json_tx.cloned();
            async move {
                let started = Instant::now();
                let (arg_summary, arg_detail) = summarize_tool_start(&tc_clone);
                let _ = dtx.send(StreamDelta::ToolExecStart {
                    id: tc_clone.id.clone(),
                    name: tc_clone.name.clone(),
                    summary: arg_summary,
                    detail: arg_detail,
                });
                if let Some(ref j) = jtx {
                    let _ = j.send(JsonStreamEvent::ToolExecutionStart {
                        tool_call_id: tc_clone.id.clone(),
                        tool_name: tc_clone.name.clone(),
                        args: tc_clone.arguments.clone(),
                    });
                }
                let (tr, attached_image) = match tc_clone.name.as_str() {
                    "read" => {
                        match run_read_tool(&tc_clone, &cwd, &cfg, &read_cache, supports_vision)
                            .await
                        {
                            Ok((text, img)) => (ok_tool_result(&tc_clone, text, None), img),
                            Err(e) => (err_tool_result(&tc_clone, e.to_string()), None),
                        }
                    }
                    "grep" => match run_grep_tool(&tc_clone, &cwd, &cfg).await {
                        Ok(text) => (ok_tool_result(&tc_clone, text, None), None),
                        Err(e) => (err_tool_result(&tc_clone, e.to_string()), None),
                    },
                    _ => (
                        err_tool_result(&tc_clone, "unexpected tool in readonly batch".into()),
                        None,
                    ),
                };
                let (end_summary, preview) = summarize_tool_end(&tc_clone, &tr);
                let _ = dtx.send(StreamDelta::ToolExecEnd {
                    id: tr.tool_call_id.clone(),
                    name: tr.tool_name.clone(),
                    is_error: tr.is_error,
                    duration_ms: started.elapsed().as_millis() as u64,
                    summary: end_summary,
                    preview,
                });
                if let Some(ref j) = jtx {
                    let _ = j.send(JsonStreamEvent::ToolExecutionEnd {
                        tool_call_id: tr.tool_call_id.clone(),
                        tool_name: tr.tool_name.clone(),
                        is_error: tr.is_error,
                        result: json!({
                            "content": [{ "type": "text", "text": tr.content }],
                            "details": tr.details,
                        }),
                    });
                }
                ToolExecOutput {
                    result: tr,
                    attached_image,
                }
            }
        });
        join_all(futs).await
    }

    pub(crate) async fn execute_single_tool(
        &mut self,
        tc: &ToolCall,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        json_tx: Option<&mpsc::UnboundedSender<JsonStreamEvent>>,
        cancel: CancellationToken,
    ) -> ToolExecOutput {
        let started = Instant::now();
        let (arg_summary, arg_detail) = summarize_tool_start(tc);
        let _ = delta_tx.send(StreamDelta::ToolExecStart {
            id: tc.id.clone(),
            name: tc.name.clone(),
            summary: arg_summary.clone(),
            detail: arg_detail,
        });
        if let Some(jtx) = json_tx {
            let _ = jtx.send(JsonStreamEvent::ToolExecutionStart {
                tool_call_id: tc.id.clone(),
                tool_name: tc.name.clone(),
                args: tc.arguments.clone(),
            });
        }

        let raw_bash_cmd = if tc.name == "bash" {
            tc.arguments
                .get("command")
                .or_else(|| tc.arguments.get("cmd"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
        } else {
            ""
        };

        enum PreCheckOutcome {
            RunTool {
                sandbox: BashSandboxMode,
                allow_escalation: bool,
            },
            Blocked(String),
        }

        let pre = if tc.name == "bash" {
            let backend = detect_sandbox_backend();
            match self.approval_gate.plan_bash(raw_bash_cmd, backend) {
                BashExecPlan::Deny(msg) => PreCheckOutcome::Blocked(msg),
                BashExecPlan::RunUnsandboxed => PreCheckOutcome::RunTool {
                    sandbox: BashSandboxMode::Off,
                    allow_escalation: false,
                },
                BashExecPlan::RunSandboxed => PreCheckOutcome::RunTool {
                    sandbox: BashSandboxMode::WorkspaceWrite,
                    allow_escalation: true,
                },
                BashExecPlan::AskBeforeRun {
                    reason,
                    suggested_prefix,
                } => {
                    let ok = self
                        .approval_gate
                        .request_approval(
                            "bash",
                            &arg_summary,
                            Some(reason),
                            suggested_prefix,
                            cancel.clone(),
                        )
                        .await;
                    if ok {
                        PreCheckOutcome::RunTool {
                            sandbox: BashSandboxMode::Off,
                            allow_escalation: false,
                        }
                    } else {
                        PreCheckOutcome::Blocked(format!(
                            "Denied by user approval policy ({}).",
                            self.approval_gate.mode().as_str()
                        ))
                    }
                }
            }
        } else if self.approval_gate.needs_non_bash_approval(&tc.name) {
            let ok = self
                .approval_gate
                .request_approval(
                    &tc.name,
                    &arg_summary,
                    Some("suggest mode requires approval".into()),
                    None,
                    cancel.clone(),
                )
                .await;
            if ok {
                PreCheckOutcome::RunTool {
                    sandbox: BashSandboxMode::Off,
                    allow_escalation: false,
                }
            } else {
                PreCheckOutcome::Blocked(format!(
                    "Denied by user approval policy ({}).",
                    self.approval_gate.mode().as_str()
                ))
            }
        } else {
            PreCheckOutcome::RunTool {
                sandbox: BashSandboxMode::Off,
                allow_escalation: false,
            }
        };

        let (tr, attached_image) = match pre {
            PreCheckOutcome::Blocked(reason) => (err_tool_result(tc, reason), None),
            PreCheckOutcome::RunTool {
                sandbox,
                allow_escalation,
            } => {
                if let Some(block_reason) = self
                    .hook_runner
                    .run_pre_tool(&self.cwd, &tc.name, &arg_summary, cancel.clone())
                    .await
                {
                    let _ = delta_tx.send(StreamDelta::Status(block_reason.clone()));
                    (err_tool_result(tc, block_reason), None)
                } else {
                    match tc.name.as_str() {
                        "read" => match run_read_tool(
                            tc,
                            &self.cwd,
                            &self.cfg,
                            &self.read_cache,
                            self.supports_vision(),
                        )
                        .await
                        {
                            Ok((text, img)) => (ok_tool_result(tc, text, None), img),
                            Err(e) => (err_tool_result(tc, e.to_string()), None),
                        },
                        "grep" => match run_grep_tool(tc, &self.cwd, &self.cfg).await {
                            Ok(text) => (ok_tool_result(tc, text, None), None),
                            Err(e) => (err_tool_result(tc, e.to_string()), None),
                        },
                        "apply_patch" => {
                            (self.run_apply_patch_tool(tc, delta_tx, cancel).await, None)
                        }
                        "ask_user" => (self.run_ask_user_tool(tc, cancel).await, None),
                        "bash" => (
                            self.run_bash_tool(
                                tc,
                                sandbox,
                                allow_escalation,
                                &arg_summary,
                                delta_tx,
                                cancel,
                            )
                            .await,
                            None,
                        ),
                        other => (err_tool_result(tc, format!("Unknown tool '{other}'")), None),
                    }
                }
            }
        };

        let (end_summary, preview) = summarize_tool_end(tc, &tr);
        let _ = delta_tx.send(StreamDelta::ToolExecEnd {
            id: tr.tool_call_id.clone(),
            name: tr.tool_name.clone(),
            is_error: tr.is_error,
            duration_ms: started.elapsed().as_millis() as u64,
            summary: end_summary,
            preview,
        });
        if let Some(jtx) = json_tx {
            let _ = jtx.send(JsonStreamEvent::ToolExecutionEnd {
                tool_call_id: tr.tool_call_id.clone(),
                tool_name: tr.tool_name.clone(),
                is_error: tr.is_error,
                result: json!({
                    "content": [{ "type": "text", "text": tr.content }],
                    "details": tr.details,
                }),
            });
        }
        ToolExecOutput {
            result: tr,
            attached_image,
        }
    }

    async fn run_apply_patch_tool(
        &mut self,
        tc: &ToolCall,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        cancel: CancellationToken,
    ) -> ToolResultData {
        let patch_text = tc
            .raw_input
            .as_deref()
            .or_else(|| tc.arguments.get("patch").and_then(|v| v.as_str()))
            .or_else(|| tc.arguments.get("input").and_then(|v| v.as_str()))
            .unwrap_or("");

        // Snapshot target files before mutation so `/undo` can restore pre-turn state cleanly.
        for rel in extract_patch_target_paths(patch_text) {
            let candidate = self.cwd.join(&rel);
            self.checkpoints.snapshot_before_edit(&candidate);
        }

        match execute_apply_patch(
            patch_text,
            &self.cwd,
            self.cfg.context.enable_fatal_syntax_check,
            &self.cfg.sandbox.allow_env_templates,
        ) {
            Ok(res) => {
                let mut cache = self.read_cache.lock().await;
                for p in &res.touched_paths {
                    cache.invalidate_path(p);
                }
                drop(cache);

                let edited_code = res.raw_touched.iter().any(|p| is_verifiable_code_path(p));
                if edited_code {
                    self.verify_state.had_code_edit = true;
                    self.verify_state.unverified_edits += 1;
                    self.verify_state.edit_seq += 1;
                }
                let (hook_notes, hooks_ran) = self
                    .hook_runner
                    .run_post_edit(&self.cwd, &res.raw_touched, cancel)
                    .await;
                if hooks_ran {
                    let mut cache = self.read_cache.lock().await;
                    for p in &res.touched_paths {
                        cache.invalidate_path(p);
                    }
                }
                let mut text = res.text;
                if !hook_notes.is_empty() {
                    for note in &hook_notes {
                        let _ = delta_tx.send(StreamDelta::Status(note.clone()));
                    }
                    text.push_str("\n\n");
                    text.push_str(&hook_notes.join("\n"));
                }
                ok_tool_result(tc, text, Some(json!({ "touched": res.raw_touched })))
            }
            Err(e) => err_tool_result(tc, e.to_string()),
        }
    }

    async fn run_ask_user_tool(
        &mut self,
        tc: &ToolCall,
        cancel: CancellationToken,
    ) -> ToolResultData {
        let questions = match parse_ask_user_args(&tc.arguments) {
            Ok(q) => q,
            Err(e) => return err_tool_result(tc, e.to_string()),
        };
        let Some(tx) = &self.question_tx else {
            return err_tool_result(
                tc,
                "`ask_user` is unavailable in non-interactive headless mode; make the best reasonable decision and state assumptions.".into(),
            );
        };
        let (rtx, rrx) = tokio::sync::oneshot::channel();
        if tx
            .send(UserQuestionRequest {
                questions,
                respond: rtx,
            })
            .is_err()
        {
            return err_tool_result(tc, "Interactive question channel closed.".into());
        }
        let response = tokio::select! {
            _ = cancel.cancelled() => None,
            res = rrx => res.ok().flatten(),
        };
        match response {
            Some(answers) => {
                let text = format_answers_for_tool_result(&answers);
                ok_tool_result(tc, text, Some(json!({ "answers": answers })))
            }
            None => err_tool_result(tc, "User cancelled the interactive question prompt.".into()),
        }
    }

    async fn run_bash_tool(
        &mut self,
        tc: &ToolCall,
        sandbox: BashSandboxMode,
        allow_escalation: bool,
        arg_summary: &str,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        cancel: CancellationToken,
    ) -> ToolResultData {
        let command = tc
            .arguments
            .get("command")
            .or_else(|| tc.arguments.get("cmd"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if command.trim().is_empty() {
            return err_tool_result(tc, "Missing required parameter 'command'".into());
        }
        let timeout_sec = tc
            .arguments
            .get("timeout")
            .and_then(|v| v.as_u64())
            .map(|t| t.clamp(1, 3600))
            .unwrap_or(self.cfg.bash_timeout_sec);
        let force_wait = tc
            .arguments
            .get("wait")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let started_edit_seq = self.verify_state.edit_seq;

        let opts = BashOptions {
            cwd: self.cwd.clone(),
            timeout_sec,
            slicer: self.cfg.output_slicer.clone(),
            log_dir: None,
            sandbox,
        };

        let first = self
            .exec_bash_once(
                command,
                opts.clone(),
                started_edit_seq,
                force_wait,
                cancel.clone(),
            )
            .await;

        let res = match first {
            BashExecOnce::Backgrounded(bg) => return self.format_bg_result(tc, bg),
            BashExecOnce::Finished(mut res) => {
                // Codex-style automatic escalation: if the OS sandbox blocked this command
                // (e.g. read-only `.git`, blocked network, outside-workspace write), offer 1-click
                // rerun outside the sandbox.
                if sandbox == BashSandboxMode::WorkspaceWrite
                    && allow_escalation
                    && looks_like_sandbox_denial(&res)
                    && self.approval_gate.has_interactive_sender()
                {
                    let backend = detect_sandbox_backend();
                    let reason = format!(
                        "sandbox ({}) blocked execution — rerun unsandboxed?",
                        backend.as_str()
                    );
                    let prefix = suggest_command_prefix(command);
                    let approved = self
                        .approval_gate
                        .request_approval("bash", arg_summary, Some(reason), prefix, cancel.clone())
                        .await;
                    if approved {
                        let _ = delta_tx.send(StreamDelta::Status(
                            "Re-running command outside sandbox...".into(),
                        ));
                        let mut unsandboxed_opts = opts;
                        unsandboxed_opts.sandbox = BashSandboxMode::Off;
                        match self
                            .exec_bash_once(
                                command,
                                unsandboxed_opts,
                                started_edit_seq,
                                force_wait,
                                cancel,
                            )
                            .await
                        {
                            BashExecOnce::Backgrounded(bg) => return self.format_bg_result(tc, bg),
                            BashExecOnce::Finished(rerun_res) => rerun_res,
                        }
                    } else {
                        if !res.output.is_empty() {
                            res.output.push('\n');
                        }
                        res.output
                            .push_str("[baekji sandbox] Rerun outside sandbox declined by user.");
                        res
                    }
                } else {
                    res
                }
            }
        };

        self.update_verify_from_bash(&res, started_edit_seq);
        ok_tool_result(
            tc,
            res.format_tool_output(),
            Some(json!({
                "exitCode": res.exit_code,
                "timedOut": res.timed_out,
                "truncated": res.truncated,
            })),
        )
    }

    async fn exec_bash_once(
        &mut self,
        command: &str,
        opts: BashOptions,
        started_edit_seq: u64,
        force_wait: bool,
        cancel: CancellationToken,
    ) -> BashExecOnce {
        if self.cfg.async_bash.enabled && !force_wait {
            match self
                .async_bash
                .run_or_detach(command, opts, started_edit_seq, cancel)
                .await
            {
                RunOrDetachOutcome::Finished(res) => BashExecOnce::Finished(res),
                RunOrDetachOutcome::Backgrounded {
                    bg_id,
                    elapsed_sec,
                    short_cmd,
                    preview,
                } => BashExecOnce::Backgrounded(BgLaunchInfo {
                    bg_id,
                    elapsed_sec,
                    short_cmd,
                    preview,
                }),
            }
        } else {
            BashExecOnce::Finished(run_lean_bash(command, &opts, cancel).await)
        }
    }

    fn format_bg_result(&mut self, tc: &ToolCall, bg: BgLaunchInfo) -> ToolResultData {
        self.telemetry.async_detaches += 1;
        let mut lines = vec![format!(
            "[bg-{} running (>{:.1}s)] $ {}",
            bg.bg_id, bg.elapsed_sec, bg.short_cmd
        )];
        if !bg.preview.is_empty() {
            lines.push(bg.preview);
        }
        lines.push(
            "[Continuing in background. Proceed with independent work or end your turn without tool calls to auto-wait and resume with its output (use `wait: true` for sequential builds instead of `sleep` polling).]"
                .to_string(),
        );
        ok_tool_result(
            tc,
            lines.join("\n"),
            Some(json!({
                "status": "backgrounded",
                "bgId": bg.bg_id,
            })),
        )
    }

    fn update_verify_from_bash(&mut self, res: &baekji_tools::BashResult, started_edit_seq: u64) {
        if !res.blocked {
            self.verify_state.last_bash_exit_code = Some(res.exit_code);
            if res.exit_code == 0
                && !res.timed_out
                && !res.aborted
                && started_edit_seq == self.verify_state.edit_seq
            {
                self.verify_state.unverified_edits = 0;
            }
        }
    }
}

async fn run_read_tool(
    tc: &ToolCall,
    cwd: &Path,
    cfg: &HarnessConfig,
    read_cache: &Arc<Mutex<ReadCache>>,
    supports_vision: bool,
) -> Result<(String, Option<AttachedToolImage>)> {
    let raw_path = tc
        .arguments
        .get("path")
        .or_else(|| tc.arguments.get("file_path"))
        .and_then(|v| v.as_str())
        .context("Missing required parameter 'path'")?;
    let offset = tc
        .arguments
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let limit = tc
        .arguments
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let hashline = tc.arguments.get("hashline").and_then(|v| v.as_bool());
    let opts = ReadOptions {
        cwd: cwd.to_path_buf(),
        enable_hashline: cfg.context.enable_hashline_read,
        enable_dedup_guard: cfg.context.enable_duplicate_read_guard,
        default_limit: 300,
        max_bytes: 50 * 1024,
        allow_env_templates: cfg.sandbox.allow_env_templates.clone(),
    };
    let mut cache = read_cache.lock().await;
    match execute_read_outcome(raw_path, offset, limit, hashline, &opts, Some(&mut cache))? {
        ReadOutcome::Text(text) => Ok((text, None)),
        ReadOutcome::Image {
            path,
            media_type,
            bytes,
        } => {
            if !supports_vision {
                return Ok((
                    format!(
                        "[Image file {path} ({media_type}, {} bytes) cannot be viewed because the active model does not support vision input. Inspect metadata via bash if needed.]",
                        bytes.len()
                    ),
                    None,
                ));
            }
            let summary = format!("Loaded image {path} ({media_type}, {} bytes)", bytes.len());
            let data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            Ok((
                summary,
                Some(AttachedToolImage {
                    path,
                    media_type,
                    data_base64,
                }),
            ))
        }
    }
}

async fn run_grep_tool(tc: &ToolCall, cwd: &Path, cfg: &HarnessConfig) -> Result<String> {
    let pattern = tc
        .arguments
        .get("pattern")
        .and_then(|v| v.as_str())
        .context("Missing required parameter 'pattern'")?
        .to_string();
    let path = tc
        .arguments
        .get("path")
        .and_then(|v| v.as_str())
        .map(String::from);
    let glob = tc
        .arguments
        .get("glob")
        .and_then(|v| v.as_str())
        .map(String::from);
    let ignore_case = tc
        .arguments
        .get("ignore_case")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = tc
        .arguments
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(80) as usize;
    execute_grep(
        &GrepParams {
            pattern,
            path,
            glob,
            ignore_case,
            limit,
        },
        cwd,
        &cfg.sandbox.allow_env_templates,
    )
}

fn ok_tool_result(tc: &ToolCall, text: String, details: Option<Value>) -> ToolResultData {
    ToolResultData {
        tool_call_id: tc.id.clone(),
        tool_name: tc.name.clone(),
        content: text,
        is_error: false,
        is_custom_grammar: tc.is_custom_grammar,
        details,
    }
}

fn err_tool_result(tc: &ToolCall, err: String) -> ToolResultData {
    ToolResultData {
        tool_call_id: tc.id.clone(),
        tool_name: tc.name.clone(),
        content: format!("Error: {err}"),
        is_error: true,
        is_custom_grammar: tc.is_custom_grammar,
        details: None,
    }
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let one_line: String = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ; ");
    let mut chars = one_line.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn summarize_tool_start(tc: &ToolCall) -> (String, Option<String>) {
    match tc.name.as_str() {
        "read" => {
            let path = tc
                .arguments
                .get("path")
                .or_else(|| tc.arguments.get("file_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let offset = tc.arguments.get("offset").and_then(|v| v.as_u64());
            let limit = tc.arguments.get("limit").and_then(|v| v.as_u64());
            let range = match (offset, limit) {
                (Some(o), Some(l)) => format!(" (L{o}..{})", o.saturating_add(l)),
                (Some(o), None) => format!(" (from L{o})"),
                (None, Some(l)) => format!(" ({l} lines)"),
                (None, None) => String::new(),
            };
            (format!("{path}{range}"), None)
        }
        "grep" => {
            let pat = tc
                .arguments
                .get("pattern")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let path = tc
                .arguments
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or(".");
            (
                format!("/{}/ in {path}", truncate_single_line(pat, 48)),
                None,
            )
        }
        "bash" => {
            let cmd = tc
                .arguments
                .get("command")
                .or_else(|| tc.arguments.get("cmd"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            (format!("$ {}", truncate_single_line(cmd, 88)), None)
        }
        "apply_patch" => {
            let patch_text = tc
                .raw_input
                .as_deref()
                .or_else(|| tc.arguments.get("patch").and_then(|v| v.as_str()))
                .or_else(|| tc.arguments.get("input").and_then(|v| v.as_str()))
                .unwrap_or("");
            let files: Vec<&str> = patch_text
                .lines()
                .filter_map(|l| {
                    l.strip_prefix("*** Update File: ")
                        .or_else(|| l.strip_prefix("*** Add File: "))
                        .or_else(|| l.strip_prefix("*** Delete File: "))
                })
                .map(str::trim)
                .collect();
            let summary = if files.is_empty() {
                "patch".to_string()
            } else {
                files.join(", ")
            };
            (summary, Some(patch_text.to_string()))
        }
        _ => (truncate_single_line(&tc.arguments.to_string(), 72), None),
    }
}

fn summarize_tool_end(tc: &ToolCall, tr: &ToolResultData) -> (String, Vec<String>) {
    if tr.is_error {
        let first = tr
            .content
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("error");
        let lines: Vec<String> = tr
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(40)
            .map(|l| truncate_single_line(l, 120))
            .collect();
        return (truncate_single_line(first, 96), lines);
    }
    match tc.name.as_str() {
        "read" => {
            if tr.content.starts_with("Loaded image ") {
                return (truncate_single_line(&tr.content, 96), Vec::new());
            }
            let lines = tr.content.lines().count();
            let bytes = tr.content.len();
            let preview: Vec<String> = tr
                .content
                .lines()
                .take(40)
                .map(|l| truncate_single_line(l, 120))
                .collect();
            (format!("{lines} lines ({bytes} B)"), preview)
        }
        "grep" => {
            let matches = tr
                .content
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('['))
                .count();
            let preview: Vec<String> = tr
                .content
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(40)
                .map(|l| truncate_single_line(l, 120))
                .collect();
            (format!("{matches} matches"), preview)
        }
        "apply_patch" => {
            let touched = tr
                .details
                .as_ref()
                .and_then(|d| d.get("touched"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "applied".to_string());
            let patch_text = tc
                .raw_input
                .as_deref()
                .or_else(|| tc.arguments.get("patch").and_then(|v| v.as_str()))
                .or_else(|| tc.arguments.get("input").and_then(|v| v.as_str()))
                .unwrap_or("");
            let preview = patch_text
                .lines()
                .take(80)
                .map(ToString::to_string)
                .collect();
            (format!("patched {touched}"), preview)
        }
        "bash" => {
            if let Some(bg_id) = tr
                .details
                .as_ref()
                .and_then(|d| d.get("bgId"))
                .and_then(|v| v.as_u64())
            {
                return (format!("detached -> bg-{bg_id}"), Vec::new());
            }
            let exit = tr
                .details
                .as_ref()
                .and_then(|d| d.get("exitCode"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let lines: Vec<String> = tr
                .content
                .lines()
                .filter(|l| !l.trim().is_empty())
                .take(40)
                .map(|l| truncate_single_line(l, 120))
                .collect();
            (format!("exit={exit}"), lines)
        }
        _ => {
            let first = tr.content.lines().next().unwrap_or("ok");
            (truncate_single_line(first, 80), Vec::new())
        }
    }
}
