use crate::approval::{ApprovalGate, ApprovalRequest, PermissionRules};
use crate::async_bash::{AsyncBashManager, CompletedBgJob};
use crate::checkpoint::CheckpointStack;
use crate::compaction::{
    cap_wire_tool_images, estimate_messages_tokens, plan_compaction, strip_images_for_text_only,
};
use crate::hooks::HookRunner;
use crate::prompt::{
    InstructionReport, build_system_prompt_with_context, default_user_instruction_candidates,
};
use crate::question::{UserQuestionRequest, ask_user_tool_definition};
use crate::skills::SkillIndex;
use anyhow::{Context, Result};
use baekji_protocol::{
    ApprovalMode, CacheMeter, ContentBlock, EvalStreamEvent, EvalVerdict, HarnessConfig,
    JsonStreamEvent, Message, ModelRef, SessionTree, StopReason, StreamDelta, ThinkingLevel,
    TokenUsage, ToolDef,
};
use baekji_providers::{
    DelegatedEvaluator, NativeProvider, NativeProviderEvaluator, ProviderError, ResolvedRoute,
    SubscriptionRouter, TurnRequest,
};
use baekji_tools::{
    MAX_IMAGE_BYTES, ReadCache, RepoMapCache, apply_landlock_if_enabled, assert_readable_target,
    sniff_image_mime, unified_tool_definitions,
};
use base64::Engine as _;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Default)]
pub struct VerifyState {
    pub had_code_edit: bool,
    pub unverified_edits: usize,
    pub edit_seq: u64,
    pub last_bash_exit_code: Option<i32>,
}

