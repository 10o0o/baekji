mod catalog;
mod commands;
mod completion;
mod input;
mod permissions_ui;
mod question_ui;
mod render;
mod sessions;
mod viewport;

pub use catalog::ModelCatalog;
pub use sessions::{find_latest_session_for_cwd, new_session_path, sessions_root_dir};

use anyhow::Result;
use baekji_core::{AgentKernel, ApprovalDecision, ApprovalRequest, UserQuestionRequest};
use baekji_protocol::{ApprovalMode, StreamDelta, UserPreferences};
use baekji_providers::{AuthStore, OpenAiPkceClient};
use base64::Engine as _;
use commands::{
    SlashOutcome, copy_to_clipboard, handle_slash_command, run_user_shell_escape,
    save_kernel_preferences, try_handle_busy_slash_command,
};
use completion::{CompletionPopup, FileIndex, compute_completion};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, Event, EventStream, KeyCode,
    KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags, MouseButton, MouseEvent,
    MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    LeaveAlternateScreen, disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement,
};
use futures::StreamExt;
use input::{InputBuffer, PromptHistory};
use permissions_ui::{ActivePermissionsPanel, PermissionsAction};
use question_ui::{ActiveQuestionPrompt, QuestionAction};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use render::{
    MarkdownStreamRenderer, format_thinking_lines, format_tool_end_lines, format_turn_summary_line,
    format_user_message_lines, indent_assistant_lines,
};
use sessions::{history_file_path, render_restored_session};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use viewport::{
    ApprovalView, InlineTerminal, PermissionsPanelView, ScreenState, Transcript, theme,
    truncate_to_width,
};

struct TerminalGuard {
    suspended: bool,
    keyboard_enhanced: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, EnableBracketedPaste)?;
        let keyboard_enhanced = matches!(supports_keyboard_enhancement(), Ok(true))
            && crossterm::execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
            .is_ok();
        Ok(Self {
            suspended: false,
            keyboard_enhanced,
        })
    }

    fn suspend(&mut self) {
        if self.suspended {
            return;
        }
        let mut stdout = io::stdout();
        if self.keyboard_enhanced {
            let _ = crossterm::execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = crossterm::execute!(
            stdout,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
        self.suspended = true;
    }

    fn resume(&mut self) -> Result<()> {
        if !self.suspended {
            return Ok(());
        }
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, EnableBracketedPaste)?;
        if self.keyboard_enhanced {
            let _ = crossterm::execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        self.suspended = false;
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if !self.suspended {
            self.suspend();
        }
    }
}

/// Codex/Claude-Code-style `Viewport::Inline` `ratatui` TUI:
/// - Native terminal scrollback (`insert_before`): mouse wheel scroll & drag-to-copy work simultaneously.
/// - Zero-config onboarding (`/connect` for PKCE OAuth or masked API keys, `/disconnect`).
/// - Self-updating model catalog (`~/.cache/baekji/models_cache.json`, 24h background refresh + `/model refresh`).
/// - Interactive `ask_user` tool (TUI-only; headless `-p` keeps pure 4-tool `<1k` contract).
pub async fn run_inline_tui(kernel: &mut AgentKernel, auth_store: &AuthStore) -> Result<()> {
    let mut guard = TerminalGuard::enter()?;
    let mut terminal = InlineTerminal::enter()?;

    let res = tui_loop(&mut terminal, kernel, auth_store, &mut guard).await;
    let _ = terminal.finish_cleanly();
    drop(guard);
    res
}

struct PendingImage {
    label: String,
    path: std::path::PathBuf,
}

struct LastToolCard {
    name: String,
    arg_summary: String,
    is_error: bool,
    duration_ms: u64,
    summary: String,
    preview: Vec<String>,
}

async fn tui_loop(
    terminal: &mut InlineTerminal,
    kernel: &mut AgentKernel,
    auth_store: &AuthStore,
    guard: &mut TerminalGuard,
) -> Result<()> {
    let prefs = UserPreferences::load(UserPreferences::default_path());
    if let Some(theme_name) = prefs.theme.as_deref()
        && let Ok(mode) = theme::ThemeMode::parse(theme_name)
    {
        theme::set_mode(mode);
    }

    let mut transcript = Transcript::default();
    let mut input = InputBuffer::default();
    let mut history = PromptHistory::load(history_file_path());
    let mut queued_prompts: VecDeque<String> = VecDeque::new();

    let include_local = kernel.route().profile_name.starts_with("local")
        || kernel.active_model().provider.starts_with("local");
    let catalog_cfg = kernel.config().catalog.clone();
    let registry = kernel.provider_registry().clone();
    let mut catalog = ModelCatalog::load_local(&catalog_cfg, &registry, include_local);
    sync_kernel_with_catalog(kernel, &catalog);

    let (cat_tx, mut cat_rx) = mpsc::unbounded_channel::<(ModelCatalog, usize, bool)>();
    if catalog.is_stale(catalog_cfg.auto_refresh_hours) {
        spawn_catalog_refresh(
            catalog_cfg.clone(),
            registry.clone(),
            auth_store.clone(),
            include_local,
            false,
            cat_tx.clone(),
        );
    }

    let mut file_index = FileIndex::default();
    let (file_tx, mut file_rx) = mpsc::unbounded_channel::<FileIndex>();
    spawn_file_scan(kernel.cwd().to_path_buf(), file_tx.clone());

    let mut popup: Option<CompletionPopup> = None;
    let mut secret_prompt_provider: Option<String> = None;
    let mut active_permissions: Option<ActivePermissionsPanel> = None;
    let mut show_trace = false;
    let mut expand_tools = false;
    let mut last_tool_card: Option<LastToolCard> = None;
    let mut pending_images: Vec<PendingImage> = Vec::new();
    let mut last_empty_esc: Option<Instant> = None;
    let mut last_empty_ctrl_c: Option<Instant> = None;
    let mut last_assistant_text = String::new();
    let mut status_note = if kernel.is_provider_configured() {
        "Ready".to_string()
    } else {
        "No provider connected — run /connect".to_string()
    };
    let mut events = EventStream::new();
    let mut dirty = true;

    let repo_loc = detect_repo_location(kernel.cwd());
    push_welcome_card(&mut transcript, kernel, auth_store, &catalog, &repo_loc);

    let existing_entries = kernel.session().active_branch_entries();
    let existing_msgs = kernel.session().active_messages();
    if !existing_msgs.is_empty() {
        let max_w = terminal
            .size()
            .ok()
            .map(|sz| sz.width.saturating_sub(8) as usize);
        transcript.push_line(Line::from(Span::styled(
            format!(
                "  ↺ resumed session {} ({} messages · {})",
                &kernel.session().session_id()[..kernel.session().session_id().len().min(8)],
                existing_msgs.len(),
                kernel.active_model().display_with_thinking()
            ),
            Style::default().fg(Color::Green),
        )));
        transcript.push_lines(render_restored_session(&existing_entries, max_w));
        transcript.scroll_to_bottom();
        status_note = format!("Resumed ({} msgs)", existing_msgs.len());
    }

    loop {
        // Drain type-ahead queued prompts automatically once idle.
        if secret_prompt_provider.is_none()
            && active_permissions.is_none()
            && let Some(next_queued) = queued_prompts.pop_front()
        {
            let hdr = build_header_parts(kernel, &catalog, &repo_loc);
            if process_submitted_input(
                terminal,
                &mut transcript,
                kernel,
                auth_store,
                &catalog,
                &catalog_cfg,
                include_local,
                &cat_tx,
                &mut events,
                guard,
                &mut input,
                &mut history,
                &mut queued_prompts,
                &mut secret_prompt_provider,
                &mut active_permissions,
                &file_index,
                &repo_loc,
                &hdr,
                &mut show_trace,
                &mut expand_tools,
                &mut last_tool_card,
                &mut pending_images,
                &mut last_assistant_text,
                &mut status_note,
                &file_tx,
                &next_queued,
            )
            .await?
            {
                break;
            }
            dirty = true;
            continue;
        }

        if dirty {
            let hdr = build_header_parts(kernel, &catalog, &repo_loc);
            let screen = build_idle_screen(
                kernel,
                &transcript,
                &input,
                secret_prompt_provider.as_deref(),
                if active_permissions.is_none() {
                    popup.as_ref()
                } else {
                    None
                },
                active_permissions.as_ref(),
                &hdr,
                show_trace,
                expand_tools,
                queued_prompts.len(),
                &status_note,
            );
            terminal.draw(&mut transcript, &screen)?;
            dirty = false;
        }

        let hint_deadline = match (
            last_empty_ctrl_c.map(|t| t + Duration::from_millis(1500)),
            last_empty_esc.map(|t| t + Duration::from_millis(700)),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let ev = tokio::select! {
            Some((updated_cat, count, manual)) = cat_rx.recv() => {
                catalog = updated_cat;
                sync_kernel_with_catalog(kernel, &catalog);
                if manual {
                    let msg = if count > 0 {
                        format!("Refreshed catalog ({count} remote entries cached)")
                    } else {
                        "Catalog refresh completed (using cached/built-in models)".to_string()
                    };
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✓ {msg}"),
                        Style::default().fg(Color::Green),
                    )));
                    transcript.scroll_to_bottom();
                    status_note = msg;
                }
                if !input.is_empty() && secret_prompt_provider.is_none() {
                    popup = compute_completion(&input, kernel, auth_store, &catalog, &file_index);
                }
                dirty = true;
                continue;
            }
            Some(scanned) = file_rx.recv() => {
                file_index = scanned;
                if !input.is_empty() && secret_prompt_provider.is_none() {
                    popup = compute_completion(&input, kernel, auth_store, &catalog, &file_index);
                    dirty = true;
                }
                continue;
            }
            () = async {
                if let Some(deadline) = hint_deadline {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                }
            }, if hint_deadline.is_some() => {
                if last_empty_ctrl_c.is_some_and(|t| t.elapsed() >= Duration::from_millis(1500)) {
                    last_empty_ctrl_c = None;
                    if status_note.starts_with("Press Ctrl+C again") {
                        status_note = "Ready".into();
                    }
                }
                if last_empty_esc.is_some_and(|t| t.elapsed() >= Duration::from_millis(700)) {
                    last_empty_esc = None;
                    if status_note.starts_with("Press Esc again") {
                        status_note = "Ready".into();
                    }
                }
                dirty = true;
                continue;
            }
            ev_opt = events.next() => {
                let Some(ev_res) = ev_opt else { break; };
                ev_res?
            }
        };

        if matches!(ev, Event::Resize(_, _)) {
            dirty = true;
            continue;
        }
        if let Event::Mouse(m) = ev {
            if handle_mouse_event(&mut transcript, m, &mut status_note) {
                dirty = true;
            }
            continue;
        }

        let hdr = build_header_parts(kernel, &catalog, &repo_loc);

        // Interactive 4-tab Permissions & Sandbox panel (`/permissions`)
        if let Some(ref mut panel) = active_permissions {
            match ev {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    dirty = true;
                    if is_copy_shortcut(key) {
                        status_note = copy_active_selection(&mut transcript)
                            .unwrap_or_else(|| NO_SELECTION_COPY_HINT.into());
                        continue;
                    }
                    let action =
                        panel.handle_key(key, kernel.approval_mode(), kernel.permission_rules());
                    match action {
                        PermissionsAction::Continue => {}
                        PermissionsAction::SetMode(mode) => {
                            kernel.set_approval_mode(mode);
                            save_kernel_preferences(kernel);
                            panel.set_feedback(
                                format!("✓ Approval mode -> {}", mode.as_str()),
                                true,
                            );
                            status_note = format!("Mode: {}", mode.as_str());
                        }
                        PermissionsAction::AddRule {
                            kind,
                            pattern,
                            local,
                        } => match kernel.add_permission_rule(kind, &pattern, local) {
                            Ok((true, path)) => {
                                panel.set_feedback(
                                    format!(
                                        "✓ Added [{kind}] `{pattern}` ({})",
                                        if local { "local" } else { "global" }
                                    ),
                                    true,
                                );
                                status_note = format!("Saved {kind} rule -> {}", path.display());
                            }
                            Ok((false, _)) => {
                                panel.set_feedback(
                                    format!("Already present: [{kind}] `{pattern}`"),
                                    true,
                                );
                            }
                            Err(e) => {
                                panel.set_feedback(format!("✗ {e}"), false);
                            }
                        },
                        PermissionsAction::RemoveRule { pattern, local } => {
                            let res = match kernel.remove_permission_rule(&pattern, local) {
                                Ok((true, path)) => Ok((true, path)),
                                Ok((false, _)) => kernel.remove_permission_rule(&pattern, !local),
                                Err(e) => Err(e),
                            };
                            match res {
                                Ok((true, path)) => {
                                    panel.set_feedback(format!("✓ Removed `{pattern}`"), true);
                                    status_note = format!("Updated {}", path.display());
                                }
                                Ok((false, _)) => {
                                    panel.set_feedback(
                                        format!("✗ Not found in permissions.yaml: `{pattern}`"),
                                        false,
                                    );
                                }
                                Err(e) => {
                                    panel.set_feedback(format!("✗ {e}"), false);
                                }
                            }
                        }
                        PermissionsAction::Close => {
                            active_permissions = None;
                            let r = kernel.permission_rules();
                            status_note = format!(
                                "Permissions saved ({} allow / {} ask / {} deny)",
                                r.allow.len(),
                                r.ask.len(),
                                r.deny.len()
                            );
                        }
                    }
                }
                Event::Resize(_, _) => {
                    dirty = true;
                }
                _ => {}
            }
            continue;
        }

        // Masked API key entry mode (`/connect <api-provider>`)
        if let Some(prov) = secret_prompt_provider.clone() {
            match ev {
                Event::Paste(pasted) => {
                    input.insert_str(pasted.trim());
                    dirty = true;
                }
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    dirty = true;
                    if is_copy_shortcut(key) {
                        status_note = copy_active_selection(&mut transcript)
                            .unwrap_or_else(|| NO_SELECTION_COPY_HINT.into());
                        continue;
                    }
                    if is_plain_ctrl_c(key) {
                        input.clear();
                        secret_prompt_provider = None;
                        status_note = format!("Cancelled /connect {prov}");
                        continue;
                    }
                    match key.code {
                        KeyCode::Esc => {
                            input.clear();
                            secret_prompt_provider = None;
                            status_note = format!("Cancelled /connect {prov}");
                        }
                        KeyCode::Enter => {
                            let raw_key = input.take_text();
                            let trimmed_key = raw_key.trim();
                            secret_prompt_provider = None;
                            if trimmed_key.is_empty() {
                                status_note = "Empty API key ignored".into();
                            } else {
                                match auth_store.set_api_key(&prov, trimmed_key) {
                                    Ok(()) => {
                                        let msg = activate_newly_connected_provider(
                                            kernel, &catalog, &prov,
                                        )
                                        .await;
                                        transcript.push_line(Line::from(Span::styled(
                                            format!("  ✓ connected '{prov}' (saved 0600) — {msg}"),
                                            Style::default().fg(Color::Green),
                                        )));
                                        transcript.scroll_to_bottom();
                                        status_note = format!("Connected {prov}");
                                        spawn_catalog_refresh(
                                            catalog_cfg.clone(),
                                            registry.clone(),
                                            auth_store.clone(),
                                            include_local,
                                            false,
                                            cat_tx.clone(),
                                        );
                                    }
                                    Err(e) => {
                                        let msg = format!("Failed to save key for {prov}: {e}");
                                        transcript.push_line(Line::from(Span::styled(
                                            format!("  ✗ {msg}"),
                                            Style::default().fg(Color::Red),
                                        )));
                                        transcript.scroll_to_bottom();
                                        status_note = msg;
                                    }
                                }
                            }
                        }
                        KeyCode::Backspace => input.backspace(),
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            input.clear();
                        }
                        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                            input.insert_char(c);
                        }
                        _ => {}
                    }
                }
                Event::Resize(_, _) => {
                    dirty = true;
                }
                _ => {}
            }
            continue;
        }

        match ev {
            Event::Paste(pasted) => {
                if pasted.is_empty() {
                    status_note = attach_clipboard_image(&mut input, &mut pending_images);
                } else {
                    input.insert_str(&pasted);
                    popup = compute_completion(&input, kernel, auth_store, &catalog, &file_index);
                }
                dirty = true;
            }
            Event::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    continue;
                }
                dirty = true;
                match handle_popup_key(&mut popup, &mut input, key) {
                    PopupKeyOutcome::Ignored => {}
                    PopupKeyOutcome::Navigated | PopupKeyOutcome::Dismissed => continue,
                    PopupKeyOutcome::Applied => {
                        popup =
                            compute_completion(&input, kernel, auth_store, &catalog, &file_index);
                        continue;
                    }
                    PopupKeyOutcome::SubmitNow(text) => {
                        if process_submitted_input(
                            terminal,
                            &mut transcript,
                            kernel,
                            auth_store,
                            &catalog,
                            &catalog_cfg,
                            include_local,
                            &cat_tx,
                            &mut events,
                            guard,
                            &mut input,
                            &mut history,
                            &mut queued_prompts,
                            &mut secret_prompt_provider,
                            &mut active_permissions,
                            &file_index,
                            &repo_loc,
                            &hdr,
                            &mut show_trace,
                            &mut expand_tools,
                            &mut last_tool_card,
                            &mut pending_images,
                            &mut last_assistant_text,
                            &mut status_note,
                            &file_tx,
                            &text,
                        )
                        .await?
                        {
                            break;
                        }
                        continue;
                    }
                }
                match handle_idle_key(&mut input, &mut history, key) {
                    IdleAction::Continue => {
                        transcript.clear_selection();
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        popup =
                            compute_completion(&input, kernel, auth_store, &catalog, &file_index);
                    }
                    IdleAction::ScrollUp(n) => {
                        transcript.scroll_up(n);
                    }
                    IdleAction::ScrollDown(n) => {
                        transcript.scroll_down(n);
                    }
                    IdleAction::CopySelection => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        status_note = copy_active_selection(&mut transcript)
                            .unwrap_or_else(|| NO_SELECTION_COPY_HINT.into());
                    }
                    IdleAction::CtrlC => {
                        last_empty_esc = None;
                        popup = None;
                        if let Some(msg) = copy_active_selection(&mut transcript) {
                            status_note = msg;
                            last_empty_ctrl_c = None;
                        } else if !input.is_empty() {
                            input.clear();
                            history.reset_nav();
                            pending_images.clear();
                            last_empty_ctrl_c = None;
                            status_note = "Cleared input (press Ctrl+C twice to exit)".into();
                        } else if last_empty_ctrl_c
                            .is_some_and(|t| t.elapsed() <= CTRL_C_DOUBLE_TAP_WINDOW)
                        {
                            break;
                        } else {
                            last_empty_ctrl_c = Some(Instant::now());
                            status_note = "Press Ctrl+C again to exit (or Ctrl+D)".into();
                        }
                    }
                    IdleAction::EscEmpty => {
                        last_empty_ctrl_c = None;
                        if transcript.has_selection() {
                            transcript.clear_selection();
                            last_empty_esc = None;
                            continue;
                        }
                        let is_double = last_empty_esc
                            .is_some_and(|t| t.elapsed() <= Duration::from_millis(700));
                        if is_double {
                            last_empty_esc = None;
                            let max_w = terminal
                                .size()
                                .ok()
                                .map(|sz| sz.width.saturating_sub(8) as usize);
                            status_note = perform_rewind(
                                kernel,
                                &mut transcript,
                                &mut input,
                                auth_store,
                                &catalog,
                                &repo_loc,
                                max_w,
                            )
                            .await?;
                        } else {
                            last_empty_esc = Some(Instant::now());
                            status_note = "Press Esc again to rewind last turn".into();
                        }
                    }
                    IdleAction::CycleThinking => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        popup = None;
                        status_note = cycle_thinking_level(kernel, &catalog);
                    }
                    IdleAction::ToggleTrace => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        show_trace = !show_trace;
                        status_note = if show_trace {
                            "Thinking trace: ON".into()
                        } else {
                            "Thinking trace: OFF".into()
                        };
                    }
                    IdleAction::ToggleToolExpand => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        expand_tools = !expand_tools;
                        if expand_tools
                            && let Some(card) = &last_tool_card
                            && !card.preview.is_empty()
                        {
                            transcript.push_lines(format_tool_end_lines(
                                &card.name,
                                &card.arg_summary,
                                card.is_error,
                                card.duration_ms,
                                &card.summary,
                                &card.preview,
                                true,
                            ));
                            transcript.scroll_to_bottom();
                        }
                        status_note = if expand_tools {
                            "Tool output expand: ON (Ctrl+O)".into()
                        } else {
                            "Tool output expand: OFF (compact)".into()
                        };
                    }
                    IdleAction::PasteClipboardImage => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        status_note = attach_clipboard_image(&mut input, &mut pending_images);
                    }
                    IdleAction::ClearScreen => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        terminal.clear_all(&mut transcript)?;
                        push_welcome_card(&mut transcript, kernel, auth_store, &catalog, &repo_loc);
                        status_note = "Cleared viewport".into();
                    }
                    IdleAction::Quit => break,
                    IdleAction::Submit(text) => {
                        last_empty_esc = None;
                        last_empty_ctrl_c = None;
                        popup = None;
                        if process_submitted_input(
                            terminal,
                            &mut transcript,
                            kernel,
                            auth_store,
                            &catalog,
                            &catalog_cfg,
                            include_local,
                            &cat_tx,
                            &mut events,
                            guard,
                            &mut input,
                            &mut history,
                            &mut queued_prompts,
                            &mut secret_prompt_provider,
                            &mut active_permissions,
                            &file_index,
                            &repo_loc,
                            &hdr,
                            &mut show_trace,
                            &mut expand_tools,
                            &mut last_tool_card,
                            &mut pending_images,
                            &mut last_assistant_text,
                            &mut status_note,
                            &file_tx,
                            &text,
                        )
                        .await?
                        {
                            break;
                        }
                    }
                }
            }
            Event::Resize(_, _) => {
                dirty = true;
            }
            _ => {}
        }
    }
    Ok(())
}

struct HeaderParts {
    model: String,
    thinking: String,
    thinking_supported: bool,
    right: String,
}

fn build_header_parts(kernel: &AgentKernel, catalog: &ModelCatalog, repo_loc: &str) -> HeaderParts {
    let m = kernel.active_model();
    let supported = catalog.supported_thinking_levels(&m.provider, &m.model_id);
    let model = if kernel.is_provider_configured() {
        format!("{}/{}", m.provider, m.model_id)
    } else {
        "not connected (/connect)".to_string()
    };
    let (thinking, thinking_supported) = if supported.is_empty() {
        ("thinking: n/a".to_string(), false)
    } else {
        let lvl = m.thinking.map(|t| t.as_str()).unwrap_or("default");
        (format!("thinking: {lvl}"), true)
    };
    let profile = kernel.route().profile_name.as_str();
    let right = if matches!(profile, "default" | "canonical") {
        repo_loc.to_string()
    } else {
        format!("{repo_loc} · {profile}")
    };
    HeaderParts {
        model,
        thinking,
        thinking_supported,
        right,
    }
}

fn cycle_thinking_level(kernel: &mut AgentKernel, catalog: &ModelCatalog) -> String {
    let m = kernel.active_model().clone();
    let supported = catalog.supported_thinking_levels(&m.provider, &m.model_id);
    if supported.is_empty() {
        return format!("{} does not support thinking", m.model_id);
    }
    let next_idx = match m
        .thinking
        .and_then(|cur| supported.iter().position(|&l| l == cur))
    {
        Some(idx) => (idx + 1) % supported.len(),
        None => 0,
    };
    let next = supported[next_idx];
    kernel.set_thinking_level(Some(next));
    save_kernel_preferences(kernel);
    format!("Thinking -> {}", next.as_str())
}

pub(crate) fn sync_kernel_with_catalog(kernel: &mut AgentKernel, catalog: &ModelCatalog) {
    let m = kernel.active_model().clone();
    if let Some(ctx) = catalog.context_window_for(&m.provider, &m.model_id) {
        kernel.set_context_budget(ctx);
    }
    if let Some(vis) = catalog.supports_vision_for(&m.provider, &m.model_id) {
        kernel.set_supports_vision(vis);
    }
    let supported = catalog.supported_thinking_levels(&m.provider, &m.model_id);
    if supported.is_empty() {
        kernel.set_thinking_level(None);
    } else if m.thinking.is_none() || m.thinking.is_some_and(|cur| !supported.contains(&cur)) {
        kernel.set_thinking_level(catalog.default_thinking_for(&m.provider, &m.model_id));
    }
}

async fn activate_newly_connected_provider(
    kernel: &mut AgentKernel,
    catalog: &ModelCatalog,
    provider: &str,
) -> String {
    if let Some(first) = catalog.models.iter().find(|m| m.provider == provider) {
        let spec = first.canonical_key();
        if kernel.switch_model(&spec).await.is_ok() {
            kernel.set_thinking_level(first.default_thinking);
            kernel.set_context_budget(first.context_window);
            if let Some(vis) = first.supports_vision {
                kernel.set_supports_vision(vis);
            }
            save_kernel_preferences(kernel);
            return format!("active model set to {spec}");
        }
    }
    format!("ready (use `/model {provider}/` to pick a model)")
}