impl VerifyState {
    pub fn format_badge(&self) -> String {
        if !self.had_code_edit {
            "verify: --".to_string()
        } else if self.unverified_edits > 0 {
            format!("verify: pending ({})", self.unverified_edits)
        } else if let Some(rc) = self.last_bash_exit_code
            && rc != 0
        {
            format!("verify: exit={rc}")
        } else {
            "verify: ok".to_string()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct KernelTelemetry {
    pub steps: usize,
    pub async_detaches: usize,
    pub async_auto_pushes: usize,
    pub async_barrier_joins: usize,
    pub shadow_launches: usize,
    pub shadow_coalesce_hits: usize,
    pub quota_fallbacks: usize,
}

#[derive(Debug, Clone)]
pub struct KernelRunReport {
    pub final_text: String,
    pub stop_reason: StopReason,
    pub step_limit_reached: Option<usize>,
    pub usage: TokenUsage,
    pub active_model: ModelRef,
    pub telemetry: KernelTelemetry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumedSessionInfo {
    pub message_count: usize,
    pub restored_model: Option<ModelRef>,
    pub model_restore_warning: Option<String>,
}

pub struct AgentKernel {
    pub(crate) cwd: PathBuf,
    pub(crate) cfg: HarnessConfig,
    router: Arc<SubscriptionRouter>,
    route: ResolvedRoute,
    active_model: ModelRef,
    provider: Arc<dyn NativeProvider>,
    session: SessionTree,
    system_prompt: String,
    instruction_report: InstructionReport,
    tools: Vec<ToolDef>,
    pub(crate) read_cache: Arc<Mutex<ReadCache>>,
    repo_map_cache: RepoMapCache,
    cache_meter: CacheMeter,
    pub(crate) verify_state: VerifyState,
    pub(crate) async_bash: AsyncBashManager,
    pub(crate) approval_gate: ApprovalGate,
    pub(crate) question_tx: Option<mpsc::UnboundedSender<UserQuestionRequest>>,
    pub(crate) checkpoints: CheckpointStack,
    pub(crate) hook_runner: HookRunner,
    skills: SkillIndex,
    pub(crate) telemetry: KernelTelemetry,
    max_steps: Option<usize>,
    provider_configured: bool,
    supports_vision: bool,
    context_budget_tokens: u64,
    last_api_context_tokens: u64,
    last_api_msg_count: usize,
}

impl AgentKernel {
    pub fn new(
        cwd: impl Into<PathBuf>,
        cfg: HarnessConfig,
        router: Arc<SubscriptionRouter>,
        route: ResolvedRoute,
        session_path: impl AsRef<Path>,
    ) -> Result<Self> {
        let cwd = cwd.into();
        let _ = apply_landlock_if_enabled(cfg.sandbox.enable_landlock, &cwd);
        let active_model = route.active_model.clone();
        let provider = router.build_native_provider(&active_model)?;
        let session = if session_path.as_ref().exists() {
            SessionTree::load(session_path)?
        } else {
            SessionTree::create(
                session_path,
                &cwd.to_string_lossy(),
                &active_model.display_with_thinking(),
            )?
        };
        Self::with_provider(cwd, cfg, router, route, active_model, provider, session)
    }

    /// Zero-config tolerant constructor for interactive TUI: if the preferred model's provider
    /// has no credentials yet, tries any connected fallback model or boots in unconfigured
    /// onboarding mode so the user can run `/connect` right inside the TUI.
    pub fn new_interactive(
        cwd: impl Into<PathBuf>,
        cfg: HarnessConfig,
        router: Arc<SubscriptionRouter>,
        route: ResolvedRoute,
        session_path: impl AsRef<Path>,
    ) -> Result<Self> {
        let cwd = cwd.into();
        let _ = apply_landlock_if_enabled(cfg.sandbox.enable_landlock, &cwd);
        let mut active_model = route.active_model.clone();
        let (provider, configured) = if router.is_provider_connected(&active_model.provider)
            && let Ok(p) = router.build_native_provider(&active_model)
        {
            (p, true)
        } else {
            let mut found = None;
            for cand in &route.fallback_chain {
                if router.is_provider_connected(&cand.provider)
                    && let Ok(p) = router.build_native_provider(cand)
                {
                    active_model = cand.clone();
                    found = Some(p);
                    break;
                }
            }
            match found {
                Some(p) => (p, true),
                None => router.build_native_provider_or_unconfigured(&active_model),
            }
        };
        let session = if session_path.as_ref().exists() {
            SessionTree::load(session_path)?
        } else {
            SessionTree::create(
                session_path,
                &cwd.to_string_lossy(),
                &active_model.display_with_thinking(),
            )?
        };
        let mut k = Self::with_provider(cwd, cfg, router, route, active_model, provider, session)?;
        k.provider_configured = configured;
        Ok(k)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_provider(
        cwd: PathBuf,
        cfg: HarnessConfig,
        router: Arc<SubscriptionRouter>,
        route: ResolvedRoute,
        active_model: ModelRef,
        provider: Arc<dyn NativeProvider>,
        session: SessionTree,
    ) -> Result<Self> {
        let mut repo_map_cache = RepoMapCache::default();
        let skills = SkillIndex::discover(&cwd);
        let user_candidates = default_user_instruction_candidates();
        let (system_prompt, instruction_report) = build_system_prompt_with_context(
            &cwd,
            &active_model,
            &cfg,
            &mut repo_map_cache,
            Some(&skills),
            &user_candidates,
        );
        let async_floor = if cfg.async_bash.enabled {
            Some(cfg.async_bash.detach_floor_ms)
        } else {
            None
        };
        let tools = unified_tool_definitions(cfg.bash_timeout_sec, async_floor);
        let async_bash = AsyncBashManager::new(cfg.async_bash.detach_floor_ms);
        let approval_gate = ApprovalGate::new(cfg.sandbox.approval_mode).with_workspace_rules(&cwd);
        let hook_runner = HookRunner::new(cfg.hooks.clone());

        let supports_vision =
            infer_model_supports_vision(&active_model.provider, &active_model.model_id);

        Ok(Self {
            cwd,
            cfg,
            router,
            route,
            active_model,
            provider,
            session,
            system_prompt,
            instruction_report,
            tools,
            read_cache: Arc::new(Mutex::new(ReadCache::default())),
            repo_map_cache,
            cache_meter: CacheMeter::default(),
            verify_state: VerifyState::default(),
            async_bash,
            approval_gate,
            question_tx: None,
            checkpoints: CheckpointStack::default(),
            hook_runner,
            skills,
            telemetry: KernelTelemetry::default(),
            max_steps: None,
            provider_configured: true,
            supports_vision,
            context_budget_tokens: 180_000,
            last_api_context_tokens: 0,
            last_api_msg_count: 0,
        })
    }

    /// Configures an optional per-prompt step ceiling (`None` or `Some(0)` = unlimited).
    pub fn set_max_steps(&mut self, max_steps: Option<usize>) {
        self.max_steps = max_steps.filter(|&n| n > 0);
    }

    pub fn max_steps(&self) -> Option<usize> {
        self.max_steps
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn active_model(&self) -> &ModelRef {
        &self.active_model
    }

    pub fn instruction_report(&self) -> &InstructionReport {
        &self.instruction_report
    }

    pub fn system_prompt_bytes(&self) -> usize {
        self.system_prompt.len()
    }

    fn rebuild_system_prompt(&mut self) {
        let user_candidates = default_user_instruction_candidates();
        let (prompt, report) = build_system_prompt_with_context(
            &self.cwd,
            &self.active_model,
            &self.cfg,
            &mut self.repo_map_cache,
            Some(&self.skills),
            &user_candidates,
        );
        self.system_prompt = prompt;
        self.instruction_report = report;
    }

    pub fn available_models(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_unique = |s: &str| {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
                out.push(trimmed.to_string());
            }
        };
        let active = self.active_model.display_with_thinking();
        push_unique(&active);
        if let Ok(entry) = self.router.profiles_config().get(&self.route.profile_name) {
            push_unique(&entry.worker_default);
            push_unique(&entry.frontier_default);
            for f in &entry.fallback_chain {
                push_unique(f);
            }
        }
        out
    }

    pub fn route(&self) -> &ResolvedRoute {
        &self.route
    }

    pub fn cache_meter(&self) -> &CacheMeter {
        &self.cache_meter
    }

    pub fn verify_state(&self) -> &VerifyState {
        &self.verify_state
    }

    pub fn session(&self) -> &SessionTree {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut SessionTree {
        &mut self.session
    }

    pub fn skills(&self) -> &SkillIndex {
        &self.skills
    }

    pub fn telemetry(&self) -> KernelTelemetry {
        self.telemetry.clone()
    }

    pub fn config(&self) -> &HarnessConfig {
        &self.cfg
    }

    pub fn provider_registry(&self) -> &baekji_providers::ProviderRegistry {
        self.router.registry()
    }

    pub fn approval_mode(&self) -> ApprovalMode {
        self.approval_gate.mode()
    }

    pub fn set_approval_mode(&mut self, mode: ApprovalMode) {
        self.approval_gate.set_mode(mode);
    }

    pub fn set_approval_sender(&mut self, tx: Option<mpsc::UnboundedSender<ApprovalRequest>>) {
        self.approval_gate.set_sender(tx);
    }

    /// Enables the interactive `ask_user` tool for TUI sessions only.
    /// Headless `-p` / benchmark runs never call this, preserving the pure 4-tool `<1k` contract.
    pub fn enable_interactive_ask_user(&mut self, tx: mpsc::UnboundedSender<UserQuestionRequest>) {
        self.question_tx = Some(tx);
        if !self.tools.iter().any(|t| t.name == "ask_user") {
            self.tools.push(ask_user_tool_definition());
            self.system_prompt.push_str(
                "\n- Call `ask_user` ONLY when genuine requirement ambiguity or a design decision needs user choice (put the recommended option first; never call it for routine updates or facts you can inspect in the repo).",
            );
        }
    }

    pub fn set_question_sender(&mut self, tx: Option<mpsc::UnboundedSender<UserQuestionRequest>>) {
        self.question_tx = tx;
    }

    pub fn permission_rules(&self) -> &PermissionRules {
        self.approval_gate.rules()
    }

    pub fn add_permission_rule(
        &mut self,
        kind: &str,
        pattern: &str,
        local: bool,
    ) -> Result<(bool, PathBuf)> {
        self.approval_gate.add_rule(&self.cwd, kind, pattern, local)
    }

    pub fn remove_permission_rule(
        &mut self,
        pattern: &str,
        local: bool,
    ) -> Result<(bool, PathBuf)> {
        self.approval_gate.remove_rule(&self.cwd, pattern, local)
    }

    pub fn reset_permission_rules(&mut self, local: bool) -> Result<PathBuf> {
        self.approval_gate.reset_rules(&self.cwd, local)
    }

    pub fn checkpoint_count(&self) -> usize {
        self.checkpoints.len()
    }

    pub async fn undo_last_turn(&mut self) -> Result<Option<(String, Vec<String>)>> {
        let res = self.checkpoints.undo_last(&self.cwd)?;
        if res.is_some() {
            self.read_cache.lock().await.clear();
        }
        Ok(res)
    }

    /// Rewinds the active session branch to right before the last user turn AND reverts
    /// the last file-mutating checkpoint (if any), returning `(user_prompt, reverted_files)`.
    pub async fn rewind_last_turn(&mut self) -> Result<Option<(String, Vec<String>)>> {
        let Some(prompt_text) = self.session.rewind_last_user_turn() else {
            return Ok(None);
        };
        let reverted = self
            .checkpoints
            .undo_last(&self.cwd)?
            .map(|(_, files)| files)
            .unwrap_or_default();
        if !reverted.is_empty() {
            self.read_cache.lock().await.clear();
        }
        self.last_api_context_tokens = 0;
        self.last_api_msg_count = 0;
        Ok(Some((prompt_text, reverted)))
    }

    pub fn is_provider_configured(&self) -> bool {
        self.provider_configured
    }

    pub fn set_thinking_level(&mut self, level: Option<ThinkingLevel>) {
        if self.active_model.thinking != level {
            self.active_model.thinking = level;
            let _ = self
                .session
                .append_model_change(self.active_model.display_with_thinking());
        }
    }

    pub fn set_context_budget(&mut self, tokens: u64) {
        if tokens >= 8_000 {
            self.context_budget_tokens = tokens;
        }
    }

    pub fn set_supports_vision(&mut self, supports: bool) {
        self.supports_vision = supports;
    }

    pub fn supports_vision(&self) -> bool {
        self.supports_vision
    }

    fn project_wire_messages(&self, raw_messages: &[Message]) -> Vec<Message> {
        if self.supports_vision {
            cap_wire_tool_images(raw_messages)
        } else {
            strip_images_for_text_only(raw_messages)
        }
    }

    fn estimate_active_context_tokens(&self, active_msgs: &[Message]) -> usize {
        if self.last_api_context_tokens > 0 && active_msgs.len() >= self.last_api_msg_count {
            let delta = estimate_messages_tokens(&active_msgs[self.last_api_msg_count..]);
            (self.last_api_context_tokens as usize).saturating_add(delta)
        } else {
            let projected = self.project_wire_messages(active_msgs);
            estimate_messages_tokens(&projected)
        }
    }

    pub fn estimated_context_tokens(&self) -> u64 {
        let active_msgs = self.session.active_messages();
        self.estimate_active_context_tokens(&active_msgs) as u64
    }

    pub fn context_budget_tokens(&self) -> u64 {
        self.context_budget_tokens
    }

    /// Effective token ceiling at which proactive auto-compaction triggers
    /// (`min(budget - reserve_tokens, budget * 90%, auto_compact_cap_tokens)`).
    pub fn effective_context_limit_tokens(&self) -> u64 {
        effective_compaction_threshold(
            self.context_budget_tokens,
            self.cfg.context.reserve_tokens,
            self.cfg.context.auto_compact_cap_tokens,
        ) as u64
    }

    /// Returns `true` when `context.auto_compact_cap_tokens` actively caps this model's
    /// natural compaction window (e.g. a 1M model capped at 240k).
    pub fn is_context_capped(&self) -> bool {
        let cap = self.cfg.context.auto_compact_cap_tokens;
        if cap == 0 {
            return false;
        }
        let uncapped = effective_compaction_threshold(
            self.context_budget_tokens,
            self.cfg.context.reserve_tokens,
            0,
        );
        cap < uncapped
    }

    /// Display denominator `(limit_tokens, is_capped)` for UI badges:
    /// shows the active `auto_compact_cap_tokens` when capping a larger model window,
    /// otherwise shows the model's full `context_budget_tokens`.
    pub fn display_context_limit_tokens(&self) -> (u64, bool) {
        if self.is_context_capped() {
            (self.effective_context_limit_tokens(), true)
        } else {
            (self.context_budget_tokens, false)
        }
    }

    pub async fn load_session(&mut self, path: &Path) -> Result<ResumedSessionInfo> {
        let loaded = SessionTree::load(path)?;
        let msg_count = loaded.active_messages().len();
        let saved_spec = loaded.active_model_spec();

        self.async_bash.kill_all().await;
        self.read_cache.lock().await.clear();
        self.cache_meter.reset();
        self.last_api_context_tokens = 0;
        self.last_api_msg_count = 0;
        self.verify_state = VerifyState::default();
        self.telemetry = KernelTelemetry::default();
        self.checkpoints = CheckpointStack::default();
        self.approval_gate.clear_session_approvals();

        let mut restored_model = None;
        let mut model_restore_warning = None;
        if let Some(spec) = saved_spec {
            match ModelRef::parse(&spec) {
                Ok(target) => {
                    if target == self.active_model {
                        restored_model = Some(target);
                    } else if target.provider == self.active_model.provider
                        && target.model_id == self.active_model.model_id
                    {
                        self.active_model.thinking = target.thinking;
                        restored_model = Some(self.active_model.clone());
                    } else {
                        match self.router.build_native_provider(&target) {
                            Ok(next_provider) => {
                                self.provider.close().await;
                                self.provider = next_provider;
                                self.active_model = target.clone();
                                self.provider_configured = true;
                                self.supports_vision = infer_model_supports_vision(
                                    &self.active_model.provider,
                                    &self.active_model.model_id,
                                );
                                self.rebuild_system_prompt();
                                restored_model = Some(target);
                            }
                            Err(e) => {
                                model_restore_warning = Some(format!(
                                    "session used '{}', kept '{}' ({e})",
                                    target.display_with_thinking(),
                                    self.active_model.display_with_thinking()
                                ));
                            }
                        }
                    }
                }
                Err(e) => {
                    model_restore_warning = Some(format!(
                        "invalid saved model '{spec}', kept '{}' ({e})",
                        self.active_model.display_with_thinking()
                    ));
                }
            }
        }

        self.session = loaded;
        Ok(ResumedSessionInfo {
            message_count: msg_count,
            restored_model,
            model_restore_warning,
        })
    }

    /// Starts a fresh session at `next_session_path` (leaving the previous `.jsonl` intact for
    /// `/resume`), clearing all session-scoped runtime state while preserving the active model,
    /// context budget, approval mode, persisted permission rules, and hooks.
    pub async fn reset_session(&mut self, next_session_path: impl AsRef<Path>) -> Result<String> {
        let next_session = SessionTree::create(
            next_session_path,
            &self.cwd.to_string_lossy(),
            &self.active_model.display_with_thinking(),
        )?;
        self.provider.close().await;
        self.async_bash.kill_all().await;
        self.session = next_session;
        self.read_cache.lock().await.clear();
        self.cache_meter.reset();
        self.last_api_context_tokens = 0;
        self.last_api_msg_count = 0;
        self.verify_state = VerifyState::default();
        self.telemetry = KernelTelemetry::default();
        self.checkpoints = CheckpointStack::default();
        self.approval_gate.clear_session_approvals();
        self.repo_map_cache = RepoMapCache::default();
        self.skills = SkillIndex::discover(&self.cwd);
        self.rebuild_system_prompt();
        Ok(self.session.session_id())
    }

    pub async fn switch_model(&mut self, spec: &str) -> Result<()> {
        let next = ModelRef::parse(spec)?;
        let next_provider = self.router.build_native_provider(&next)?;
        self.provider.close().await;
        self.provider = next_provider;
        self.active_model = next;
        self.provider_configured = true;
        self.supports_vision =
            infer_model_supports_vision(&self.active_model.provider, &self.active_model.model_id);
        self.rebuild_system_prompt();
        let _ = self
            .session
            .append_model_change(self.active_model.display_with_thinking());
        Ok(())
    }

    pub async fn compact_now(&mut self, keep_recent: usize) -> Result<usize> {
        let msgs = self.session.active_messages();
        let plan = plan_compaction(&msgs, keep_recent);
        if plan.dropped_count == 0 {
            return Ok(0);
        }
        self.session.append_compaction_with_kept(
            plan.summary,
            plan.dropped_count,
            plan.preserved_users,
            plan.kept_messages,
        )?;
        self.read_cache.lock().await.clear();
        self.last_api_context_tokens = 0;
        self.last_api_msg_count = 0;
        self.cache_meter.last_context_tokens =
            estimate_messages_tokens(&self.session.active_messages()) as u64;
        Ok(plan.dropped_count)
    }

    /// Runs a read-only diff review via the active native provider.
    pub async fn review_diff(
        &self,
        spec_summary: &str,
        event_tx: mpsc::UnboundedSender<EvalStreamEvent>,
        cancel: CancellationToken,
    ) -> Result<EvalVerdict> {
        let diff_out = Command::new("git")
            .args(["-C", &self.cwd.to_string_lossy(), "diff", "HEAD"])
            .output()
            .context("failed to run git diff HEAD")?;
        let git_diff = String::from_utf8_lossy(&diff_out.stdout).to_string();
        if git_diff.trim().is_empty() {
            anyhow::bail!("working tree diff is clean — nothing to review");
        }
        let verify_summary = format!(
            "{} | cache={}",
            self.verify_state.format_badge(),
            self.cache_meter.format_badge()
        );
        let native_eval =
            NativeProviderEvaluator::new(self.provider.clone(), self.active_model.clone());
        let verdict = native_eval
            .evaluate_diff(
                &self.cwd,
                spec_summary,
                &git_diff,
                &verify_summary,
                event_tx,
                cancel,
            )
            .await?;
        Ok(verdict)
    }

    pub async fn shutdown(&mut self) {
        self.checkpoints.commit_turn();
        self.async_bash.kill_all().await;
        self.provider.close().await;
    }

    /// Executes one full user prompt through the multi-turn agent loop until completion,
    /// handling parallel tool execution, zero-poll async bash pushes + end barrier,
    /// Shadow Verification prefetch/coalesce, and terminal 429 quota fallback.
    pub async fn run_prompt(
        &mut self,
        user_input: &str,
        delta_tx: mpsc::UnboundedSender<StreamDelta>,
        json_tx: Option<mpsc::UnboundedSender<JsonStreamEvent>>,
        cancel: CancellationToken,
    ) -> Result<KernelRunReport> {
        let expanded_skill = self.maybe_expand_skill_command(user_input)?;
        let (expanded_input, attached_paths) = self.maybe_expand_at_mentions(&expanded_skill);
        let (image_blocks, _image_names) = extract_attached_images(
            &self.cwd,
            &expanded_skill,
            &self.cfg.sandbox.allow_env_templates,
        );
        if !attached_paths.is_empty() {
            let _ = delta_tx.send(StreamDelta::Status(format!(
                "Attached {} file(s): {}",
                attached_paths.len(),
                attached_paths.join(", ")
            )));
        }
        self.checkpoints.begin_turn(user_input);
        let user_msg = if image_blocks.is_empty() {
            Message::user(expanded_input)
        } else {
            let mut blocks = vec![ContentBlock::text(expanded_input)];
            blocks.extend(image_blocks);
            Message::user_with_blocks(blocks)
        };
        self.session.append_message(user_msg)?;

        let mut run_usage = TokenUsage::default();
        let mut final_text = String::new();
        let mut last_stop = StopReason::Stop;

        if let Some(ref jtx) = json_tx {
            let _ = jtx.send(JsonStreamEvent::Session {
                id: self.session.session_id(),
                cwd: self.cwd.to_string_lossy().to_string(),
                model: self.active_model.model_id.clone(),
                provider: self.active_model.provider.clone(),
            });
        }

        let nudge_step = self
            .max_steps
            .filter(|&limit| limit >= 10)
            .map(|limit| (limit * 85) / 100);
        let mut convergence_nudged = false;
        let mut step_limit_reached = None;

        for step_idx in 0usize.. {
            if let Some(limit) = self.max_steps
                && step_idx >= limit
            {
                if last_stop == StopReason::ToolUse {
                    step_limit_reached = Some(limit);
                }
                break;
            }
            if cancel.is_cancelled() {
                last_stop = StopReason::Aborted;
                break;
            }

            // Drain any background bash completions that finished during prior turns (0 poll turns).
            self.ingest_completed_bg_jobs(&delta_tx, json_tx.as_ref())
                .await?;

            // One-shot convergence nudge at 85% of an explicitly configured `max_steps` budget.
            if !convergence_nudged
                && let (Some(limit), Some(threshold_step)) = (self.max_steps, nudge_step)
                && step_idx >= threshold_step
            {
                convergence_nudged = true;
                let remaining = limit.saturating_sub(step_idx);
                let nudge = format!(
                    "[step budget notice] You have used {step_idx}/{limit} steps ({remaining} steps remaining). Stop broad exploration now, apply your minimal fix, verify end-to-end, and conclude."
                );
                let _ = delta_tx.send(StreamDelta::Status(nudge.clone()));
                self.session
                    .append_message(Message::custom("step_budget_nudge", nudge))?;
            }

            // Proactive compaction guard when history exceeds effective safety window
            // (`min(budget - reserve_tokens, budget * 90%)`, matching Codex effective-window practice).
            // Prefer actual last-turn API prompt tokens + delta of newly appended messages over
            // coarse full-history `chars / 4` estimation to prevent premature compaction.
            let active_msgs = self.session.active_messages();
            let compact_threshold = self.effective_context_limit_tokens() as usize;
            if compact_threshold > 0
                && self.estimate_active_context_tokens(&active_msgs) > compact_threshold
                && let Ok(dropped) = self.compact_now(24).await
                && dropped > 0
            {
                let limit_k = compact_threshold / 1000;
                let suffix = if self.is_context_capped() {
                    format!("{limit_k}k cap")
                } else {
                    format!("{limit_k}k")
                };
                let _ = delta_tx.send(StreamDelta::Status(format!(
                    "Auto-compacted {dropped} earlier messages ({suffix})"
                )));
            }

            let raw_messages = self.session.active_messages();
            let sent_msg_count = raw_messages.len();
            let req_messages = self.project_wire_messages(&raw_messages);
            let req = TurnRequest {
                session_id: self.session.session_id(),
                model_id: self.active_model.model_id.clone(),
                system_prompt: self.system_prompt.clone(),
                messages: req_messages,
                tools: self.tools.clone(),
                thinking: self.active_model.thinking,
                max_tokens: None,
                transport: self.cfg.transport,
            };

            if let Some(ref jtx) = json_tx {
                let _ = jtx.send(JsonStreamEvent::assistant_message_start());
            }

            let turn = match self
                .stream_with_quota_fallback(&req, &delta_tx, json_tx.as_ref(), cancel.clone())
                .await
            {
                Ok(t) => t,
                Err(ProviderError::Cancelled) => {
                    last_stop = StopReason::Aborted;
                    break;
                }
                Err(e) => {
                    if let Some(ref jtx) = json_tx {
                        let _ = jtx.send(JsonStreamEvent::assistant_message_end(
                            &[],
                            &TokenUsage::default(),
                            StopReason::Error,
                            Some(&e.to_string()),
                        ));
                    }
                    return Err(e.into());
                }
            };

            self.telemetry.steps += 1;
            self.cache_meter
                .record_with_model(&self.active_model.canonical_key(), &turn.usage);
            let api_prompt_tokens = turn.usage.total_prompt();
            if api_prompt_tokens > 0 {
                self.last_api_context_tokens = api_prompt_tokens;
                self.last_api_msg_count = sent_msg_count;
            }
            run_usage.add_assign(&turn.usage);
            last_stop = turn.stop_reason;

            if let Some(ref jtx) = json_tx {
                let _ = jtx.send(JsonStreamEvent::assistant_message_end(
                    &turn.message.content,
                    &turn.usage,
                    turn.stop_reason,
                    turn.error_message.as_deref(),
                ));
            }

            let tool_calls = turn.message.tool_calls();
            let text_piece = turn.message.plain_text();
            if !text_piece.is_empty() {
                final_text = text_piece;
            }
            self.session.append_message(turn.message)?;

            if tool_calls.is_empty() {
                // Kernel-owned end barrier: never exit with detached background jobs still running!
                if self.cfg.async_bash.enabled && self.async_bash.active_count().await > 0 {
                    let _ = delta_tx.send(StreamDelta::Status(
                        "Waiting for active background bash job(s) before concluding...".into(),
                    ));
                    let joined = self.async_bash.join_all_pending().await;
                    if !joined.is_empty() {
                        self.telemetry.async_barrier_joins += joined.len();
                        let _ = self
                            .record_bg_completions(
                                &joined,
                                "kernel_end_barrier",
                                &delta_tx,
                                json_tx.as_ref(),
                            )
                            .await?;
                        // Always return 1 turn to the model after joining background job(s) so it
                        // can inspect exit=0 build/training output and run follow-up steps or conclude.
                        continue;
                    }
                }
                break;
            }

            // Execute tool calls: batch pure read-only (`read`/`grep`) calls concurrently via `join_all`,
            // while running mutating (`apply_patch`/`bash`) calls sequentially for deterministic ordering.
            // Always append all `Role::ToolResult` messages for the turn first, then inject any
            // `read`-loaded image blocks in a single `Role::Custom` message immediately after.
            let all_readonly = tool_calls
                .iter()
                .all(|tc| tc.name == "read" || tc.name == "grep");

            let mut pending_images = Vec::new();
            if all_readonly && tool_calls.len() > 1 {
                let outputs = self
                    .execute_readonly_batch(&tool_calls, &delta_tx, json_tx.as_ref())
                    .await;
                for out in outputs {
                    if let Some(img) = out.attached_image {
                        pending_images.push(img);
                    }
                    self.session
                        .append_message(Message::tool_result(out.result))?;
                }
            } else {
                for tc in &tool_calls {
                    if cancel.is_cancelled() {
                        last_stop = StopReason::Aborted;
                        break;
                    }
                    let out = self
                        .execute_single_tool(tc, &delta_tx, json_tx.as_ref(), cancel.clone())
                        .await;
                    if let Some(img) = out.attached_image {
                        pending_images.push(img);
                    }
                    self.session
                        .append_message(Message::tool_result(out.result))?;
                }
            }

            if !pending_images.is_empty() {
                let mut blocks = Vec::with_capacity(pending_images.len() * 2);
                for img in pending_images {
                    blocks.push(ContentBlock::text(format!(
                        "[Image loaded by read: {} ({})]",
                        img.path, img.media_type
                    )));
                    blocks.push(ContentBlock::image(img.media_type, img.data_base64));
                }
                self.session
                    .append_message(Message::custom_with_blocks("tool_image", blocks))?;
            }
        }

        self.checkpoints.commit_turn();

        if let Some(ref jtx) = json_tx {
            let _ = jtx.send(JsonStreamEvent::AgentEnd {
                steps: self.telemetry.steps,
                stop_reason: last_stop,
                usage: run_usage.clone(),
                shadow_launches: 0,
                shadow_coalesce_hits: 0,
            });
        }

        Ok(KernelRunReport {
            final_text,
            stop_reason: last_stop,
            step_limit_reached,
            usage: run_usage,
            active_model: self.active_model.clone(),
            telemetry: self.telemetry(),
        })
    }

    async fn stream_with_quota_fallback(
        &mut self,
        req: &TurnRequest,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        json_tx: Option<&mpsc::UnboundedSender<JsonStreamEvent>>,
        cancel: CancellationToken,
    ) -> Result<baekji_protocol::AssistantTurn, ProviderError> {
        const MAX_RATE_LIMIT_RETRIES: u32 = 4;
        let mut effective_req = req.clone();
        let mut rate_limit_retries: u32 = 0;
        loop {
            let (inner_tx, mut inner_rx) = mpsc::unbounded_channel();
            let fwd_delta = delta_tx.clone();
            let fwd_json = json_tx.cloned();
            let forwarder = tokio::spawn(async move {
                while let Some(d) = inner_rx.recv().await {
                    if let Some(ref jtx) = fwd_json {
                        let (kind, text) = match &d {
                            StreamDelta::TextDelta(t) => ("text", t.clone()),
                            StreamDelta::ThinkingDelta(t) => ("thinking", t.clone()),
                            StreamDelta::ToolCallDelta { args_delta, .. } => {
                                ("tool_delta", args_delta.clone())
                            }
                            _ => ("status", String::new()),
                        };
                        if !text.is_empty() {
                            let _ = jtx.send(JsonStreamEvent::MessageUpdate {
                                delta: text,
                                kind: kind.to_string(),
                            });
                        }
                    }
                    let _ = fwd_delta.send(d);
                }
            });

            let res = self
                .provider
                .stream_turn(&effective_req, inner_tx, cancel.clone())
                .await;
            let _ = forwarder.await;

            match res {
                Ok(turn) => return Ok(turn),
                Err(e) if e.is_terminal_quota() => {
                    if let Some(next_model) = self.next_fallback_model() {
                        let _ = delta_tx.send(StreamDelta::Status(format!(
                            "Quota exhausted on {}; falling back to {}",
                            self.active_model.canonical_key(),
                            next_model.display_with_thinking()
                        )));
                        if let Ok(next_prov) = self.router.build_native_provider(&next_model) {
                            self.provider.close().await;
                            self.provider = next_prov;
                            self.active_model = next_model.clone();
                            self.supports_vision = infer_model_supports_vision(
                                &self.active_model.provider,
                                &self.active_model.model_id,
                            );
                            self.telemetry.quota_fallbacks += 1;
                            effective_req.model_id = next_model.model_id;
                            effective_req.thinking = next_model.thinking;
                            if !self.supports_vision {
                                effective_req.messages =
                                    strip_images_for_text_only(&effective_req.messages);
                            }
                            continue;
                        }
                    }
                    return Err(e);
                }
                Err(ProviderError::RateLimited { retry_after_ms, .. })
                    if rate_limit_retries < MAX_RATE_LIMIT_RETRIES =>
                {
                    let delay_ms = retry_after_ms
                        .unwrap_or_else(|| 1_000u64.saturating_mul(1u64 << rate_limit_retries))
                        .clamp(10, 15_000);
                    rate_limit_retries += 1;
                    let _ = delta_tx.send(StreamDelta::Status(format!(
                        "Rate limited (HTTP 429); retrying in {delay_ms}ms ({rate_limit_retries}/{MAX_RATE_LIMIT_RETRIES})"
                    )));
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => {}
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn next_fallback_model(&mut self) -> Option<ModelRef> {
        while !self.route.fallback_chain.is_empty() {
            let cand = self.route.fallback_chain.remove(0);
            if cand.canonical_key() != self.active_model.canonical_key() {
                return Some(cand);
            }
        }
        None
    }

    async fn ingest_completed_bg_jobs(
        &mut self,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        json_tx: Option<&mpsc::UnboundedSender<JsonStreamEvent>>,
    ) -> Result<()> {
        let completed = self.async_bash.drain_completed().await;
        if completed.is_empty() {
            return Ok(());
        }
        self.telemetry.async_auto_pushes += completed.len();
        let _ = self
            .record_bg_completions(&completed, "auto_push", delta_tx, json_tx)
            .await?;
        Ok(())
    }

    async fn record_bg_completions(
        &mut self,
        jobs: &[CompletedBgJob],
        source: &str,
        delta_tx: &mpsc::UnboundedSender<StreamDelta>,
        json_tx: Option<&mpsc::UnboundedSender<JsonStreamEvent>>,
    ) -> Result<bool> {
        let mut any_failure_or_unverified = false;
        let mut parts = Vec::with_capacity(jobs.len());
        for job in jobs {
            if !job.result.blocked {
                self.verify_state.last_bash_exit_code = Some(job.result.exit_code);
                if job.result.exit_code == 0
                    && !job.result.timed_out
                    && !job.result.aborted
                    && job.edit_seq == self.verify_state.edit_seq
                {
                    self.verify_state.unverified_edits = 0;
                } else if job.result.exit_code != 0 {
                    any_failure_or_unverified = true;
                }
            }
            parts.push(job.format_push_message());
        }
        let combined = parts.join("\n\n");
        let _ = delta_tx.send(StreamDelta::BackgroundNotice(combined.clone()));
        if let Some(jtx) = json_tx {
            let _ = jtx.send(JsonStreamEvent::custom_notice(
                "ah-bg-bash",
                &combined,
                json!({
                    "source": source,
                    "bgIds": jobs.iter().map(|j| j.bg_id).collect::<Vec<_>>(),
                    "exitCodes": jobs.iter().map(|j| j.result.exit_code).collect::<Vec<_>>(),
                }),
            ));
        }
        self.session
            .append_message(Message::custom("ah-bg-bash", combined))?;
        Ok(any_failure_or_unverified || self.verify_state.unverified_edits > 0)
    }

    fn maybe_expand_skill_command(&self, input: &str) -> Result<String> {
        let trimmed = input.trim();
        let Some(rest) = trimmed.strip_prefix("/skill:") else {
            return Ok(input.to_string());
        };
        let mut parts = rest.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("").trim();
        let trailing = parts.next().unwrap_or("").trim();
        let body = self.skills.load_body(name)?;
        if trailing.is_empty() {
            Ok(format!("<skill name=\"{name}\">\n{body}\n</skill>"))
        } else {
            Ok(format!(
                "<skill name=\"{name}\">\n{body}\n</skill>\n\n{trailing}"
            ))
        }
    }

    /// Expands `@path` or `@path:start-end` mentions into bounded `<attached_file>` blocks,
    /// enforcing workspace containment + `assert_readable_target` so `.env*` secrets and
    /// out-of-workspace paths are never attached.
    fn maybe_expand_at_mentions(&self, input: &str) -> (String, Vec<String>) {
        expand_at_mentions(&self.cwd, input, &self.cfg.sandbox.allow_env_templates)
    }
}

fn expand_at_mentions(
    cwd: &Path,
    input: &str,
    allow_env_templates: &[String],
) -> (String, Vec<String>) {
    const MAX_FILES: usize = 4;
    const MAX_LINES_PER_FILE: usize = 200;
    const MAX_BYTES_PER_FILE: usize = 12 * 1024;

    let Ok(canon_cwd) = std::fs::canonicalize(cwd) else {
        return (input.to_string(), Vec::new());
    };

    let mut attached_blocks = Vec::new();
    let mut attached_names = Vec::new();

    for raw_tok in input.split_whitespace() {
        if attached_names.len() >= MAX_FILES {
            break;
        }
        let Some(after_at) = raw_tok.strip_prefix('@') else {
            continue;
        };
        let cleaned = after_at.trim_end_matches([',', '.', ';', ')', ']', '"', '\'']);
        if cleaned.is_empty() || cleaned.contains('@') {
            continue;
        }
        let (rel_path, range) = split_optional_line_range(cleaned);
        if has_image_extension(rel_path)
            || Path::new(rel_path).is_absolute()
            || attached_names.iter().any(|n| n == rel_path)
        {
            continue;
        }
        let candidate = cwd.join(rel_path);
        let Ok(abs) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if !abs.starts_with(&canon_cwd) || !abs.is_file() {
            continue;
        }
        if assert_readable_target(rel_path, &abs, allow_env_templates).is_err() {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&abs) else {
            continue;
        };

        let all_lines: Vec<&str> = content.lines().collect();
        let (start_line, end_line) = match range {
            Some((s, e)) => {
                let s1 = s.max(1);
                let e1 = e.max(s1).min(s1.saturating_add(MAX_LINES_PER_FILE - 1));
                (s1, e1.min(all_lines.len()))
            }
            None => (1, all_lines.len().min(MAX_LINES_PER_FILE)),
        };
        let mut snippet = String::new();
        for (idx, line) in all_lines
            .iter()
            .enumerate()
            .skip(start_line.saturating_sub(1))
            .take(end_line.saturating_sub(start_line.saturating_sub(1)))
        {
            let formatted = format!("{}: {}\n", idx + 1, line);
            if snippet.len() + formatted.len() > MAX_BYTES_PER_FILE {
                snippet.push_str("[... truncated at 12KB ...]\n");
                break;
            }
            snippet.push_str(&formatted);
        }
        if end_line < all_lines.len() {
            snippet.push_str(&format!(
                "[... showing L{start_line}..L{end_line} of {} lines ...]\n",
                all_lines.len()
            ));
        }
        let range_attr = if range.is_some() {
            format!(" lines=\"{start_line}-{end_line}\"")
        } else {
            String::new()
        };
        attached_blocks.push(format!(
            "<attached_file path=\"{rel_path}\"{range_attr}>\n{snippet}</attached_file>"
        ));
        attached_names.push(rel_path.to_string());
    }

    if attached_blocks.is_empty() {
        (input.to_string(), Vec::new())
    } else {
        (
            format!("{input}\n\n{}", attached_blocks.join("\n\n")),
            attached_names,
        )
    }
}

fn split_optional_line_range(s: &str) -> (&str, Option<(usize, usize)>) {
    if let Some((path, range_str)) = s.rsplit_once(':')
        && let Some((a, b)) = range_str.split_once('-')
        && let (Ok(start), Ok(end)) = (a.parse::<usize>(), b.parse::<usize>())
    {
        return (path, Some((start, end)));
    }
    (s, None)
}

/// Conservative heuristic for whether a model supports vision image input when no explicit
/// catalog capability flag is supplied. Known text-only coding/reasoning models return `false`.
pub fn infer_model_supports_vision(_provider: &str, model_id: &str) -> bool {
    let m = model_id.to_ascii_lowercase();
    let known_text_only = [
        "deepseek-r1",
        "deepseek-v3",
        "deepseek-chat",
        "deepseek-reasoner",
        "qwen2.5-coder",
        "o1-mini",
        "o3-mini",
        "gpt-3.5",
        "codestral",
        "devstral",
        "llama-3.1",
        "llama-3.3",
    ];
    !known_text_only.iter().any(|pat| m.contains(pat))
}

fn has_image_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

/// Extracts up to 4 valid image attachments from `@path.png` mentions or drag-and-drop paths
/// (`/path/to/shot.png`, `file:///...`, `'...'`). Enforces magic-byte verification, 5MB cap,
/// and `assert_readable_target` so spoofed or secret files are never attached.
fn extract_attached_images(
    cwd: &Path,
    input: &str,
    allow_env_templates: &[String],
) -> (Vec<ContentBlock>, Vec<String>) {
    const MAX_IMAGES: usize = 4;

    let mut blocks = Vec::new();
    let mut names = Vec::new();
    let mut seen_paths: Vec<PathBuf> = Vec::new();

    for raw_tok in split_shell_like_tokens(input) {
        if blocks.len() >= MAX_IMAGES {
            break;
        }
        let cleaned = raw_tok
            .trim_matches(['"', '\'', '(', ')', '[', ']', ',', ';'])
            .trim();
        let (is_at_mention, path_str) = if let Some(after_at) = cleaned.strip_prefix('@') {
            (true, after_at)
        } else {
            (false, cleaned)
        };
        let path_str = path_str.strip_prefix("file://").unwrap_or(path_str);
        if path_str.is_empty() || !has_image_extension(path_str) {
            continue;
        }
        let normalized_path = normalize_wsl_windows_path(path_str);
        let path_str = normalized_path.as_str();
        if !is_at_mention
            && !path_str.starts_with('/')
            && !path_str.starts_with("./")
            && !path_str.starts_with("~/")
        {
            continue;
        }
        let expanded_home: PathBuf = if let Some(rest) = path_str.strip_prefix("~/") {
            dirs::home_dir()
                .map(|h| h.join(rest))
                .unwrap_or_else(|| PathBuf::from(path_str))
        } else {
            PathBuf::from(path_str)
        };
        let candidate = if expanded_home.is_absolute() {
            expanded_home
        } else {
            cwd.join(&expanded_home)
        };
        let Ok(abs) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if !abs.is_file() || seen_paths.contains(&abs) {
            continue;
        }
        if assert_readable_target(path_str, &abs, allow_env_templates).is_err() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&abs) else {
            continue;
        };
        if meta.len() == 0 || meta.len() > MAX_IMAGE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&abs) else {
            continue;
        };
        let Some(mime) = sniff_image_mime(&bytes) else {
            continue;
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let label = abs
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path_str)
            .to_string();
        blocks.push(ContentBlock::image(mime, b64));
        names.push(label);
        seen_paths.push(abs);
    }

    (blocks, names)
}

fn normalize_wsl_windows_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = raw[3..].replace('\\', "/");
        return format!("/mnt/{drive}/{rest}");
    }
    raw.to_string()
}

/// Splits prompt text into tokens while keeping quoted drag-and-drop paths with spaces intact.
fn split_shell_like_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '\\' => {
                if let Some(&next) = chars.peek()
                    && next == ' '
                {
                    cur.push(' ');
                    chars.next();
                } else {
                    cur.push(ch);
                }
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn effective_compaction_threshold(
    budget: u64,
    reserve_tokens: usize,
    auto_compact_cap_tokens: usize,
) -> usize {
    let by_reserve = (budget as usize).saturating_sub(reserve_tokens);
    let by_pct = ((budget as f64) * 0.90) as usize;
    let base = by_reserve.min(by_pct);
    if auto_compact_cap_tokens > 0 {
        base.min(auto_compact_cap_tokens)
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use baekji_protocol::{AssistantTurn, ContentBlock, ProfilesConfig, Role};
    use baekji_providers::AuthStore;
    use std::collections::VecDeque;

    struct ScriptedProvider {
        turns: Mutex<VecDeque<Result<AssistantTurn, ProviderError>>>,
        seen_requests: Mutex<Vec<Vec<Message>>>,
    }

    impl ScriptedProvider {
        fn new(turns: Vec<Result<AssistantTurn, ProviderError>>) -> Self {
            Self {
                turns: Mutex::new(turns.into()),
                seen_requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl NativeProvider for ScriptedProvider {
        fn provider_id(&self) -> &str {
            "mock"
        }
        fn supports_openai_lark_grammar(&self, _model_id: &str) -> bool {
            false
        }
        async fn stream_turn(
            &self,
            req: &TurnRequest,
            _delta_tx: mpsc::UnboundedSender<StreamDelta>,
            _cancel: CancellationToken,
        ) -> Result<AssistantTurn, ProviderError> {
            self.seen_requests.lock().await.push(req.messages.clone());
            self.turns
                .lock()
                .await
                .pop_front()
                .expect("scripted turn available")
        }
    }

    fn mk_turn(content: Vec<ContentBlock>, stop_reason: StopReason) -> AssistantTurn {
        let usage = TokenUsage {
            input: 100,
            output: 20,
            reasoning: 0,
            cache_read: 900,
            cache_write: 0,
        };
        AssistantTurn {
            message: Message {
                role: Role::Assistant,
                content,
                tool_result: None,
                custom_type: None,
                usage: Some(usage.clone()),
                stop_reason: Some(stop_reason),
                response_id: None,
                timestamp_ms: 0,
            },
            usage,
            stop_reason,
            response_id: None,
            error_message: None,
        }
    }

    #[tokio::test]
    async fn kernel_end_barrier_joins_detached_bash() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("app.py"), "x = 1\n").unwrap();

        let mut cfg = HarnessConfig::default();
        cfg.async_bash.enabled = true;
        cfg.async_bash.detach_floor_ms = 120;

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let profiles = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = Arc::new(SubscriptionRouter::new(
            cfg.clone(),
            profiles,
            AuthStore::new(tmp.path().join("auth.json")),
        ));
        let route = router
            .resolve_initial_route(
                Some("multi"),
                Some("openai-codex/gpt-6.2-sol#medium"),
                false,
                chrono::Utc::now(),
            )
            .unwrap();

        let test_cmd = "pytest --version >/dev/null 2>&1 || true; echo TEST_GREEN";
        let patch = "*** Begin Patch\n*** Update File: app.py\n@@\n-x = 1\n+x = 2\n*** End Patch";

        let provider = Arc::new(ScriptedProvider::new(vec![
            // Turn 1: baseline read-only test (teaches ShadowVerifier the command).
            Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": test_cmd }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )),
            // Turn 2: apply_patch -> triggers ShadowVerifier prefetch!
            Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: "c2".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": patch }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )),
            // Turn 3: agent runs exact same test -> ShadowVerifier coalesces!
            Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: "c3".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": test_cmd }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )),
            // Turn 4: slow bash (>120ms) detaches into background.
            Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: "c4".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "sleep 0.3 && echo BG_OK" }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )),
            // Turn 5: model yields while bg-1 is running -> kernel barrier joins cleanly and resumes!
            Ok(mk_turn(
                vec![ContentBlock::text("Waiting for background command...")],
                StopReason::Stop,
            )),
            // Turn 6: model receives completed exit=0 bg-1 output and finishes cleanly.
            Ok(mk_turn(
                vec![ContentBlock::text("All done!")],
                StopReason::Stop,
            )),
        ]));

        let sess = SessionTree::create(
            tmp.path().join("sess.jsonl"),
            &tmp.path().to_string_lossy(),
            "openai-codex/gpt-6.2-sol",
        )
        .unwrap();

        let mut kernel = AgentKernel::with_provider(
            tmp.path().to_path_buf(),
            cfg,
            router,
            route.clone(),
            route.active_model,
            provider.clone(),
            sess,
        )
        .unwrap();

        let (dtx, _drx) = mpsc::unbounded_channel();
        let (jtx, mut jrx) = mpsc::unbounded_channel();
        let report = kernel
            .run_prompt("update app.py", dtx, Some(jtx), CancellationToken::new())
            .await
            .unwrap();

        assert_eq!(report.final_text, "All done!");
        assert_eq!(report.telemetry.async_detaches, 1);
        assert_eq!(report.telemetry.async_barrier_joins, 1);
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("app.py")).unwrap(),
            "x = 2\n"
        );
        let seen = provider.seen_requests.lock().await;
        assert_eq!(seen.len(), 6);
        assert!(
            seen[5].iter().any(|m| m.plain_text().contains("BG_OK")),
            "Turn 6 must receive the joined exit=0 background output"
        );

        let mut saw_agent_end = false;
        while let Ok(ev) = jrx.try_recv() {
            if matches!(ev, JsonStreamEvent::AgentEnd { .. }) {
                saw_agent_end = true;
            }
        }
        assert!(saw_agent_end);
    }

    #[tokio::test]
    async fn falls_back_on_terminal_429_quota_exhaustion() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HarnessConfig::default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let profiles = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = Arc::new(SubscriptionRouter::new(
            cfg.clone(),
            profiles,
            AuthStore::new(tmp.path().join("auth.json")),
        ));
        let mut route = router
            .resolve_initial_route(
                Some("multi"),
                Some("opencode-go/deepseek-v4.1-flash#high"),
                false,
                chrono::Utc::now(),
            )
            .unwrap();
        // Point fallback to local OpenAI-compatible server so build_native_provider succeeds without real API keys.
        route.fallback_chain = vec![ModelRef::parse("local/qwen-coder#medium").unwrap()];

        let quota_err = ProviderError::classify_http(
            "opencode-go",
            429,
            "GoUsageLimitError: monthly limit reached",
        );
        assert!(quota_err.is_terminal_quota());

        let provider = Arc::new(ScriptedProvider::new(vec![Err(quota_err)]));
        let sess = SessionTree::create(
            tmp.path().join("sess.jsonl"),
            &tmp.path().to_string_lossy(),
            "opencode-go/deepseek-v4.1-flash",
        )
        .unwrap();

        let mut kernel = AgentKernel::with_provider(
            tmp.path().to_path_buf(),
            cfg,
            router,
            route.clone(),
            route.active_model,
            provider,
            sess,
        )
        .unwrap();

        let (dtx, _drx) = mpsc::unbounded_channel();
        // First turn triggers terminal 429 -> switches active_model to fallback before failing to connect to localhost:8080.
        let _ = kernel
            .run_prompt("hi", dtx, None, CancellationToken::new())
            .await;
        assert_eq!(kernel.active_model().provider, "local");
        assert_eq!(kernel.telemetry().quota_fallbacks, 1);
    }

    #[tokio::test]
    async fn retries_transient_429_rate_limit_and_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HarnessConfig::default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let profiles = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = Arc::new(SubscriptionRouter::new(
            cfg.clone(),
            profiles,
            AuthStore::new(tmp.path().join("auth.json")),
        ));
        let route = router
            .resolve_initial_route(
                Some("multi"),
                Some("opencode-go/deepseek-v4.1-flash#high"),
                false,
                chrono::Utc::now(),
            )
            .unwrap();

        let transient_429 = || ProviderError::RateLimited {
            status: 429,
            message: "Rate limit exceeded".into(),
            retry_after_ms: Some(10),
        };
        let ok_turn = mk_turn(vec![ContentBlock::text("RECOVERED_OK")], StopReason::Stop);
        let provider = Arc::new(ScriptedProvider::new(vec![
            Err(transient_429()),
            Err(transient_429()),
            Ok(ok_turn),
        ]));
        let sess = SessionTree::create(
            tmp.path().join("sess.jsonl"),
            &tmp.path().to_string_lossy(),
            "opencode-go/deepseek-v4.1-flash",
        )
        .unwrap();

        let mut kernel = AgentKernel::with_provider(
            tmp.path().to_path_buf(),
            cfg,
            router,
            route.clone(),
            route.active_model,
            provider,
            sess,
        )
        .unwrap();

        let (dtx, _drx) = mpsc::unbounded_channel();
        let rep = kernel
            .run_prompt("hi", dtx, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(rep.final_text, "RECOVERED_OK");
    }

    #[test]
    fn expands_at_file_safely_and_blocks_env_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("src.txt"), "line1\nline2\nline3\n").unwrap();
        std::fs::write(tmp.path().join(".env"), "API_KEY=super-secret-value\n").unwrap();
        let cfg = HarnessConfig::default();

        let (expanded, attached) = expand_at_mentions(
            tmp.path(),
            "inspect @src.txt:2-3 and @.env please",
            &cfg.sandbox.allow_env_templates,
        );
        assert_eq!(attached, vec!["src.txt".to_string()]);
        assert!(expanded.contains("<attached_file path=\"src.txt\" lines=\"2-3\">"));
        assert!(expanded.contains("2: line2"));
        assert!(expanded.contains("3: line3"));
        assert!(!expanded.contains("1: line1"));
        // `.env` MUST NEVER be read or leaked into prompt text!
        assert!(!expanded.contains("super-secret-value"));
        assert!(!expanded.contains("<attached_file path=\".env\""));
    }

    #[test]
    fn attaches_valid_png_images_and_rejects_spoofed_text_files() {
        let tmp = tempfile::tempdir().unwrap();
        // Minimal valid PNG signature + header bytes
        let png_bytes = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        ];
        let real_png = tmp.path().join("shot.png");
        let fake_png = tmp.path().join("fake.png");
        std::fs::write(&real_png, png_bytes).unwrap();
        std::fs::write(&fake_png, "not actually a png, secret=123").unwrap();
        let cfg = HarnessConfig::default();

        // Both `@shot.png` and drag-and-drop absolute path deduplicate cleanly; spoofed text is rejected.
        let prompt = format!("check @shot.png and '{}' and @fake.png", real_png.display());
        let (blocks, names) =
            extract_attached_images(tmp.path(), &prompt, &cfg.sandbox.allow_env_templates);
        assert_eq!(blocks.len(), 1);
        assert_eq!(names, vec!["shot.png".to_string()]);
        assert_eq!(
            normalize_wsl_windows_path(r"C:\Users\jake\Pictures\shot.png"),
            "/mnt/c/Users/jake/Pictures/shot.png"
        );
        match &blocks[0] {
            ContentBlock::Image {
                media_type,
                data_base64,
            } => {
                assert_eq!(media_type, "image/png");
                assert!(!data_base64.is_empty());
            }
            other => panic!("expected Image block, got {other:?}"),
        }
    }