fn spawn_file_scan(cwd: std::path::PathBuf, tx: mpsc::UnboundedSender<FileIndex>) {
    tokio::task::spawn_blocking(move || {
        let idx = FileIndex::scan(&cwd);
        let _ = tx.send(idx);
    });
}

fn spawn_catalog_refresh(
    cfg: baekji_protocol::CatalogConfig,
    registry: baekji_providers::ProviderRegistry,
    auth: AuthStore,
    include_local: bool,
    manual: bool,
    tx: mpsc::UnboundedSender<(ModelCatalog, usize, bool)>,
) {
    tokio::spawn(async move {
        if let Ok((cat, count)) =
            ModelCatalog::refresh_remote(&cfg, &registry, &auth, include_local).await
        {
            let _ = tx.send((cat, count, manual));
        } else if manual {
            let fallback = ModelCatalog::load_local(&cfg, &registry, include_local);
            let _ = tx.send((fallback, 0, true));
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn process_submitted_input(
    terminal: &mut InlineTerminal,
    transcript: &mut Transcript,
    kernel: &mut AgentKernel,
    auth_store: &AuthStore,
    catalog: &ModelCatalog,
    catalog_cfg: &baekji_protocol::CatalogConfig,
    include_local: bool,
    cat_tx: &mpsc::UnboundedSender<(ModelCatalog, usize, bool)>,
    events: &mut EventStream,
    guard: &mut TerminalGuard,
    input: &mut InputBuffer,
    history: &mut PromptHistory,
    queued_prompts: &mut VecDeque<String>,
    secret_prompt_provider: &mut Option<String>,
    active_permissions: &mut Option<ActivePermissionsPanel>,
    file_index: &FileIndex,
    repo_loc: &str,
    hdr: &HeaderParts,
    show_trace: &mut bool,
    expand_tools: &mut bool,
    last_tool_card: &mut Option<LastToolCard>,
    pending_images: &mut Vec<PendingImage>,
    last_assistant_text: &mut String,
    status_note: &mut String,
    file_tx: &mpsc::UnboundedSender<FileIndex>,
    text: &str,
) -> Result<bool> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    history.push(trimmed.to_string());

    if let Some(shell_cmd) = trimmed.strip_prefix('!') {
        run_user_shell_escape(transcript, kernel.cwd(), shell_cmd.trim())?;
        *status_note = format!("Ran shell: {}", shell_cmd.trim());
        return Ok(false);
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("/skill:") {
        let (clean_cmd, preserved_trailing) = split_slash_command_and_trailing(trimmed);
        let outcome = handle_slash_command(
            terminal,
            transcript,
            kernel,
            auth_store,
            catalog,
            events,
            &hdr.model,
            &hdr.thinking,
            hdr.thinking_supported,
            &hdr.right,
            *show_trace,
            last_assistant_text,
            &clean_cmd,
        )
        .await?;
        let restore_trailing = !preserved_trailing.is_empty()
            && !matches!(
                outcome,
                SlashOutcome::Quit
                    | SlashOutcome::PromptApiKey { .. }
                    | SlashOutcome::RewindLastTurn
            );
        match outcome {
            SlashOutcome::Quit => return Ok(true),
            SlashOutcome::ToggleTrace => {
                *show_trace = !*show_trace;
                *status_note = if *show_trace {
                    "Thinking trace: ON".into()
                } else {
                    "Thinking trace: OFF".into()
                };
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {status_note}"),
                    Style::default().fg(Color::DarkGray),
                )));
                transcript.scroll_to_bottom();
            }
            SlashOutcome::ToggleMouse => {
                let enabled = terminal.toggle_mouse_capture()?;
                *status_note = if enabled {
                    "Mouse scroll & drag-copy: ON".into()
                } else {
                    "Mouse capture: OFF (raw terminal selection)".into()
                };
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {status_note}"),
                    Style::default().fg(Color::DarkGray),
                )));
                transcript.scroll_to_bottom();
            }
            SlashOutcome::SetTheme(mode) => {
                theme::set_mode(mode);
                save_kernel_preferences(kernel);
                transcript.push_line(Line::from(Span::styled(
                    format!("  ✓ color theme -> {}", mode.as_str()),
                    Style::default().fg(theme::green()),
                )));
                transcript.scroll_to_bottom();
                *status_note = format!("Theme: {}", mode.as_str());
            }
            SlashOutcome::RewindLastTurn => {
                let max_w = terminal
                    .size()
                    .ok()
                    .map(|sz| sz.width.saturating_sub(8) as usize);
                *status_note = perform_rewind(
                    kernel, transcript, input, auth_store, catalog, repo_loc, max_w,
                )
                .await?;
            }
            SlashOutcome::NewSession { initial_prompt } => {
                let had_messages = !kernel.session().active_messages().is_empty();
                let session_id = if had_messages {
                    kernel.reset_session(new_session_path(kernel.cwd())).await?
                } else {
                    kernel.session().session_id()
                };
                let short_id = &session_id[..session_id.len().min(8)];
                terminal.clear_all(transcript)?;
                last_assistant_text.clear();
                *last_tool_card = None;
                pending_images.clear();
                queued_prompts.clear();
                push_welcome_card(transcript, kernel, auth_store, catalog, repo_loc);
                let banner = if had_messages {
                    format!("  ✓ started new session {short_id} (previous saved for /resume)")
                } else {
                    format!("  ✓ session already fresh ({short_id})")
                };
                transcript.push_line(Line::from(Span::styled(
                    banner,
                    Style::default()
                        .fg(theme::green())
                        .add_modifier(Modifier::BOLD),
                )));
                transcript.scroll_to_bottom();
                spawn_file_scan(kernel.cwd().to_path_buf(), file_tx.clone());
                *status_note = if had_messages {
                    format!("New session {short_id}")
                } else {
                    "Ready".into()
                };
                if let Some(prompt) = initial_prompt {
                    queued_prompts.push_back(prompt);
                }
            }
            SlashOutcome::PasteClipboardImage => {
                *status_note = attach_clipboard_image(input, pending_images);
            }
            SlashOutcome::ClearScreen => {
                terminal.clear_all(transcript)?;
                push_welcome_card(transcript, kernel, auth_store, catalog, repo_loc);
                *status_note = "Cleared viewport".into();
            }
            SlashOutcome::RefreshCatalog => {
                *status_note = "Refreshing model catalog...".into();
                transcript.push_line(Line::from(Span::styled(
                    "  ↻ Fetching latest models from models.dev & connected providers...",
                    Style::default().fg(Color::Cyan),
                )));
                transcript.scroll_to_bottom();
                spawn_catalog_refresh(
                    catalog_cfg.clone(),
                    kernel.provider_registry().clone(),
                    auth_store.clone(),
                    include_local,
                    true,
                    cat_tx.clone(),
                );
            }
            SlashOutcome::OpenPermissionsPanel { local } => {
                let backend = baekji_tools::detect_sandbox_backend();
                *active_permissions = Some(ActivePermissionsPanel::new(
                    kernel.approval_mode(),
                    local,
                    backend,
                ));
                *status_note =
                    "Permissions panel (←/→ Tab · ↑/↓ move · s scope · Esc close)".into();
            }
            SlashOutcome::PromptApiKey { provider } => {
                input.clear();
                *secret_prompt_provider = Some(provider.clone());
                *status_note = format!("Enter API key for {provider} (masked)");
            }
            SlashOutcome::ConnectOAuth { device_code } => {
                terminal.suspend_for_external_io()?;
                guard.suspend();
                println!("\n[baekji /connect] Starting official OpenAI PKCE OAuth login...");
                let pkce = OpenAiPkceClient::new(kernel.config().oauth.clone(), auth_store.clone());
                let res = if device_code {
                    pkce.login_device_code().await
                } else {
                    pkce.login_browser().await
                };
                guard.resume()?;
                terminal.resume_after_external_io()?;
                match res {
                    Ok(creds) => {
                        let msg =
                            activate_newly_connected_provider(kernel, catalog, "openai-codex")
                                .await;
                        let acct = &creds.account_id[..creds.account_id.len().min(8)];
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✓ openai-codex OAuth connected (account {acct}…) — {msg}"),
                            Style::default().fg(Color::Green),
                        )));
                        transcript.scroll_to_bottom();
                        *status_note = "Connected openai-codex".into();
                    }
                    Err(e) => {
                        let msg = format!("OpenAI OAuth login failed: {e}");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ {msg}"),
                            Style::default().fg(Color::Red),
                        )));
                        transcript.scroll_to_bottom();
                        *status_note = msg;
                    }
                }
            }
            SlashOutcome::Note(n) => *status_note = n,
        }
        if restore_trailing {
            let cur = input.text();
            if cur.is_empty() {
                input.set_text(&preserved_trailing);
            } else {
                input.set_text(&format!("{preserved_trailing}{cur}"));
            }
        }
        return Ok(false);
    }

    let wire_prompt = expand_pending_image_tokens(trimmed, pending_images);
    let (note, final_text, should_quit) = run_agent_turn(
        terminal,
        transcript,
        kernel,
        auth_store,
        catalog,
        file_index,
        events,
        input,
        queued_prompts,
        hdr,
        show_trace,
        expand_tools,
        last_tool_card,
        last_assistant_text,
        trimmed,
        &wire_prompt,
    )
    .await?;
    *status_note = note;
    if !final_text.is_empty() {
        *last_assistant_text = final_text;
    }
    spawn_file_scan(kernel.cwd().to_path_buf(), file_tx.clone());
    Ok(should_quit)
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_turn(
    terminal: &mut InlineTerminal,
    transcript: &mut Transcript,
    kernel: &mut AgentKernel,
    auth_store: &AuthStore,
    catalog: &ModelCatalog,
    file_index: &FileIndex,
    events: &mut EventStream,
    input: &mut InputBuffer,
    queued_prompts: &mut VecDeque<String>,
    hdr: &HeaderParts,
    show_trace: &mut bool,
    expand_tools: &mut bool,
    last_tool_card: &mut Option<LastToolCard>,
    last_assistant_text: &str,
    display_text: &str,
    wire_prompt: &str,
) -> Result<(String, String, bool)> {
    transcript.push_lines(format_user_message_lines(display_text));
    transcript.scroll_to_bottom();

    let (ctx_badge, ctx_warn) = format_ctx_badge(kernel);
    let cost_badge = kernel.cache_meter().format_cost_badge();
    let cache_badge = kernel.cache_meter().format_badge();
    let verify_badge = kernel.verify_state().format_badge();
    let active_provider = kernel.active_model().provider.clone();
    let active_model_id = kernel.active_model().model_id.clone();
    let active_thinking = kernel.active_model().thinking;
    let supported_levels = catalog.supported_thinking_levels(&active_provider, &active_model_id);
    let approval_mode = kernel.approval_mode();
    let skills: Vec<(String, String)> = kernel
        .skills()
        .list()
        .into_iter()
        .map(|s| (s.name.clone(), s.description.clone()))
        .collect();

    let cancel = CancellationToken::new();
    let (dtx, mut drx) = mpsc::unbounded_channel();
    let (atx, mut arx) = mpsc::unbounded_channel::<ApprovalRequest>();
    let (qtx, mut qrx) = mpsc::unbounded_channel::<UserQuestionRequest>();
    kernel.set_approval_sender(Some(atx));
    kernel.enable_interactive_ask_user(qtx);

    let mut md = MarkdownStreamRenderer::default();
    if let Ok(sz) = terminal.size() {
        md.set_max_width(sz.width.saturating_sub(8) as usize);
    }
    let mut assistant_started = false;
    let mut active_tools: HashMap<String, (String, String)> = HashMap::new();
    let mut pending_approval: Option<ApprovalRequest> = None;
    let mut pending_question: Option<ActiveQuestionPrompt> = None;
    let mut busy_popup: Option<CompletionPopup> = None;
    let mut should_quit = false;
    let mut thinking_buf = String::new();
    let mut thinking_chars: usize = 0;
    let mut live_headline = "Thinking...".to_string();
    let mut busy_toast = TransientToast::default();
    let mut last_busy_ctrl_c: Option<Instant> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut spinner_tick = 0usize;
    let started = Instant::now();

    let report = {
        let run_fut = kernel.run_prompt(wire_prompt, dtx, None, cancel.clone());
        tokio::pin!(run_fut);

        loop {
            let now = Instant::now();
            let elapsed = started.elapsed().as_secs_f64();
            let live_preview = md.live_table_preview();
            let live_tail = md.pending_tail().to_string();
            let q_part = if queued_prompts.is_empty() {
                String::new()
            } else {
                format!(" | queued: {}", queued_prompts.len())
            };
            let toast_part = busy_toast
                .active(now)
                .map(|m| format!(" · {m}"))
                .unwrap_or_default();
            let scroll_part = transcript
                .scroll_badge()
                .map(|b| format!(" · {b}"))
                .unwrap_or_default();
            let status_left = format!(
                "Running {elapsed:.1}s{q_part}{toast_part}{scroll_part} · {ctx_badge} · {cost_badge} · {cache_badge} · {verify_badge}"
            );
            let status_right = if pending_question.is_some() {
                "↑↓ move · Enter select · Esc cancel".to_string()
            } else if pending_approval.is_some() {
                "y Allow once · a Always allow · n/Esc Deny".to_string()
            } else {
                format!(
                    "Esc cancel · Ctrl+T trace:{} · / commands work live",
                    if *show_trace { "on" } else { "off" }
                )
            };
            let screen = ScreenState {
                header_model: hdr.model.clone(),
                header_thinking: hdr.thinking.clone(),
                header_thinking_supported: hdr.thinking_supported,
                header_right: hdr.right.clone(),
                status_left,
                status_right,
                status_warn: ctx_warn || pending_approval.is_some(),
                busy: true,
                queued_count: queued_prompts.len(),
                spinner_tick,
                live_headline: live_headline.clone(),
                live_preview: &live_preview,
                live_tail,
                input,
                secret_prompt_provider: None,
                completion: if pending_question.is_none() && pending_approval.is_none() {
                    busy_popup.as_ref()
                } else {
                    None
                },
                pending_question: pending_question.as_ref(),
                pending_approval: pending_approval.as_ref().map(|r| ApprovalView {
                    tool_name: r.tool_name.as_str(),
                    summary: r.summary.as_str(),
                    reason: r.reason.as_deref(),
                    suggested_prefix: r.suggested_prefix.as_deref(),
                }),
                permissions_panel: None,
            };
            terminal.draw(transcript, &screen)?;

            tokio::select! {
                res = &mut run_fut => break res,
                _ = tick.tick() => {
                    spinner_tick = spinner_tick.wrapping_add(1);
                }
                Some(qreq) = qrx.recv(), if pending_question.is_none() => {
                    transcript.push_lines(indent_assistant_lines(md.flush(), &mut assistant_started));
                    live_headline = "Waiting for your answer...".into();
                    busy_popup = None;
                    pending_question = Some(ActiveQuestionPrompt::new(qreq));
                }
                Some(req) = arx.recv(), if pending_approval.is_none() => {
                    transcript.push_lines(indent_assistant_lines(md.flush(), &mut assistant_started));
                    live_headline = format!("Awaiting approval for {}...", req.tool_name);
                    busy_popup = None;
                    pending_approval = Some(req);
                }
                Some(delta) = drx.recv() => {
                    match delta {
                        StreamDelta::TextDelta(t) => {
                            if !thinking_buf.is_empty() && *show_trace {
                                let lines = format_thinking_lines(&std::mem::take(&mut thinking_buf));
                                transcript.push_lines(lines);
                            } else {
                                thinking_buf.clear();
                            }
                            live_headline = "Streaming response...".into();
                            let committed = md.push_delta(&t);
                            transcript.push_lines(indent_assistant_lines(committed, &mut assistant_started));
                        }
                        StreamDelta::ThinkingDelta(t) => {
                            thinking_chars += t.chars().count();
                            if *show_trace {
                                thinking_buf.push_str(&t);
                                if let Some(pos) = thinking_buf.rfind('\n') {
                                    let complete = thinking_buf[..pos].to_string();
                                    thinking_buf = thinking_buf[pos + 1..].to_string();
                                    transcript.push_lines(format_thinking_lines(&complete));
                                }
                            }
                            if active_tools.is_empty() {
                                live_headline = format!("Thinking ({thinking_chars} chars)...");
                            }
                        }
                        StreamDelta::ToolExecStart { id, name, summary, .. } => {
                            transcript.push_lines(indent_assistant_lines(md.flush(), &mut assistant_started));
                            assistant_started = false;
                            live_headline = format!("Running {name}: {summary}");
                            active_tools.insert(id, (name, summary));
                        }
                        StreamDelta::ToolExecEnd {
                            id,
                            name,
                            is_error,
                            duration_ms,
                            summary,
                            preview,
                        } => {
                            let arg_summary = active_tools
                                .remove(&id)
                                .map(|(_, s)| s)
                                .unwrap_or_default();
                            let card = format_tool_end_lines(
                                &name,
                                &arg_summary,
                                is_error,
                                duration_ms,
                                &summary,
                                &preview,
                                *expand_tools,
                            );
                            *last_tool_card = Some(LastToolCard {
                                name,
                                arg_summary,
                                is_error,
                                duration_ms,
                                summary,
                                preview,
                            });
                            transcript.push_lines(card);
                            if let Some((_, (n, s))) = active_tools.iter().next() {
                                live_headline = format!("Running {n}: {s}");
                            } else {
                                live_headline = "Thinking...".into();
                            }
                        }
                        StreamDelta::BackgroundNotice(msg) => {
                            transcript.push_lines(md.flush());
                            let first = msg.lines().next().unwrap_or("");
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ⇄ [bg-push] {first}"),
                                Style::default()
                                    .fg(Color::Magenta)
                                    .add_modifier(Modifier::BOLD),
                            )));
                        }
                        StreamDelta::Status(s) => {
                            live_headline = s.clone();
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ℹ {s}"),
                                Style::default().fg(Color::DarkGray),
                            )));
                        }
                        StreamDelta::ToolCallStart { name, .. } => {
                            if active_tools.is_empty() {
                                live_headline = format!("Preparing {name}...");
                            }
                        }
                        StreamDelta::ToolCallDelta { .. } => {}
                    }
                }
                Some(Ok(ev)) = events.next() => {
                    match ev {
                        Event::Paste(pasted) => {
                            if let Some(ref mut q) = pending_question {
                                q.insert_paste(&pasted);
                            } else if pending_approval.is_none() {
                                input.insert_str(&pasted);
                            }
                        }
                        Event::Key(k) => {
                            if k.kind == KeyEventKind::Release {
                                continue;
                            }
                            let key_now = Instant::now();
                            // Copy shortcut (`Ctrl+Shift+C`) NEVER cancels a running turn or modal.
                            if is_copy_shortcut(k) {
                                let msg = copy_active_selection(transcript)
                                    .unwrap_or_else(|| NO_SELECTION_COPY_HINT.into());
                                busy_toast.set(msg, key_now);
                                last_busy_ctrl_c = None;
                                continue;
                            }
                            // Plain `Ctrl+C` with an active selection copies instead of cancelling
                            // (protects legacy terminals/tmux where `Ctrl+Shift+C` sends 0x03).
                            if is_plain_ctrl_c(k)
                                && let Some(msg) = copy_active_selection(transcript)
                            {
                                busy_toast.set(msg, key_now);
                                last_busy_ctrl_c = None;
                                continue;
                            }
                            // `Esc` clears an active drag highlight first before cancelling.
                            if k.code == KeyCode::Esc && transcript.has_selection() {
                                transcript.clear_selection();
                                last_busy_ctrl_c = None;
                                continue;
                            }
                            if let Some(ref mut q) = pending_question {
                                match q.handle_key(k) {
                                    QuestionAction::Continue => {}
                                    QuestionAction::Submitted(answers) => {
                                        for a in &answers {
                                            let mut vals = a.selected.clone();
                                            if let Some(c) = &a.custom_text
                                                && !c.trim().is_empty()
                                            {
                                                vals.push(c.trim().to_string());
                                            }
                                            transcript.push_line(Line::from(vec![
                                                Span::styled(
                                                    "  ? ",
                                                    Style::default()
                                                        .fg(theme::accent())
                                                        .add_modifier(Modifier::BOLD),
                                                ),
                                                Span::styled(
                                                    format!("{} → ", a.question),
                                                    Style::default().fg(theme::muted()),
                                                ),
                                                Span::styled(
                                                    vals.join(", "),
                                                    Style::default().fg(theme::green()),
                                                ),
                                            ]));
                                        }
                                        pending_question = None;
                                        live_headline = "Resuming with your answer...".into();
                                    }
                                    QuestionAction::Cancelled => {
                                        transcript.push_line(Line::from(Span::styled(
                                            "  ✗ question cancelled",
                                            Style::default().fg(theme::red()),
                                        )));
                                        pending_question = None;
                                        live_headline = "Continuing...".into();
                                    }
                                }
                                continue;
                            }
                            if let Some(ref cur_req) = pending_approval {
                                let allow_always_enabled = cur_req.suggested_prefix.is_some()
                                    || cur_req.tool_name != "bash";
                                let decision = match k.code {
                                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                                        Some((ApprovalDecision::AllowOnce, false))
                                    }
                                    KeyCode::Char('a') | KeyCode::Char('A')
                                        if allow_always_enabled =>
                                    {
                                        Some((ApprovalDecision::AllowAlways, false))
                                    }
                                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                                        last_busy_ctrl_c = None;
                                        Some((ApprovalDecision::Deny, false))
                                    }
                                    _ if is_plain_ctrl_c(k) => {
                                        if last_busy_ctrl_c.is_some_and(|t| {
                                            key_now.saturating_duration_since(t)
                                                <= CTRL_C_DOUBLE_TAP_WINDOW
                                        }) {
                                            last_busy_ctrl_c = None;
                                            Some((ApprovalDecision::Deny, true))
                                        } else {
                                            last_busy_ctrl_c = Some(key_now);
                                            busy_toast.set(
                                                "Press Ctrl+C again to cancel (or n/Esc to deny)",
                                                key_now,
                                            );
                                            None
                                        }
                                    }
                                    _ => None,
                                };
                                if let Some((dec, cancel_turn)) = decision
                                    && let Some(req) = pending_approval.take()
                                {
                                    let (sym, label, color) = match dec {
                                        ApprovalDecision::AllowOnce => {
                                            ("✓", "approved once".to_string(), theme::green())
                                        }
                                        ApprovalDecision::AllowAlways => {
                                            let msg = match &req.suggested_prefix {
                                                Some(p) => format!("always allowed `{p}`"),
                                                None => "allowed for session".to_string(),
                                            };
                                            ("✓", msg, theme::accent())
                                        }
                                        ApprovalDecision::Deny => {
                                            ("✗", "denied".to_string(), theme::red())
                                        }
                                    };
                                    transcript.push_line(Line::from(Span::styled(
                                        format!("  {sym} {label}: {} ({})", req.tool_name, req.summary),
                                        Style::default().fg(color),
                                    )));
                                    let _ = req.respond.send(dec);
                                    if cancel_turn {
                                        cancel.cancel();
                                        queued_prompts.clear();
                                        live_headline = "Cancelling active turn...".into();
                                    } else {
                                        live_headline = format!("Running {}...", req.tool_name);
                                    }
                                }
                                continue;
                            }

                            // Allow live `/` completion popup while streaming
                            let submitted_busy = match handle_popup_key(&mut busy_popup, input, k) {
                                PopupKeyOutcome::Navigated | PopupKeyOutcome::Dismissed => continue,
                                PopupKeyOutcome::Applied => {
                                    busy_popup = if input.text().starts_with('/') {
                                        completion::compute_completion_with_state(
                                            input,
                                            catalog,
                                            auth_store,
                                            &active_provider,
                                            &active_model_id,
                                            active_thinking,
                                            &supported_levels,
                                            approval_mode,
                                            &skills,
                                            file_index,
                                        )
                                    } else {
                                        None
                                    };
                                    continue;
                                }
                                PopupKeyOutcome::SubmitNow(text) => Some(text),
                                PopupKeyOutcome::Ignored => {
                                    if k.code == KeyCode::Char('t')
                                        && k.modifiers.contains(KeyModifiers::CONTROL)
                                    {
                                        *show_trace = !*show_trace;
                                        last_busy_ctrl_c = None;
                                        None
                                    } else if k.code == KeyCode::Char('o')
                                        && k.modifiers.contains(KeyModifiers::CONTROL)
                                    {
                                        *expand_tools = !*expand_tools;
                                        last_busy_ctrl_c = None;
                                        None
                                    } else if k.code == KeyCode::PageUp {
                                        transcript.scroll_up(10);
                                        None
                                    } else if k.code == KeyCode::PageDown {
                                        transcript.scroll_down(10);
                                        None
                                    } else {
                                        match decide_busy_interrupt(
                                            k,
                                            false,
                                            !input.is_empty(),
                                            last_busy_ctrl_c,
                                            key_now,
                                        ) {
                                            BusyInterruptDecision::CancelTurn => {
                                                last_busy_ctrl_c = None;
                                                busy_toast.clear();
                                                cancel.cancel();
                                                queued_prompts.clear();
                                                busy_popup = None;
                                                live_headline = "Cancelling active turn...".into();
                                                transcript.push_line(Line::from(Span::styled(
                                                    "  [cancelling active turn...]",
                                                    Style::default().fg(Color::Red),
                                                )));
                                                None
                                            }
                                            BusyInterruptDecision::ClearInput => {
                                                input.clear();
                                                busy_popup = None;
                                                last_busy_ctrl_c = None;
                                                busy_toast.set(
                                                    "Cleared input (Esc or Ctrl+C ×2 to cancel)",
                                                    key_now,
                                                );
                                                None
                                            }
                                            BusyInterruptDecision::ArmCtrlC => {
                                                last_busy_ctrl_c = Some(key_now);
                                                busy_toast.set(
                                                    "Press Ctrl+C again to cancel (or Esc)",
                                                    key_now,
                                                );
                                                None
                                            }
                                            BusyInterruptDecision::CopySelection
                                            | BusyInterruptDecision::ClearSelection
                                            | BusyInterruptDecision::NoSelectionHint => None,
                                            BusyInterruptDecision::PassThrough => {
                                                last_busy_ctrl_c = None;
                                                transcript.clear_selection();
                                                let out = handle_busy_input_key(input, k);
                                                if out.is_none() {
                                                    busy_popup = if input.text().starts_with('/') {
                                                        completion::compute_completion_with_state(
                                                            input,
                                                            catalog,
                                                            auth_store,
                                                            &active_provider,
                                                            &active_model_id,
                                                            active_thinking,
                                                            &supported_levels,
                                                            approval_mode,
                                                            &skills,
                                                            file_index,
                                                        )
                                                    } else {
                                                        None
                                                    };
                                                }
                                                out
                                            }
                                        }
                                    }
                                }
                            };

                            if let Some(raw_submitted) = submitted_busy {
                                busy_popup = None;
                                let trimmed_q = raw_submitted.trim();
                                if !trimmed_q.is_empty() {
                                    // Instant UI slash commands run immediately without waiting for turn end!
                                    if trimmed_q.starts_with('/')
                                        && let Some(outcome) = try_handle_busy_slash_command(
                                            transcript,
                                            last_assistant_text,
                                            trimmed_q,
                                        )
                                    {
                                        match outcome {
                                            SlashOutcome::Quit => {
                                                should_quit = true;
                                                cancel.cancel();
                                                queued_prompts.clear();
                                                live_headline = "Exiting...".into();
                                            }
                                            SlashOutcome::ClearScreen => {
                                                let _ = terminal.clear_all(transcript);
                                            }
                                            SlashOutcome::ToggleTrace => {
                                                *show_trace = !*show_trace;
                                            }
                                            SlashOutcome::ToggleMouse => {
                                                if let Ok(enabled) = terminal.toggle_mouse_capture()
                                                {
                                                    live_headline = if enabled {
                                                        "Mouse scroll & drag-copy: ON".into()
                                                    } else {
                                                        "Mouse capture: OFF".into()
                                                    };
                                                }
                                            }
                                            SlashOutcome::SetTheme(m) => {
                                                theme::set_mode(m);
                                                transcript.push_line(Line::from(Span::styled(
                                                    format!("  ✓ color theme -> {}", m.as_str()),
                                                    Style::default().fg(theme::green()),
                                                )));
                                            }
                                            _ => {}
                                        }
                                    } else {
                                        queued_prompts.push_back(trimmed_q.to_string());
                                        transcript.push_line(Line::from(Span::styled(
                                            format!(
                                                "  ⏱ queued (#{}) › {trimmed_q}",
                                                queued_prompts.len()
                                            ),
                                            Style::default().fg(Color::Yellow),
                                        )));
                                    }
                                }
                            }
                        }
                        Event::Mouse(m) => {
                            let mut toast = String::new();
                            handle_mouse_event(transcript, m, &mut toast);
                            if !toast.is_empty() {
                                busy_toast.set(toast, Instant::now());
                            }
                        }
                        Event::Resize(w, _) => {
                            md.set_max_width(w.saturating_sub(8) as usize);
                        }
                        _ => {}
                    }
                }
            }
        }
    };
    kernel.set_approval_sender(None);
    kernel.set_question_sender(None);

    if !thinking_buf.is_empty() && *show_trace {
        transcript.push_lines(format_thinking_lines(&thinking_buf));
    }
    transcript.push_lines(indent_assistant_lines(md.flush(), &mut assistant_started));
    md.reset();

    let elapsed = started.elapsed().as_secs_f64();
    match report {
        Ok(rep) => {
            if let Some(limit) = rep.step_limit_reached {
                transcript.push_line(Line::from(Span::styled(
                    format!(
                        "  ⏸ [step-limit] Reached max steps ({limit}) — send any message to continue"
                    ),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )));
            }
            transcript.push_line(format_turn_summary_line(
                elapsed,
                rep.telemetry.steps,
                rep.usage.input,
                rep.usage.cache_read,
                rep.usage.output,
            ));
            let status_msg = match rep.step_limit_reached {
                Some(limit) => format!("Paused at step limit ({limit} steps, {elapsed:.1}s)"),
                None => format!("Done in {elapsed:.1}s ({} steps)", rep.telemetry.steps),
            };
            Ok((status_msg, rep.final_text, should_quit))
        }
        Err(e) => {
            transcript.push_line(Line::from(Span::styled(
                format!("[error] {e}"),
                Style::default()
                    .fg(theme::red())
                    .add_modifier(Modifier::BOLD),
            )));
            Ok((format!("Error: {e}"), String::new(), should_quit))
        }
    }
}

fn detect_repo_location(cwd: &std::path::Path) -> String {
    let branch = Command::new("git")
        .args([
            "-C",
            &cwd.to_string_lossy(),
            "rev-parse",
            "--abbrev-ref",
            "HEAD",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let cwd_label = cwd.file_name().and_then(|s| s.to_str()).unwrap_or(".");
    match branch {
        Some(b) => format!("{cwd_label} ({b})"),
        None => cwd_label.to_string(),
    }
}

fn push_welcome_card(
    transcript: &mut Transcript,
    kernel: &AgentKernel,
    auth: &AuthStore,
    catalog: &ModelCatalog,
    repo_loc: &str,
) {
    let m = kernel.active_model();
    let connected =
        kernel.is_provider_configured() && catalog.is_provider_connected(auth, &m.provider);
    let levels = catalog.supported_thinking_levels(&m.provider, &m.model_id);
    let thinking_desc = if levels.is_empty() {
        "n/a (not supported by this model)".to_string()
    } else {
        let cur = m.thinking.map(|t| t.as_str()).unwrap_or("default");
        let list = levels
            .iter()
            .map(|l| l.as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        format!("{cur}  (Shift+Tab: {list})")
    };

    const CARD_W: usize = 70;
    let border = Style::default().fg(theme::border());
    let label_st = Style::default().fg(theme::dim());
    let text_st = Style::default().fg(theme::text());

    let title_text = format!("─ baekji · {repo_loc} ");
    let top_fill = "─".repeat(CARD_W.saturating_sub(title_text.chars().count() + 2));

    let make_row = |label: &str, val_spans: Vec<Span<'static>>| -> Line<'static> {
        let val_w: usize = val_spans
            .iter()
            .map(|s| unicode_width::UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let inner_w = CARD_W.saturating_sub(4); // "│ " + " │"
        let used = 10 + val_w;
        let pad = inner_w.saturating_sub(used);
        let mut spans = vec![
            Span::styled("│ ", border),
            Span::styled(format!("{label:<10}"), label_st),
        ];
        spans.extend(val_spans);
        if pad > 0 {
            spans.push(Span::raw(" ".repeat(pad)));
        }
        spans.push(Span::styled(" │", border));
        Line::from(spans)
    };

    let model_spans = if connected {
        vec![
            Span::styled(
                truncate_to_width(&format!("{} / {}", m.provider, m.model_id), 42),
                Style::default()
                    .fg(theme::text())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ● connected", Style::default().fg(theme::green())),
        ]
    } else {
        vec![Span::styled(
            "No provider is connected yet — run /connect",
            Style::default()
                .fg(theme::amber())
                .add_modifier(Modifier::BOLD),
        )]
    };

    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("╭", border),
            Span::styled(
                title_text,
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{top_fill}╮"), border),
        ]),
        make_row("Model", model_spans),
        make_row(
            "Thinking",
            vec![Span::styled(
                truncate_to_width(&thinking_desc, 55),
                if levels.is_empty() {
                    Style::default().fg(theme::dim())
                } else {
                    Style::default().fg(theme::amber())
                },
            )],
        ),
        make_row(
            "Commands",
            vec![Span::styled(
                truncate_to_width(
                    "/connect · /model · /permissions · /undo · /review · @file",
                    55,
                ),
                text_st,
            )],
        ),
        Line::from(Span::styled(
            format!("╰{}╯", "─".repeat(CARD_W.saturating_sub(2))),
            border,
        )),
    ];
    if !connected {
        lines.push(Line::from(Span::styled(
            "  Welcome! Run `/connect` to sign in (OpenAI OAuth) or save an API key.",
            Style::default().fg(theme::amber()),
        )));
    }
    transcript.push_lines(lines);
}

fn format_tok_compact(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let m = tokens as f64 / 1_000_000.0;
        if (m - m.round()).abs() < 0.06 {
            format!("{}M", m.round() as u64)
        } else {
            format!("{m:.1}M")
        }
    } else {
        format!("{}k", tokens / 1000)
    }
}

fn format_ctx_badge_values(
    used: u64,
    display_limit: u64,
    effective_limit: u64,
    capped: bool,
) -> (String, bool) {
    let denom = display_limit.max(1);
    let pct = ((used as f64 / denom as f64) * 100.0).min(100.0);
    let eff_ratio = if effective_limit > 0 {
        used as f64 / effective_limit as f64
    } else {
        0.0
    };
    let warn = pct >= 75.0 || eff_ratio >= 0.85;
    let suffix = if capped { " cap" } else { "" };
    (
        format!(
            "ctx {pct:.0}% ({}/{}{suffix})",
            format_tok_compact(used),
            format_tok_compact(denom)
        ),
        warn,
    )
}

fn format_ctx_badge(kernel: &AgentKernel) -> (String, bool) {
    let used = kernel.estimated_context_tokens();
    let (display_limit, capped) = kernel.display_context_limit_tokens();
    let effective_limit = kernel.effective_context_limit_tokens();
    format_ctx_badge_values(used, display_limit, effective_limit, capped)
}

#[allow(clippy::too_many_arguments)]
fn build_idle_screen<'a>(
    kernel: &'a AgentKernel,
    transcript: &Transcript,
    input: &'a InputBuffer,
    secret_prompt_provider: Option<&'a str>,
    popup: Option<&'a CompletionPopup>,
    active_permissions: Option<&'a ActivePermissionsPanel>,
    hdr: &HeaderParts,
    show_trace: bool,
    expand_tools: bool,
    queued_count: usize,
    status_note: &str,
) -> ScreenState<'a> {
    let mode_part = match kernel.approval_mode() {
        ApprovalMode::FullAuto => String::new(),
        other if !status_note.starts_with("Mode:") => format!(" · mode:{}", other.as_str()),
        _ => String::new(),
    };
    let undo_part = if kernel.checkpoint_count() > 0 {
        format!(" · undo:{}", kernel.checkpoint_count())
    } else {
        String::new()
    };
    let scroll_part = transcript
        .scroll_badge()
        .map(|b| format!(" · {b}"))
        .unwrap_or_default();
    let (ctx_badge, ctx_warn) = format_ctx_badge(kernel);
    let cost_badge = kernel.cache_meter().format_cost_badge();
    let status_left = format!(
        "{status_note}{mode_part}{undo_part}{scroll_part} · {ctx_badge} · {cost_badge} · {}",
        kernel.cache_meter().format_badge()
    );
    let status_right = format!(
        "Shift+Tab thinking{}{} · /help",
        if show_trace { " · trace" } else { "" },
        if expand_tools { " · expand" } else { "" }
    );
    ScreenState {
        header_model: hdr.model.clone(),
        header_thinking: hdr.thinking.clone(),
        header_thinking_supported: hdr.thinking_supported,
        header_right: hdr.right.clone(),
        status_left,
        status_right,
        status_warn: ctx_warn || !kernel.is_provider_configured(),
        busy: false,
        queued_count,
        spinner_tick: 0,
        live_headline: String::new(),
        live_preview: &[],
        live_tail: String::new(),
        input,
        secret_prompt_provider,
        completion: popup,
        pending_question: None,
        pending_approval: None,
        permissions_panel: active_permissions.map(|panel| PermissionsPanelView {
            panel,
            mode: kernel.approval_mode(),
            rules: kernel.permission_rules(),
        }),
    }
}