    #[test]
    fn effective_compaction_threshold_balances_reserve_and_ninety_percent() {
        // Unlimited (`auto_compact_cap_tokens = 0`): reserve vs 90% budget
        assert_eq!(effective_compaction_threshold(200_000, 24_576, 0), 175_424);
        assert_eq!(effective_compaction_threshold(272_000, 24_576, 0), 244_800);
        assert_eq!(effective_compaction_threshold(500_000, 24_576, 0), 450_000);
        assert_eq!(
            effective_compaction_threshold(1_000_000, 24_576, 0),
            900_000
        );

        // Default 240k cap prevents 300k+ latency bloat on 500k/1M windows while preserving
        // tighter reserve thresholds on <=200k windows.
        assert_eq!(
            effective_compaction_threshold(200_000, 24_576, 240_000),
            175_424
        );
        assert_eq!(
            effective_compaction_threshold(272_000, 24_576, 240_000),
            240_000
        );
        assert_eq!(
            effective_compaction_threshold(500_000, 24_576, 240_000),
            240_000
        );
        assert_eq!(
            effective_compaction_threshold(1_000_000, 24_576, 240_000),
            240_000
        );
    }

    #[test]
    fn kernel_exposes_effective_and_capped_context_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let mut cfg = HarnessConfig::default();
        cfg.context.auto_compact_cap_tokens = 240_000;
        let mut kernel = build_test_kernel(tmp.path(), cfg, provider);