enum PopupKeyOutcome {
    Ignored,
    Navigated,
    Dismissed,
    Applied,
    SubmitNow(String),
}

fn handle_popup_key(
    popup: &mut Option<CompletionPopup>,
    input: &mut InputBuffer,
    key: KeyEvent,
) -> PopupKeyOutcome {
    let Some(pop) = popup.as_mut() else {
        return PopupKeyOutcome::Ignored;
    };
    match key.code {
        KeyCode::Up => {
            pop.select_prev();
            PopupKeyOutcome::Navigated
        }
        KeyCode::Down => {
            pop.select_next();
            PopupKeyOutcome::Navigated
        }
        KeyCode::Tab => {
            if let Some(item) = pop.selected_item().cloned() {
                let (s, e) = (pop.replace_start, pop.replace_end);
                input.replace_char_range(s, e, &item.replacement);
            }
            *popup = None;
            PopupKeyOutcome::Applied
        }
        KeyCode::Enter
            if !key.modifiers.contains(KeyModifiers::SHIFT)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            if let Some(item) = pop.selected_item().cloned() {
                let (s, e) = (pop.replace_start, pop.replace_end);
                input.replace_char_range(s, e, &item.replacement);
                *popup = None;
                if item.auto_submit_on_enter {
                    let split_at = input.cursor();
                    let all = input.take_text();
                    let cmd: String = all.chars().take(split_at).collect();
                    let trailing: String = all.chars().skip(split_at).collect();
                    let trailing_clean = trailing.trim_start();
                    if !trailing_clean.is_empty() {
                        input.set_text(trailing_clean);
                    }
                    return PopupKeyOutcome::SubmitNow(cmd);
                }
                return PopupKeyOutcome::Applied;
            }
            *popup = None;
            PopupKeyOutcome::Dismissed
        }
        KeyCode::Backspace => {
            // 1-key back from `/model <provider>/` directly to `/model ` (Step 1 provider picker),
            // preserving any trailing draft text after the cursor!
            let txt = input.text();
            let cur = input.cursor();
            let before: String = txt.chars().take(cur).collect();
            if let Some(rest) = before.strip_prefix("/model ")
                && rest.ends_with('/')
                && rest.matches('/').count() == 1
            {
                input.replace_char_range(0, cur, "/model ");
                *popup = None;
                return PopupKeyOutcome::Applied;
            }
            PopupKeyOutcome::Ignored
        }
        KeyCode::Esc => {
            *popup = None;
            PopupKeyOutcome::Dismissed
        }
        _ => PopupKeyOutcome::Ignored,
    }
}