        // 1M model is actively capped at 240k
        kernel.set_context_budget(1_048_576);
        assert_eq!(kernel.context_budget_tokens(), 1_048_576);
        assert_eq!(kernel.effective_context_limit_tokens(), 240_000);
        assert!(kernel.is_context_capped());
        assert_eq!(kernel.display_context_limit_tokens(), (240_000, true));

        // 200k model is below the 240k cap: uncapped display keeps 200k while compaction uses 175k
        kernel.set_context_budget(200_000);
        assert_eq!(kernel.effective_context_limit_tokens(), 175_424);
        assert!(!kernel.is_context_capped());
        assert_eq!(kernel.display_context_limit_tokens(), (200_000, false));

        // Explicit `auto_compact_cap_tokens = 0` disables capping even on 1M models
        let provider_uncapped = Arc::new(ScriptedProvider::new(vec![]));
        let mut cfg_uncapped = HarnessConfig::default();
        cfg_uncapped.context.auto_compact_cap_tokens = 0;
        let mut kernel_uncapped = build_test_kernel(tmp.path(), cfg_uncapped, provider_uncapped);
        kernel_uncapped.set_context_budget(1_048_576);
        assert!(!kernel_uncapped.is_context_capped());
        assert_eq!(
            kernel_uncapped.display_context_limit_tokens(),
            (1_048_576, false)
        );
    }

    #[tokio::test]
    async fn reset_session_starts_fresh_jsonl_and_clears_session_state() {
        let tmp = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![Ok(mk_turn(
            vec![ContentBlock::Text {
                text: "first turn answer".into(),
            }],
            StopReason::Stop,
        ))]));
        let mut cfg = HarnessConfig::default();
        cfg.sandbox.approval_mode = ApprovalMode::Suggest;
        let mut kernel = build_test_kernel(tmp.path(), cfg, provider);
        kernel.set_context_budget(500_000);

        let (tx, _rx) = mpsc::unbounded_channel();
        let _ = kernel
            .run_prompt("hello old session", tx, None, CancellationToken::new())
            .await
            .unwrap();
        let old_id = kernel.session().session_id();
        let old_path = tmp.path().join("sess.jsonl");
        assert!(old_path.is_file());
        assert_eq!(kernel.session().active_messages().len(), 2);
        assert!(kernel.estimated_context_tokens() > 0);

        // Start a fresh session at a new path
        let next_path = tmp.path().join("sess-next.jsonl");
        let new_id = kernel.reset_session(&next_path).await.unwrap();
        assert_ne!(new_id, old_id);
        assert!(next_path.is_file());
        assert!(kernel.session().active_messages().is_empty());
        assert_eq!(kernel.checkpoint_count(), 0);
        assert_eq!(kernel.last_api_context_tokens, 0);
        assert_eq!(kernel.cache_meter().turns, 0);
        // User/workspace preferences survive session reset
        assert_eq!(kernel.approval_mode(), ApprovalMode::Suggest);
        assert_eq!(kernel.context_budget_tokens(), 500_000);
        // Previous session file remains intact for `/resume`
        let preserved = SessionTree::load(&old_path).unwrap();
        assert_eq!(preserved.session_id(), old_id);
        assert_eq!(preserved.active_messages().len(), 2);
    }

    #[tokio::test]
    async fn load_session_restores_provider_model_and_thinking_with_graceful_fallback() {
        use baekji_protocol::{AuthHeader, AuthScheme, ProviderSpec, ReasoningStyle, WireProtocol};
        use std::collections::BTreeMap;

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = HarnessConfig::default();
        cfg.providers.insert(
            "coralbricks".into(),
            ProviderSpec {
                wire: WireProtocol::OpenaiCompletions,
                base_url: "https://inference.coralbricks.ai/v1".into(),
                label: Some("CoralBricks".into()),
                auth: AuthScheme::None,
                auth_header: AuthHeader::Auto,
                api_key_env: None,
                extra_headers: BTreeMap::new(),
                models_dev_id: None,
                models: Vec::new(),
                reasoning_style: ReasoningStyle::Standard,
            },
        );
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let mut kernel = build_test_kernel(tmp.path(), cfg, provider);

        // Create a saved session that switched to coralbricks/deepseek-v4.1-flash-fast#max
        let saved_path = tmp.path().join("saved-coral.jsonl");
        let mut saved_tree = SessionTree::create(
            &saved_path,
            &tmp.path().to_string_lossy(),
            "openai/gpt-6.2-sol#low",
        )
        .unwrap();
        saved_tree
            .append_message(Message::user("saved prompt"))
            .unwrap();
        saved_tree
            .append_model_change("coralbricks/deepseek-v4.1-flash-fast#max")
            .unwrap();

        let info = kernel.load_session(&saved_path).await.unwrap();
        assert_eq!(info.message_count, 1);
        assert!(info.model_restore_warning.is_none());
        assert_eq!(
            kernel.active_model().display_with_thinking(),
            "coralbricks/deepseek-v4.1-flash-fast#max"
        );

        // Session referencing a removed/unconfigured provider falls back gracefully with warning
        let missing_path = tmp.path().join("saved-missing.jsonl");
        let mut missing_tree = SessionTree::create(
            &missing_path,
            &tmp.path().to_string_lossy(),
            "removed-provider/some-model#high",
        )
        .unwrap();
        missing_tree
            .append_message(Message::user("still readable"))
            .unwrap();

        let fallback = kernel.load_session(&missing_path).await.unwrap();
        assert_eq!(fallback.message_count, 1);
        assert!(fallback.restored_model.is_none());
        assert!(
            fallback
                .model_restore_warning
                .as_deref()
                .is_some_and(|w| w.contains("removed-provider/some-model#high"))
        );
        // Keeps the currently working model intact
        assert_eq!(
            kernel.active_model().display_with_thinking(),
            "coralbricks/deepseek-v4.1-flash-fast#max"
        );
    }

    fn build_test_kernel(
        tmp: &Path,
        cfg: HarnessConfig,
        provider: Arc<ScriptedProvider>,
    ) -> AgentKernel {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let profiles = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = Arc::new(SubscriptionRouter::new(
            cfg.clone(),
            profiles,
            AuthStore::new(tmp.join("auth.json")),
        ));
        let route = router
            .resolve_initial_route(
                Some("multi"),
                Some("opencode-go/deepseek-v4.1-flash#high"),
                false,
                chrono::Utc::now(),
            )
            .unwrap();
        let sess = SessionTree::create(
            tmp.join("sess.jsonl"),
            &tmp.to_string_lossy(),
            "opencode-go/deepseek-v4.1-flash",
        )
        .unwrap();
        AgentKernel::with_provider(
            tmp.to_path_buf(),
            cfg,
            router,
            route.clone(),
            route.active_model,
            provider,
            sess,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn compact_now_preserves_original_prompt_and_recent_messages_without_orphan_tool_results()
    {
        let tmp = tempfile::tempdir().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![]));
        let mut kernel = build_test_kernel(tmp.path(), HarnessConfig::default(), provider);

        let full_goal = format!("FULL_SPEC_BEGIN {} FULL_SPEC_END", "detail ".repeat(80));
        kernel
            .session_mut()
            .append_message(Message::user(full_goal.clone()))
            .unwrap();
        for i in 0..8 {
            let cid = format!("tc_{i}");
            kernel
                .session_mut()
                .append_message(Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolCall {
                        id: cid.clone(),
                        name: "bash".into(),
                        arguments: json!({ "command": format!("echo step_{i}") }),
                        raw_input: None,
                        is_custom_grammar: false,
                    }],
                    tool_result: None,
                    custom_type: None,
                    usage: None,
                    stop_reason: Some(StopReason::ToolUse),
                    response_id: None,
                    timestamp_ms: 0,
                })
                .unwrap();
            kernel
                .session_mut()
                .append_message(Message::tool_result(baekji_protocol::ToolResultData {
                    tool_call_id: cid,
                    tool_name: "bash".into(),
                    content: format!("output_{i}"),
                    is_error: false,
                    is_custom_grammar: false,
                    details: None,
                }))
                .unwrap();
        }

        // keep_recent = 3 lands on a ToolResult; compaction must retain recent messages cleanly.
        let dropped = kernel.compact_now(3).await.unwrap();
        assert!(dropped > 0);

        let active = kernel.session().active_messages();
        assert!(
            active.len() >= 4,
            "expected user + summary + kept tail, got {}",
            active.len()
        );
        assert_eq!(active[0].role, Role::User);
        assert_eq!(active[0].plain_text(), full_goal);
        assert_eq!(active[1].role, Role::Custom);
        assert!(active[1].plain_text().contains("<compacted_history>"));
        assert!(
            matches!(active[2].role, Role::User | Role::Assistant),
            "kept tail must start on User/Assistant boundary, got {:?}",
            active[2].role
        );

        // Reloading from disk must reproduce the exact same messages with zero orphan ToolResults.
        let reloaded = SessionTree::load(tmp.path().join("sess.jsonl")).unwrap();
        let reloaded_msgs = reloaded.active_messages();
        assert_eq!(reloaded_msgs.len(), active.len());
        let mut seen_call_ids = std::collections::HashSet::new();
        for m in &reloaded_msgs {
            for tc in m.tool_calls() {
                seen_call_ids.insert(tc.id);
            }
            if m.role == Role::ToolResult {
                let id = &m.tool_result.as_ref().unwrap().tool_call_id;
                assert!(seen_call_ids.contains(id), "orphan ToolResult {id}");
            }
        }
        assert!(
            reloaded_msgs
                .iter()
                .any(|m| m.plain_text().contains("output_7"))
        );
    }

    #[tokio::test]
    async fn proactive_compaction_prefers_api_context_tokens_over_chars_estimate() {
        let tmp = tempfile::tempdir().unwrap();
        let mut huge_turn = mk_turn(vec![ContentBlock::text("step 1")], StopReason::ToolUse);
        huge_turn.usage.input = 500;
        huge_turn.usage.cache_read = 500;
        huge_turn.message.content = vec![ContentBlock::ToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: json!({ "command": "echo ok" }),
            raw_input: None,
            is_custom_grammar: false,
        }];
        let done_turn = mk_turn(vec![ContentBlock::text("done")], StopReason::Stop);

        let provider = Arc::new(ScriptedProvider::new(vec![Ok(huge_turn), Ok(done_turn)]));
        let mut kernel = build_test_kernel(tmp.path(), HarnessConfig::default(), provider.clone());
        // Tight 10,000-token budget (threshold = 9,000 with reserve 0).
        kernel.cfg.context.reserve_tokens = 0;
        kernel.set_context_budget(10_000);

        // Pre-seed history with large ASCII payload (~12,500 chars/4 tokens) that would trigger
        // naive `chars/4`, while last API usage reports only 2,000 actual prompt tokens.
        kernel
            .session_mut()
            .append_message(Message::user("x".repeat(50_000)))
            .unwrap();
        kernel.last_api_context_tokens = 2_000;
        kernel.last_api_msg_count = 1;

        let (dtx, _drx) = mpsc::unbounded_channel();
        let rep = kernel
            .run_prompt("short follow-up", dtx, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(rep.final_text, "done");
        assert!(
            !kernel
                .session()
                .active_messages()
                .iter()
                .any(|m| m.custom_type.as_deref() == Some("compaction_summary")),
            "must NOT prematurely compact when API-measured context + delta is below threshold"
        );
    }

    #[tokio::test]
    async fn bash_wait_true_bypasses_async_detach_and_runs_to_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = HarnessConfig::default();
        cfg.async_bash.enabled = true;
        cfg.async_bash.detach_floor_ms = 80;

        let provider = Arc::new(ScriptedProvider::new(vec![
            Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: "w1".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "sleep 0.25 && echo SYNC_WAIT_DONE",
                        "wait": true
                    }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )),
            Ok(mk_turn(
                vec![ContentBlock::text("finished")],
                StopReason::Stop,
            )),
        ]));

        let mut kernel = build_test_kernel(tmp.path(), cfg, provider.clone());
        let (dtx, _drx) = mpsc::unbounded_channel();
        let rep = kernel
            .run_prompt("run build", dtx, None, CancellationToken::new())
            .await
            .unwrap();

        assert_eq!(rep.final_text, "finished");
        assert_eq!(rep.telemetry.async_detaches, 0);
        assert_eq!(rep.telemetry.async_barrier_joins, 0);
        let seen = provider.seen_requests.lock().await;
        assert!(
            seen[1]
                .iter()
                .any(|m| m.plain_text().contains("SYNC_WAIT_DONE")),
            "Turn 2 must immediately receive foreground stdout when wait=true"
        );
    }

    #[tokio::test]
    async fn step_budget_nudge_fires_once_at_85_percent() {
        let tmp = tempfile::tempdir().unwrap();
        let mut scripted = Vec::new();
        for i in 0..19 {
            scripted.push(Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: format!("s{i}"),
                    name: "bash".into(),
                    arguments: json!({ "command": "true" }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )));
        }
        scripted.push(Ok(mk_turn(
            vec![ContentBlock::text("done")],
            StopReason::Stop,
        )));

        let provider = Arc::new(ScriptedProvider::new(scripted));
        let mut kernel = build_test_kernel(tmp.path(), HarnessConfig::default(), provider.clone());
        kernel.set_max_steps(Some(20)); // 85% = step_idx 17

        let (dtx, _drx) = mpsc::unbounded_channel();
        let rep = kernel
            .run_prompt("investigate", dtx, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(rep.final_text, "done");
        assert_eq!(rep.step_limit_reached, None);

        let nudges: Vec<_> = kernel
            .session()
            .active_messages()
            .into_iter()
            .filter(|m| m.custom_type.as_deref() == Some("step_budget_nudge"))
            .collect();
        assert_eq!(nudges.len(), 1, "nudge must fire exactly once");
        assert!(nudges[0].plain_text().contains("17/20"));
    }

    #[tokio::test]
    async fn default_unlimited_steps_exceeds_200_without_nudge_and_explicit_cap_reports_pause() {
        let tmp = tempfile::tempdir().unwrap();
        let mut scripted = Vec::new();
        for i in 0..205 {
            scripted.push(Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: format!("u{i}"),
                    name: "bash".into(),
                    arguments: json!({ "command": "true" }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )));
        }
        scripted.push(Ok(mk_turn(
            vec![ContentBlock::text("finished-206")],
            StopReason::Stop,
        )));

        let provider = Arc::new(ScriptedProvider::new(scripted));
        let mut kernel = build_test_kernel(tmp.path(), HarnessConfig::default(), provider);
        assert_eq!(kernel.max_steps(), None);
        kernel.set_max_steps(Some(0));
        assert_eq!(kernel.max_steps(), None, "0 must normalize to unlimited");

        let (dtx, _drx) = mpsc::unbounded_channel();
        let rep = kernel
            .run_prompt("long task", dtx, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(rep.final_text, "finished-206");
        assert_eq!(rep.telemetry.steps, 206);
        assert_eq!(rep.step_limit_reached, None);
        assert!(
            kernel
                .session()
                .active_messages()
                .iter()
                .all(|m| m.custom_type.as_deref() != Some("step_budget_nudge")),
            "unlimited mode must never inject step_budget_nudge"
        );

        // Explicit cap pauses cleanly with step_limit_reached = Some(limit) and exit Ok.
        let mut capped_turns = Vec::new();
        for i in 0..5 {
            capped_turns.push(Ok(mk_turn(
                vec![ContentBlock::ToolCall {
                    id: format!("c{i}"),
                    name: "bash".into(),
                    arguments: json!({ "command": "true" }),
                    raw_input: None,
                    is_custom_grammar: false,
                }],
                StopReason::ToolUse,
            )));
        }
        let mut capped_kernel = build_test_kernel(
            tmp.path(),
            HarnessConfig::default(),
            Arc::new(ScriptedProvider::new(capped_turns)),
        );
        capped_kernel.set_max_steps(Some(3));
        let (dtx2, _drx2) = mpsc::unbounded_channel();
        let capped_rep = capped_kernel
            .run_prompt("capped", dtx2, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(capped_rep.telemetry.steps, 3);
        assert_eq!(capped_rep.stop_reason, StopReason::ToolUse);
        assert_eq!(capped_rep.step_limit_reached, Some(3));
    }

    #[test]
    fn ask_user_tool_is_strictly_tui_only_and_excluded_in_headless() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HarnessConfig::default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let profiles = ProfilesConfig::load(root.join("examples/profiles.yaml")).unwrap();
        let router = Arc::new(SubscriptionRouter::new(
            cfg.clone(),
            profiles,
            AuthStore::new(tmp.path().join("auth.json")),
        ));
        let route = router
            .resolve_initial_route(
                Some("multi"),
                Some("openai-codex/gpt-6.2-sol#medium"),
                false,
                chrono::Utc::now(),
            )
            .unwrap();
        let sess = SessionTree::create(
            tmp.path().join("sess.jsonl"),
            &tmp.path().to_string_lossy(),
            "openai-codex/gpt-6.2-sol",
        )
        .unwrap();
        let mut kernel = AgentKernel::with_provider(
            tmp.path().to_path_buf(),
            cfg,
            router,
            route.clone(),
            route.active_model,
            Arc::new(ScriptedProvider::new(vec![])),
            sess,
        )
        .unwrap();

        // Headless `-p` / benchmark invariant: strictly 4 core tools, zero `ask_user`.
        assert_eq!(kernel.tools.len(), 4);
        assert!(!kernel.tools.iter().any(|t| t.name == "ask_user"));

        // Enabling interactive TUI mode appends `ask_user` cleanly (idempotently).
        let (tx, _rx) = mpsc::unbounded_channel();
        kernel.enable_interactive_ask_user(tx.clone());
        kernel.enable_interactive_ask_user(tx);
        assert_eq!(kernel.tools.len(), 5);
        assert_eq!(
            kernel.tools.iter().filter(|t| t.name == "ask_user").count(),
            1
        );
    }

    #[tokio::test]
    async fn read_tool_injects_image_after_all_tool_results_and_respects_text_only_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let png_bytes = [
            0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        ];
        std::fs::write(tmp.path().join("chart.png"), png_bytes).unwrap();
        std::fs::write(tmp.path().join("notes.txt"), "hello world\n").unwrap();

        // Turn 1: batch readonly read of both an image and a text file
        let turn1 = mk_turn(
            vec![
                ContentBlock::ToolCall {
                    id: "c_img".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "chart.png" }),
                    raw_input: None,
                    is_custom_grammar: false,
                },
                ContentBlock::ToolCall {
                    id: "c_txt".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "notes.txt" }),
                    raw_input: None,
                    is_custom_grammar: false,
                },
            ],
            StopReason::ToolUse,
        );
        let turn2 = mk_turn(vec![ContentBlock::text("saw chart")], StopReason::Stop);

        let provider = Arc::new(ScriptedProvider::new(vec![Ok(turn1), Ok(turn2)]));
        let mut kernel = build_test_kernel(tmp.path(), HarnessConfig::default(), provider.clone());
        assert!(kernel.supports_vision());

        let (dtx, _drx) = mpsc::unbounded_channel();
        let rep = kernel
            .run_prompt("check chart.png", dtx, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(rep.final_text, "saw chart");

        // Verify the messages sent on turn 2:
        // [User, Assistant(2 ToolCalls), ToolResult(c_img), ToolResult(c_txt), Custom("tool_image", [Text, Image])]
        let seen = provider.seen_requests.lock().await;
        assert_eq!(seen.len(), 2);
        let req2_msgs = &seen[1];
        assert_eq!(req2_msgs.len(), 5);
        assert_eq!(req2_msgs[2].role, baekji_protocol::Role::ToolResult);
        assert_eq!(
            req2_msgs[2].tool_result.as_ref().unwrap().content,
            "Loaded image chart.png (image/png, 12 bytes)"
        );
        assert_eq!(req2_msgs[3].role, baekji_protocol::Role::ToolResult);
        assert!(
            req2_msgs[3]
                .tool_result
                .as_ref()
                .unwrap()
                .content
                .contains("hello world")
        );
        assert_eq!(req2_msgs[4].role, baekji_protocol::Role::Custom);
        assert_eq!(req2_msgs[4].custom_type.as_deref(), Some("tool_image"));
        assert!(req2_msgs[4].content.iter().any(
            |b| matches!(b, ContentBlock::Image { media_type, .. } if media_type == "image/png")
        ));
        drop(seen);

        // Now verify text-only model: never sends raw ContentBlock::Image even when prior turn had one,
        // and new read(chart.png) returns a safe text fallback without injecting an image block.
        let turn3 = mk_turn(
            vec![ContentBlock::ToolCall {
                id: "c_img2".into(),
                name: "read".into(),
                arguments: json!({ "path": "chart.png" }),
                raw_input: None,
                is_custom_grammar: false,
            }],
            StopReason::ToolUse,
        );
        let turn4 = mk_turn(vec![ContentBlock::text("fallback ok")], StopReason::Stop);
        provider.turns.lock().await.push_back(Ok(turn3));
        provider.turns.lock().await.push_back(Ok(turn4));
        kernel.set_supports_vision(false);

        let (dtx2, _drx2) = mpsc::unbounded_channel();
        let rep2 = kernel
            .run_prompt(
                "check again on text-only",
                dtx2,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(rep2.final_text, "fallback ok");

        let seen = provider.seen_requests.lock().await;
        assert_eq!(seen.len(), 4);
        for req_msgs in &seen[2..4] {
            let any_img = req_msgs
                .iter()
                .flat_map(|m| m.content.iter())
                .any(|b| matches!(b, ContentBlock::Image { .. }));
            assert!(
                !any_img,
                "text-only model must never receive raw Image blocks"
            );
        }
        let last_tr = seen[3]
            .iter()
            .rev()
            .find(|m| m.role == baekji_protocol::Role::ToolResult)
            .unwrap();
        assert!(
            last_tr
                .tool_result
                .as_ref()
                .unwrap()
                .content
                .contains("does not support vision input")
        );
    }
}