fn rebuild_transcript_from_session(
    transcript: &mut Transcript,
    kernel: &AgentKernel,
    auth: &AuthStore,
    catalog: &ModelCatalog,
    repo_loc: &str,
    max_width: Option<usize>,
) {
    transcript.clear();
    push_welcome_card(transcript, kernel, auth, catalog, repo_loc);
    let entries = kernel.session().active_branch_entries();
    if !kernel.session().active_messages().is_empty() {
        transcript.push_lines(render_restored_session(&entries, max_width));
    }
    transcript.scroll_to_bottom();
}

async fn perform_rewind(
    kernel: &mut AgentKernel,
    transcript: &mut Transcript,
    input: &mut InputBuffer,
    auth: &AuthStore,
    catalog: &ModelCatalog,
    repo_loc: &str,
    max_width: Option<usize>,
) -> Result<String> {
    match kernel.rewind_last_turn().await? {
        Some((prompt, files)) => {
            rebuild_transcript_from_session(transcript, kernel, auth, catalog, repo_loc, max_width);
            input.set_text(&prompt);
            let file_note = if files.is_empty() {
                "conversation rewound".to_string()
            } else {
                format!("conversation + {} file(s) reverted", files.len())
            };
            transcript.push_line(Line::from(Span::styled(
                format!("  ↺ Rewound last turn ({file_note}) — prompt restored to input"),
                Style::default()
                    .fg(theme::green())
                    .add_modifier(Modifier::BOLD),
            )));
            for f in &files {
                transcript.push_line(Line::from(Span::styled(
                    format!("    - {f}"),
                    Style::default().fg(theme::dim()),
                )));
            }
            transcript.scroll_to_bottom();
            Ok(format!("Rewound ({file_note})"))
        }
        None => {
            let msg = "Nothing to rewind (no prior user turns in session)";
            transcript.push_line(Line::from(Span::styled(
                format!("  ℹ {msg}"),
                Style::default().fg(theme::dim()),
            )));
            transcript.scroll_to_bottom();
            Ok("Nothing to rewind".into())
        }
    }
}

/// Separates a leading slash command from any trailing draft text or inline `[Image #N]`
/// pills so running `/model`, `/thinking`, `/theme`, etc. while composing a message never
/// corrupts the command argument or discards the user's draft.
fn split_slash_command_and_trailing(raw: &str) -> (String, String) {
    let mut no_imgs = String::new();
    let mut preserved_imgs = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find("[Image #") {
        no_imgs.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(close) = after.find(']') {
            let digits = &after["[Image #".len()..close];
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                preserved_imgs.push(after[..=close].to_string());
                rest = &after[close + 1..];
                continue;
            }
        }
        no_imgs.push_str("[Image #");
        rest = &rest[start + "[Image #".len()..];
    }
    no_imgs.push_str(rest);

    let trimmed = no_imgs.trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let after_head = parts.next().unwrap_or("").trim();

    let (clean_cmd, extra_trailing) = match head {
        // Commands taking zero arguments: keep everything after `head` as draft text.
        "/undo" | "/rewind" | "/trace" | "/mouse" | "/clear" | "/help" | "/hooks" | "/skills"
        | "/copy" | "/tree" | "/compact" | "/context" | "/paste-image" | "/image" | "/quit"
        | "/exit" => (head.to_string(), after_head.to_string()),
        // Commands taking a single identifier argument: keep anything after the first arg as draft text.
        "/model" | "/thinking" | "/effort" | "/mode" | "/theme" | "/disconnect" | "/fork"
        | "/resume" => {
            if after_head.is_empty() {
                (head.to_string(), String::new())
            } else {
                let mut arg_parts = after_head.splitn(2, char::is_whitespace);
                let first_arg = arg_parts.next().unwrap_or("");
                let rest_draft = arg_parts.next().unwrap_or("").trim();
                (format!("{head} {first_arg}"), rest_draft.to_string())
            }
        }
        // Multi-word commands (`/review`, `/eval`, `/diff`, `/connect openai-codex device`): keep full args.
        _ => (trimmed.to_string(), String::new()),
    };

    let has_extra = !extra_trailing.is_empty();
    let mut restored_parts = Vec::new();
    if !preserved_imgs.is_empty() {
        restored_parts.push(preserved_imgs.join(" "));
    }
    if has_extra {
        restored_parts.push(extra_trailing);
    }
    let preserved = if restored_parts.is_empty() {
        String::new()
    } else if !has_extra {
        format!("{} ", restored_parts.join(" "))
    } else {
        restored_parts.join(" ")
    };
    (clean_cmd, preserved)
}

fn expand_pending_image_tokens(
    display_text: &str,
    pending_images: &mut Vec<PendingImage>,
) -> String {
    if pending_images.is_empty() {
        return display_text.to_string();
    }
    let drained = std::mem::take(pending_images);
    let mut out = display_text.to_string();
    for img in drained {
        if out.contains(&img.label) {
            out = out.replace(&img.label, &format!("@{}", img.path.display()));
        }
    }
    out
}

fn attach_clipboard_image(
    input: &mut InputBuffer,
    pending_images: &mut Vec<PendingImage>,
) -> String {
    match capture_clipboard_png() {
        Ok(Some((path, bytes))) => {
            let idx = pending_images.len() + 1;
            let label = format!("[Image #{idx}]");
            pending_images.push(PendingImage {
                label: label.clone(),
                path,
            });
            input.insert_str(&format!("{label} "));
            let kb = (bytes as f64) / 1024.0;
            format!("Attached {label} ({kb:.1} KB)")
        }
        Ok(None) => "No image in clipboard".into(),
        Err(e) => format!("Clipboard image failed: {e}"),
    }
}

fn capture_clipboard_png() -> Result<Option<(std::path::PathBuf, usize)>> {
    let png_magic = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let candidates: &[(&str, &[&str])] = &[
        ("wl-paste", &["--no-newline", "--type", "image/png"]),
        (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-o"],
        ),
        ("pngpaste", &["-"]),
    ];

    let mut png_bytes: Option<Vec<u8>> = None;
    for (bin, args) in candidates {
        if let Ok(out) = Command::new(bin)
            .args(*args)
            .stdin(std::process::Stdio::null())
            .output()
            && out.status.success()
            && out.stdout.len() >= 8
            && out.stdout.starts_with(&png_magic)
        {
            png_bytes = Some(out.stdout);
            break;
        }
    }

    // WSL2 Windows clipboard fallback via `powershell.exe -STA` (supports both screenshots & copied image files).
    if png_bytes.is_none() {
        let ps_script = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$img = [System.Windows.Forms.Clipboard]::GetImage()
if ($img -eq $null) {
  $files = [System.Windows.Forms.Clipboard]::GetFileDropList()
  if ($files -ne $null -and $files.Count -gt 0) {
    $f = $files[0]
    if ($f -match '\.(png|jpe?g|webp|gif|bmp)$' -and (Test-Path -LiteralPath $f)) {
      $img = [System.Drawing.Image]::FromFile($f)
    }
  }
}
if ($img -ne $null) {
  $ms = New-Object System.IO.MemoryStream
  $img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
  [Convert]::ToBase64String($ms.ToArray())
}
"#;
        for ps_bin in [
            "powershell.exe",
            "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
        ] {
            if let Ok(out) = Command::new(ps_bin)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-InputFormat",
                    "None",
                    "-STA",
                    "-Command",
                    ps_script,
                ])
                .stdin(std::process::Stdio::null())
                .output()
                && out.status.success()
            {
                let b64 = String::from_utf8_lossy(&out.stdout)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>();
                if !b64.is_empty()
                    && let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(&b64)
                    && decoded.starts_with(&png_magic)
                {
                    png_bytes = Some(decoded);
                    break;
                }
            }
        }
    }

    let Some(bytes) = png_bytes else {
        return Ok(None);
    };
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("baekji")
        .join("clipboard");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("clip-{}.png", uuid::Uuid::now_v7().simple()));
    std::fs::write(&path, &bytes)?;
    Ok(Some((path, bytes.len())))
}

pub(crate) const COPY_TOAST_TTL: Duration = Duration::from_millis(2500);
pub(crate) const CTRL_C_DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(1500);
pub(crate) const NO_SELECTION_COPY_HINT: &str = "Drag to select, or /copy for last response";

/// Returns `true` for explicit terminal copy shortcut (`Ctrl+Shift+C` / CSI-u `Ctrl+C` uppercase).
/// Never overlaps with `is_plain_ctrl_c`.
pub(crate) fn is_copy_shortcut(key: KeyEvent) -> bool {
    if !key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
        return false;
    }
    matches!(
        (key.code, key.modifiers.contains(KeyModifiers::SHIFT)),
        (KeyCode::Char('c') | KeyCode::Char('C'), true) | (KeyCode::Char('C'), false)
    )
}

/// Returns `true` strictly for plain `Ctrl+c` (without `Shift` or `Alt`).
pub(crate) fn is_plain_ctrl_c(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c')
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::SHIFT)
        && !key.modifiers.contains(KeyModifiers::ALT)
}

/// Copies the active transcript selection (if any), clears the highlight, and returns a toast.
pub(crate) fn copy_active_selection(transcript: &mut Transcript) -> Option<String> {
    if !transcript.has_selection() {
        return None;
    }
    let copied = transcript.extract_selected_text().map(|sel_txt| {
        copy_to_clipboard(&sel_txt);
        format!("✓ Copied {} chars", sel_txt.chars().count())
    });
    transcript.clear_selection();
    copied
}

#[derive(Debug, Default)]
pub(crate) struct TransientToast {
    entry: Option<(String, Instant)>,
}

impl TransientToast {
    pub(crate) fn set(&mut self, msg: impl Into<String>, now: Instant) {
        self.entry = Some((msg.into(), now));
    }

    pub(crate) fn clear(&mut self) {
        self.entry = None;
    }

    pub(crate) fn active(&self, now: Instant) -> Option<&str> {
        let (msg, at) = self.entry.as_ref()?;
        if now.saturating_duration_since(*at) <= COPY_TOAST_TTL {
            Some(msg.as_str())
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BusyInterruptDecision {
    CopySelection,
    NoSelectionHint,
    ClearSelection,
    ClearInput,
    ArmCtrlC,
    CancelTurn,
    PassThrough,
}

/// Pure decision function for copy-safe interrupt handling across busy TUI loops (`Running` and `/review`).
pub(crate) fn decide_busy_interrupt(
    key: KeyEvent,
    has_selection: bool,
    has_input: bool,
    last_ctrl_c: Option<Instant>,
    now: Instant,
) -> BusyInterruptDecision {
    if is_copy_shortcut(key) {
        return if has_selection {
            BusyInterruptDecision::CopySelection
        } else {
            BusyInterruptDecision::NoSelectionHint
        };
    }
    if is_plain_ctrl_c(key) {
        if has_selection {
            return BusyInterruptDecision::CopySelection;
        }
        if has_input {
            return BusyInterruptDecision::ClearInput;
        }
        if last_ctrl_c.is_some_and(|t| now.saturating_duration_since(t) <= CTRL_C_DOUBLE_TAP_WINDOW)
        {
            return BusyInterruptDecision::CancelTurn;
        }
        return BusyInterruptDecision::ArmCtrlC;
    }
    if key.code == KeyCode::Esc {
        return if has_selection {
            BusyInterruptDecision::ClearSelection
        } else {
            BusyInterruptDecision::CancelTurn
        };
    }
    BusyInterruptDecision::PassThrough
}

pub(crate) fn handle_mouse_event(
    transcript: &mut Transcript,
    mouse: MouseEvent,
    status_note: &mut String,
) -> bool {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            transcript.scroll_up(3);
            true
        }
        MouseEventKind::ScrollDown => {
            transcript.scroll_down(3);
            true
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if transcript.start_scrollbar_drag(mouse.column, mouse.row) {
                true
            } else {
                transcript.start_selection(mouse.column, mouse.row)
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if transcript.is_scrollbar_dragging() {
                transcript.update_scrollbar_drag(mouse.row)
            } else {
                transcript.update_selection(mouse.column, mouse.row)
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if transcript.finish_scrollbar_drag() {
                true
            } else if let Some(text) = transcript.finish_selection() {
                copy_to_clipboard(&text);
                *status_note = format!("✓ Copied {} chars", text.chars().count());
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

enum IdleAction {
    Continue,
    ScrollUp(usize),
    ScrollDown(usize),
    CopySelection,
    CtrlC,
    EscEmpty,
    CycleThinking,
    ToggleTrace,
    ToggleToolExpand,
    PasteClipboardImage,
    ClearScreen,
    Quit,
    Submit(String),
}

fn handle_idle_key(
    input: &mut InputBuffer,
    history: &mut PromptHistory,
    key: KeyEvent,
) -> IdleAction {
    if is_copy_shortcut(key) {
        return IdleAction::CopySelection;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') if is_plain_ctrl_c(key) => return IdleAction::CtrlC,
            KeyCode::Char('d') if input.is_empty() => return IdleAction::Quit,
            KeyCode::Char('t') => return IdleAction::ToggleTrace,
            KeyCode::Char('o') => return IdleAction::ToggleToolExpand,
            KeyCode::Char('v') => return IdleAction::PasteClipboardImage,
            KeyCode::Char('l') => return IdleAction::ClearScreen,
            KeyCode::Char('j') => {
                input.insert_char('\n');
                return IdleAction::Continue;
            }
            KeyCode::Char('u') => {
                input.clear();
                history.reset_nav();
                return IdleAction::Continue;
            }
            KeyCode::Char('k') => {
                input.delete_to_end();
                return IdleAction::Continue;
            }
            KeyCode::Char('w') | KeyCode::Char('h') | KeyCode::Backspace => {
                input.delete_word_backward();
                return IdleAction::Continue;
            }
            KeyCode::Char('a') => {
                input.move_home();
                return IdleAction::Continue;
            }
            KeyCode::Char('e') => {
                input.move_end();
                return IdleAction::Continue;
            }
            KeyCode::Char('b') => {
                input.move_left();
                return IdleAction::Continue;
            }
            KeyCode::Char('f') => {
                input.move_right();
                return IdleAction::Continue;
            }
            KeyCode::Left => {
                input.move_word_left();
                return IdleAction::Continue;
            }
            KeyCode::Right => {
                input.move_word_right();
                return IdleAction::Continue;
            }
            // Never fall through to `KeyCode::Char(c)` when Control is held (prevents stray chars).
            _ => return IdleAction::Continue,
        }
    }

    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Left | KeyCode::Char('b') => {
                input.move_word_left();
                return IdleAction::Continue;
            }
            KeyCode::Right | KeyCode::Char('f') => {
                input.move_word_right();
                return IdleAction::Continue;
            }
            KeyCode::Backspace => {
                input.delete_word_backward();
                return IdleAction::Continue;
            }
            KeyCode::Char('v') | KeyCode::Char('V') => {
                return IdleAction::PasteClipboardImage;
            }
            KeyCode::Enter => {
                input.insert_char('\n');
                return IdleAction::Continue;
            }
            _ => return IdleAction::Continue,
        }
    }

    match key.code {
        KeyCode::PageUp => IdleAction::ScrollUp(10),
        KeyCode::PageDown => IdleAction::ScrollDown(10),
        KeyCode::Esc if input.is_empty() => IdleAction::EscEmpty,
        KeyCode::BackTab => IdleAction::CycleThinking,
        KeyCode::Enter => {
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                input.insert_char('\n');
                IdleAction::Continue
            } else {
                IdleAction::Submit(input.take_text())
            }
        }
        KeyCode::Up => {
            if !input.move_up()
                && let Some(prev) = history.prev(&input.text())
            {
                input.set_text(&prev);
            }
            IdleAction::Continue
        }
        KeyCode::Down => {
            if !input.move_down()
                && let Some(next) = history.next()
            {
                input.set_text(&next);
            }
            IdleAction::Continue
        }
        KeyCode::Backspace => {
            input.backspace();
            IdleAction::Continue
        }
        KeyCode::Delete => {
            input.delete();
            IdleAction::Continue
        }
        KeyCode::Left => {
            input.move_left();
            IdleAction::Continue
        }
        KeyCode::Right => {
            input.move_right();
            IdleAction::Continue
        }
        KeyCode::Home => {
            input.move_home();
            IdleAction::Continue
        }
        KeyCode::End => {
            input.move_end();
            IdleAction::Continue
        }
        KeyCode::Char(c) => {
            input.insert_char(c);
            IdleAction::Continue
        }
        _ => IdleAction::Continue,
    }
}

fn handle_busy_input_key(input: &mut InputBuffer, key: KeyEvent) -> Option<String> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('j') => input.insert_char('\n'),
            KeyCode::Char('u') => input.clear(),
            KeyCode::Char('k') => input.delete_to_end(),
            KeyCode::Char('w') | KeyCode::Char('h') | KeyCode::Backspace => {
                input.delete_word_backward()
            }
            KeyCode::Char('a') => input.move_home(),
            KeyCode::Char('e') => input.move_end(),
            KeyCode::Char('b') => input.move_left(),
            KeyCode::Char('f') => input.move_right(),
            KeyCode::Left => input.move_word_left(),
            KeyCode::Right => input.move_word_right(),
            _ => {}
        }
        return None;
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Enter => input.insert_char('\n'),
            KeyCode::Backspace => input.delete_word_backward(),
            KeyCode::Left | KeyCode::Char('b') => input.move_word_left(),
            KeyCode::Right | KeyCode::Char('f') => input.move_word_right(),
            _ => {}
        }
        return None;
    }
    match key.code {
        KeyCode::Enter => {
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                input.insert_char('\n');
                None
            } else {
                Some(input.take_text())
            }
        }
        KeyCode::Backspace => {
            input.backspace();
            None
        }
        KeyCode::Delete => {
            input.delete();
            None
        }
        KeyCode::Left => {
            input.move_left();
            None
        }
        KeyCode::Right => {
            input.move_right();
            None
        }
        KeyCode::Up => {
            let _ = input.move_up();
            None
        }
        KeyCode::Down => {
            let _ = input.move_down();
            None
        }
        KeyCode::Home => {
            input.move_home();
            None
        }
        KeyCode::End => {
            input.move_end();
            None
        }
        KeyCode::Char(c) => {
            input.insert_char(c);
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::viewport::draw_screen;
    use baekji_core::{UserQuestion, UserQuestionOption};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn formats_ctx_badge_with_active_cap_and_warning_thresholds() {
        // Capped 1M model (effective cap = 240k): denominator & warning align with 240k cap
        let (badge, warn) = format_ctx_badge_values(120_000, 240_000, 240_000, true);
        assert_eq!(badge, "ctx 50% (120k/240k cap)");
        assert!(!warn);

        let (badge, warn) = format_ctx_badge_values(180_000, 240_000, 240_000, true);
        assert_eq!(badge, "ctx 75% (180k/240k cap)");
        assert!(warn);

        // Uncapped 200k model: denominator shows 200k without `cap`, warns before 175k compaction
        let (badge, warn) = format_ctx_badge_values(100_000, 200_000, 175_424, false);
        assert_eq!(badge, "ctx 50% (100k/200k)");
        assert!(!warn);

        let (badge, warn) = format_ctx_badge_values(150_000, 200_000, 175_424, false);
        assert_eq!(badge, "ctx 75% (150k/200k)");
        assert!(warn);

        // Uncapped 1M model (`auto_compact_cap_tokens = 0`)
        let (badge, warn) = format_ctx_badge_values(500_000, 1_048_576, 943_718, false);
        assert_eq!(badge, "ctx 48% (500k/1M)");
        assert!(!warn);
    }

    #[test]
    fn renders_split_model_and_thinking_header_and_korean_prompt_cleanly() {
        let backend = TestBackend::new(90, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut transcript = Transcript::default();
        transcript.push_line(Line::from("Hello from baekji transcript"));
        let mut input = InputBuffer::default();
        input.insert_str("한글 테스트 프롬프트");
        let screen = ScreenState {
            header_model: "openai-codex/gpt-6.2-sol".into(),
            header_thinking: "thinking: medium".into(),
            header_thinking_supported: true,
            header_right: "baekji (main)".into(),
            status_left: "Ready · ctx 0% · $0.000 · cache: 94.5%".into(),
            status_right: "Shift+Tab thinking · /help".into(),
            status_warn: false,
            busy: false,
            queued_count: 0,
            spinner_tick: 0,
            live_headline: String::new(),
            live_preview: &[],
            live_tail: String::new(),
            input: &input,
            secret_prompt_provider: None,
            completion: None,
            pending_question: None,
            pending_approval: None,
            permissions_panel: None,
        };
        draw_screen(&mut terminal, &mut transcript, &screen).unwrap();
        let buf = terminal.backend().buffer();
        let mut collapsed = String::new();
        let mut skip_next = false;
        for cell in &buf.content {
            if skip_next {
                skip_next = false;
                continue;
            }
            let sym = cell.symbol();
            collapsed.push_str(sym);
            if sym
                .chars()
                .next()
                .and_then(unicode_width::UnicodeWidthChar::width)
                == Some(2)
            {
                skip_next = true;
            }
        }
        assert!(collapsed.contains("openai-codex/gpt-6.2-sol"));
        assert!(collapsed.contains("thinking: medium"));
        assert!(collapsed.contains("한글 테스트 프롬프트"));
    }

    #[test]
    fn masks_api_key_in_connect_prompt() {
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut transcript = Transcript::default();
        let mut input = InputBuffer::default();
        input.insert_str("sk-secret-value-12345");
        let screen = ScreenState {
            header_model: "not connected (/connect)".into(),
            header_thinking: "thinking: n/a".into(),
            header_thinking_supported: false,
            header_right: "repo".into(),
            status_left: "Enter API key".into(),
            status_right: String::new(),
            status_warn: true,
            busy: false,
            queued_count: 0,
            spinner_tick: 0,
            live_headline: String::new(),
            live_preview: &[],
            live_tail: String::new(),
            input: &input,
            secret_prompt_provider: Some("openrouter"),
            completion: None,
            pending_question: None,
            pending_approval: None,
            permissions_panel: None,
        };
        draw_screen(&mut terminal, &mut transcript, &screen).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!rendered.contains("sk-secret-value"));
        assert!(rendered.contains("•••••"));
    }

    #[test]
    fn renders_question_card_and_user_block_cleanly() {
        let backend = TestBackend::new(84, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut transcript = Transcript::default();
        transcript.push_lines(format_user_message_lines("어느 방향으로 갈까요?"));
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let q = ActiveQuestionPrompt::new(UserQuestionRequest {
            questions: vec![UserQuestion {
                header: Some("Viewport".into()),
                question: "Which viewport mode?".into(),
                multi_select: false,
                options: vec![
                    UserQuestionOption {
                        label: "(Recommended) Inline".into(),
                        description: Some("Native scrollback".into()),
                    },
                    UserQuestionOption {
                        label: "Fullscreen".into(),
                        description: None,
                    },
                ],
            }],
            respond: tx,
        });
        let input = InputBuffer::default();
        let screen = ScreenState {
            header_model: "openai-codex/gpt-6.2-sol".into(),
            header_thinking: "thinking: medium".into(),
            header_thinking_supported: true,
            header_right: "repo".into(),
            status_left: "Running 1.2s".into(),
            status_right: "↑↓ move · Enter select · Esc cancel".into(),
            status_warn: false,
            busy: true,
            queued_count: 0,
            spinner_tick: 0,
            live_headline: "Waiting for your answer...".into(),
            live_preview: &[],
            live_tail: String::new(),
            input: &input,
            secret_prompt_provider: None,
            completion: None,
            pending_question: Some(&q),
            pending_approval: None,
            permissions_panel: None,
        };
        draw_screen(&mut terminal, &mut transcript, &screen).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Question"));
        assert!(rendered.contains("Which viewport mode?"));
        assert!(rendered.contains("(Recommended) Inline"));
        assert!(rendered.contains("Other"));
    }

    #[test]
    fn renders_approval_card_when_pending() {
        let backend = TestBackend::new(88, 22);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut transcript = Transcript::default();
        let input = InputBuffer::default();
        let screen = ScreenState {
            header_model: "openai-codex/gpt-6.2-sol".into(),
            header_thinking: "thinking: medium".into(),
            header_thinking_supported: true,
            header_right: "repo".into(),
            status_left: "Running 1.0s".into(),
            status_right: "y Allow once · a Always allow · n/Esc Deny".into(),
            status_warn: true,
            busy: true,
            queued_count: 0,
            spinner_tick: 0,
            live_headline: "Awaiting approval...".into(),
            live_preview: &[],
            live_tail: String::new(),
            input: &input,
            secret_prompt_provider: None,
            completion: None,
            pending_question: None,
            pending_approval: Some(ApprovalView {
                tool_name: "bash",
                summary: "git commit -m 'test'",
                reason: Some("sandbox (bwrap) blocked execution — rerun unsandboxed?"),
                suggested_prefix: Some("git commit *"),
            }),
            permissions_panel: None,
        };
        draw_screen(&mut terminal, &mut transcript, &screen).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Approval Required"));
        assert!(rendered.contains("git commit -m 'test'"));
        assert!(rendered.contains("Always allow `git commit *`"));
    }

    #[test]
    fn renders_interactive_permissions_panel_cleanly() {
        let backend = TestBackend::new(92, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut transcript = Transcript::default();
        let input = InputBuffer::default();
        let panel = ActivePermissionsPanel::new(
            ApprovalMode::AutoEdit,
            false,
            baekji_tools::SandboxBackend::Bwrap,
        );
        let rules = baekji_core::PermissionRules {
            allow: vec!["git commit *".into()],
            ask: vec![],
            deny: vec!["git push *".into()],
        };
        let screen = ScreenState {
            header_model: "openai-codex/gpt-6.2-sol".into(),
            header_thinking: "thinking: medium".into(),
            header_thinking_supported: true,
            header_right: "repo".into(),
            status_left: "Permissions panel".into(),
            status_right: "Esc close".into(),
            status_warn: false,
            busy: false,
            queued_count: 0,
            spinner_tick: 0,
            live_headline: String::new(),
            live_preview: &[],
            live_tail: String::new(),
            input: &input,
            secret_prompt_provider: None,
            completion: None,
            pending_question: None,
            pending_approval: None,
            permissions_panel: Some(PermissionsPanelView {
                panel: &panel,
                mode: ApprovalMode::AutoEdit,
                rules: &rules,
            }),
        };
        draw_screen(&mut terminal, &mut transcript, &screen).unwrap();
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Permissions & Sandbox"));
        assert!(rendered.contains("Allow (1)"));
        assert!(rendered.contains("Deny (1)"));
        assert!(rendered.contains("auto-edit"));
        assert!(rendered.contains("bwrap (kernel isolation ON)"));
    }

    #[test]
    fn separates_slash_command_and_preserves_inline_image_pills() {
        let (cmd, preserved) =
            split_slash_command_and_trailing("/model openai-codex/gpt-6.2-sol[Image #1] ");
        assert_eq!(cmd, "/model openai-codex/gpt-6.2-sol");
        assert_eq!(preserved, "[Image #1] ");

        let (cmd2, preserved2) =
            split_slash_command_and_trailing("/thinking high [Image #1] [Image #2]");
        assert_eq!(cmd2, "/thinking high");
        assert_eq!(preserved2, "[Image #1] [Image #2] ");

        let (cmd3, preserved3) = split_slash_command_and_trailing(
            "/model vercel/deepseek/deepseek-v4.1-flash-1214 안녕하세요",
        );
        assert_eq!(cmd3, "/model vercel/deepseek/deepseek-v4.1-flash-1214");
        assert_eq!(preserved3, "안녕하세요");

        // Popup auto-submit with cursor before trailing Korean draft text keeps draft intact!
        let mut input = InputBuffer::default();
        input.insert_str("/model vercel/안녕하세요");
        // Move cursor right after `/model vercel/` (14 chars)
        for _ in 0..5 {
            input.move_left();
        }
        let mut popup = Some(CompletionPopup {
            title: "vercel".into(),
            items: vec![completion::CompletionItem {
                label: "deepseek/deepseek-v4.1-flash-1214".into(),
                description: "fast".into(),
                replacement: "vercel/deepseek/deepseek-v4.1-flash-1214".into(),
                auto_submit_on_enter: true,
                is_active: false,
            }],
            selected: 0,
            replace_start: 7,
            replace_end: 14,
        });
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        match handle_popup_key(&mut popup, &mut input, enter) {
            PopupKeyOutcome::SubmitNow(c) => {
                assert_eq!(c, "/model vercel/deepseek/deepseek-v4.1-flash-1214");
            }
            _ => panic!("expected SubmitNow"),
        }
        assert_eq!(input.text(), "안녕하세요");

        let mut pending = vec![
            PendingImage {
                label: "[Image #1]".into(),
                path: std::path::PathBuf::from("/tmp/a.png"),
            },
            PendingImage {
                label: "[Image #2]".into(),
                path: std::path::PathBuf::from("/tmp/b.png"),
            },
        ];
        // User deleted `[Image #2]` via Backspace -> only `#1` is sent.
        let wire = expand_pending_image_tokens("[Image #1] check this", &mut pending);
        assert!(pending.is_empty());
        assert_eq!(wire, "@/tmp/a.png check this");
    }

    #[test]
    fn ctrl_backspace_deletes_word_and_ctrl_keys_never_insert_stray_chars() {
        let mut input = InputBuffer::default();
        let mut history = PromptHistory::default();
        input.insert_str("hello world");

        // Ctrl+Backspace deletes word backward
        let _ = handle_idle_key(
            &mut input,
            &mut history,
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
        );
        assert_eq!(input.text(), "hello ");

        // Ctrl+H (what Windows Terminal / xterm often sends for Ctrl+Backspace) deletes word backward
        let _ = handle_idle_key(
            &mut input,
            &mut history,
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
        );
        assert_eq!(input.text(), "");

        // Unhandled Control/Alt key combos must NEVER fall through and insert stray characters
        input.insert_str("abc");
        let _ = handle_idle_key(
            &mut input,
            &mut history,
            KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL),
        );
        let _ = handle_idle_key(
            &mut input,
            &mut history,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT),
        );
        assert_eq!(input.text(), "abc");
    }

    #[test]
    fn separates_copy_shortcut_from_plain_ctrl_c_across_protocols() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let ctrl_shift_lower = KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        let ctrl_shift_upper = KeyEvent::new(
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        let csi_u_upper = KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL);
        let ctrl_alt_c = KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );

        assert!(is_plain_ctrl_c(ctrl_c));
        assert!(!is_copy_shortcut(ctrl_c));

        for copy_key in [ctrl_shift_lower, ctrl_shift_upper, csi_u_upper] {
            assert!(is_copy_shortcut(copy_key));
            assert!(!is_plain_ctrl_c(copy_key));
        }

        assert!(!is_plain_ctrl_c(ctrl_alt_c));
        assert!(!is_copy_shortcut(ctrl_alt_c));

        // Idle key handler maps Ctrl+Shift+C to CopySelection and never CtrlC
        let mut input = InputBuffer::default();
        let mut history = PromptHistory::default();
        assert!(matches!(
            handle_idle_key(&mut input, &mut history, ctrl_shift_upper),
            IdleAction::CopySelection
        ));
        assert!(matches!(
            handle_idle_key(&mut input, &mut history, ctrl_c),
            IdleAction::CtrlC
        ));
    }

    #[test]
    fn busy_interrupt_protects_copy_and_requires_double_ctrl_c_while_esc_cancels_immediately() {
        let now = Instant::now();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let ctrl_shift_c = KeyEvent::new(
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        // Ctrl+Shift+C NEVER cancels regardless of selection or prior Ctrl+C arm
        assert_eq!(
            decide_busy_interrupt(ctrl_shift_c, true, false, Some(now), now),
            BusyInterruptDecision::CopySelection
        );
        assert_eq!(
            decide_busy_interrupt(ctrl_shift_c, false, false, Some(now), now),
            BusyInterruptDecision::NoSelectionHint
        );

        // Plain Ctrl+C with active selection copies instead of cancelling (legacy terminal safety)
        assert_eq!(
            decide_busy_interrupt(ctrl_c, true, false, Some(now), now),
            BusyInterruptDecision::CopySelection
        );

        // Plain Ctrl+C with non-empty draft clears input first
        assert_eq!(
            decide_busy_interrupt(ctrl_c, false, true, None, now),
            BusyInterruptDecision::ClearInput
        );

        // Plain Ctrl+C with empty input requires double-tap within 1.5s
        assert_eq!(
            decide_busy_interrupt(ctrl_c, false, false, None, now),
            BusyInterruptDecision::ArmCtrlC
        );
        assert_eq!(
            decide_busy_interrupt(
                ctrl_c,
                false,
                false,
                Some(now),
                now + Duration::from_millis(800)
            ),
            BusyInterruptDecision::CancelTurn
        );
        assert_eq!(
            decide_busy_interrupt(
                ctrl_c,
                false,
                false,
                Some(now),
                now + Duration::from_millis(2000)
            ),
            BusyInterruptDecision::ArmCtrlC
        );

        // Esc clears selection first, otherwise cancels immediately
        assert_eq!(
            decide_busy_interrupt(esc, true, false, None, now),
            BusyInterruptDecision::ClearSelection
        );
        assert_eq!(
            decide_busy_interrupt(esc, false, false, None, now),
            BusyInterruptDecision::CancelTurn
        );
    }

    #[test]
    fn transient_toast_expires_after_ttl() {
        let mut toast = TransientToast::default();
        let t0 = Instant::now();
        toast.set("✓ Copied 42 chars", t0);
        assert_eq!(
            toast.active(t0 + Duration::from_millis(1000)),
            Some("✓ Copied 42 chars")
        );
        assert_eq!(
            toast.active(t0 + COPY_TOAST_TTL + Duration::from_millis(1)),
            None
        );
        toast.clear();
        assert_eq!(toast.active(t0), None);
    }

    #[test]
    fn new_command_keeps_inline_initial_prompt_intact() {
        let (cmd, draft) = split_slash_command_and_trailing("/new fix login bug in auth.rs");
        assert_eq!(cmd, "/new fix login bug in auth.rs");
        assert!(draft.is_empty());

        let (cmd, draft) = split_slash_command_and_trailing("/new");
        assert_eq!(cmd, "/new");
        assert!(draft.is_empty());
    }
}
