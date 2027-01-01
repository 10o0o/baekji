use crate::tui::catalog::ModelCatalog;
use crate::tui::input::InputBuffer;
use crate::tui::render::format_git_diff_lines;
use crate::tui::sessions::{discover_recent_sessions, render_restored_session, sessions_root_dir};
use crate::tui::viewport::{InlineTerminal, ScreenState, Transcript, theme};
use anyhow::Result;
use baekji_core::{
    AgentKernel, DEFAULT_SKILL_INDEX_MAX_BYTES, LOCAL_INSTRUCTIONS_MAX_BYTES,
    PROJECT_INSTRUCTIONS_MAX_BYTES, USER_INSTRUCTIONS_MAX_BYTES,
};
use baekji_protocol::{ApprovalMode, EvalStreamEvent, ThinkingLevel, UserPreferences};
use baekji_providers::AuthStore;
use base64::Engine as _;
use crossterm::event::{Event, EventStream, KeyCode, KeyEventKind};
use futures::StreamExt;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::io::{self, Write};
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub enum SlashOutcome {
    Note(String),
    ToggleTrace,
    ToggleMouse,
    SetTheme(theme::ThemeMode),
    RewindLastTurn,
    NewSession { initial_prompt: Option<String> },
    PasteClipboardImage,
    ClearScreen,
    RefreshCatalog,
    OpenPermissionsPanel { local: bool },
    ConnectOAuth { device_code: bool },
    PromptApiKey { provider: String },
    Quit,
}

/// Handles UI-only slash commands immediately even while the agent is streaming a response
/// (returns `None` for kernel-mutating commands like `/model`, `/mode`, `/permissions` so they
/// queue cleanly and run right after the active turn finishes).
pub fn try_handle_busy_slash_command(
    transcript: &mut Transcript,
    last_assistant_text: &str,
    cmd: &str,
) -> Option<SlashOutcome> {
    let mut parts = cmd.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();
    match head {
        "/quit" | "/exit" => Some(SlashOutcome::Quit),
        "/clear" => Some(SlashOutcome::ClearScreen),
        "/trace" => Some(SlashOutcome::ToggleTrace),
        "/mouse" => Some(SlashOutcome::ToggleMouse),
        "/theme" => {
            if arg.is_empty() {
                let msg = format!(
                    "Active theme: {} (use `/theme dark|light|ansi`)",
                    theme::mode().as_str()
                );
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::Cyan),
                )));
                Some(SlashOutcome::Note(msg))
            } else {
                match theme::ThemeMode::parse(arg) {
                    Ok(m) => Some(SlashOutcome::SetTheme(m)),
                    Err(msg) => {
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ {msg}"),
                            Style::default().fg(Color::Red),
                        )));
                        Some(SlashOutcome::Note(msg))
                    }
                }
            }
        }
        "/copy" => {
            if last_assistant_text.trim().is_empty() {
                Some(SlashOutcome::Note("Nothing to copy yet".into()))
            } else {
                copy_to_clipboard(last_assistant_text);
                transcript.push_line(Line::from(Span::styled(
                    format!(
                        "  ✓ copied last response ({} chars) to clipboard",
                        last_assistant_text.chars().count()
                    ),
                    Style::default().fg(Color::Green),
                )));
                Some(SlashOutcome::Note(
                    "Copied last response to clipboard".into(),
                ))
            }
        }
        "/help" => {
            push_help_lines(transcript);
            Some(SlashOutcome::Note("Displayed help".into()))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_slash_command(
    terminal: &mut InlineTerminal,
    transcript: &mut Transcript,
    kernel: &mut AgentKernel,
    auth_store: &AuthStore,
    catalog: &ModelCatalog,
    events: &mut EventStream,
    header_model: &str,
    header_thinking: &str,
    header_thinking_supported: bool,
    header_right: &str,
    show_trace: bool,
    last_assistant_text: &str,
    cmd: &str,
) -> Result<SlashOutcome> {
    if let Some(instant) = try_handle_busy_slash_command(transcript, last_assistant_text, cmd) {
        return Ok(instant);
    }

    let mut parts = cmd.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim();

    match head {
        "/connect" => {
            if arg.is_empty() {
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        "Connect a Provider (type `/connect <provider>`)",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                for p in catalog.connectable_providers() {
                    let badge = if catalog.is_provider_connected(auth_store, &p.id) {
                        "● connected"
                    } else {
                        "○ not connected"
                    };
                    lines.push(Line::from(format!(
                        "  {:<14} {badge:<16} {} ({})",
                        p.id, p.label, p.auth_hint
                    )));
                }
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(
                    "Type `/connect <provider>` to sign in or add API key".into(),
                ))
            } else {
                let mut sub = arg.split_whitespace();
                let prov = sub.next().unwrap_or("").to_ascii_lowercase();
                let mode = sub.next().unwrap_or("").to_ascii_lowercase();
                match prov.as_str() {
                    "openai-codex" | "codex" | "chatgpt" => Ok(SlashOutcome::ConnectOAuth {
                        device_code: mode == "device" || mode == "device-code",
                    }),
                    other => match catalog.registry().get(other) {
                        Some(entry) if entry.is_connectable() => Ok(SlashOutcome::PromptApiKey {
                            provider: entry.id.clone(),
                        }),
                        Some(entry) => {
                            let msg = format!(
                                "Provider '{}' does not require credentials ({})",
                                entry.id, entry.auth_hint
                            );
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ℹ {msg}"),
                                Style::default().fg(Color::Yellow),
                            )));
                            transcript.scroll_to_bottom();
                            Ok(SlashOutcome::Note(msg))
                        }
                        None => {
                            let allowed = catalog
                                .connectable_providers()
                                .into_iter()
                                .map(|p| p.id)
                                .collect::<Vec<_>>()
                                .join(", ");
                            let msg = format!("Unknown provider '{other}' (use {allowed})");
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ✗ {msg}"),
                                Style::default().fg(Color::Red),
                            )));
                            transcript.scroll_to_bottom();
                            Ok(SlashOutcome::Note(msg))
                        }
                    },
                }
            }
        }
        "/disconnect" => {
            if arg.is_empty() {
                let msg = "Usage: /disconnect <provider>";
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::Yellow),
                )));
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(msg.into()))
            } else {
                let prov = arg.to_ascii_lowercase();
                match auth_store.remove_provider(&prov) {
                    Ok(true) => {
                        let msg = format!("Disconnected '{prov}' from auth.json");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✓ {msg}"),
                            Style::default().fg(Color::Green),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(msg))
                    }
                    Ok(false) => {
                        let msg = format!("No stored credentials found for '{prov}'");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ℹ {msg}"),
                            Style::default().fg(Color::DarkGray),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(msg))
                    }
                    Err(e) => {
                        let msg = format!("Failed to disconnect '{prov}': {e}");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ {msg}"),
                            Style::default().fg(Color::Red),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(msg))
                    }
                }
            }
        }
        "/model" => {
            if arg.eq_ignore_ascii_case("refresh") {
                return Ok(SlashOutcome::RefreshCatalog);
            }
            if arg.is_empty() {
                let current_key = kernel.active_model().canonical_key();
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        format!(
                            "Active model: {current_key}  (type `/model ` for picker or `/model refresh`)"
                        ),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                for (p, connected, count) in catalog.ordered_providers(auth_store) {
                    let badge = if connected {
                        "● connected"
                    } else {
                        "○ /connect"
                    };
                    lines.push(Line::from(Span::styled(
                        format!("  {} [{badge}] — {} ({count} models)", p.id, p.label),
                        Style::default()
                            .fg(if connected {
                                Color::Yellow
                            } else {
                                Color::DarkGray
                            })
                            .add_modifier(Modifier::BOLD),
                    )));
                    for m in catalog
                        .models
                        .iter()
                        .filter(|m| m.provider == p.id)
                        .take(10)
                    {
                        let mark = if m.canonical_key() == current_key {
                            "●"
                        } else {
                            " "
                        };
                        lines.push(Line::from(format!(
                            "    {mark} {} ({})",
                            m.model_id,
                            m.format_note()
                        )));
                    }
                }
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!("Current model: {current_key}")))
            } else {
                // Switch pure model, then reconcile thinking level & context budget against catalog!
                let prev_thinking = kernel.active_model().thinking;
                match kernel.switch_model(arg).await {
                    Ok(()) => {
                        let m = kernel.active_model().clone();
                        let supported = catalog.supported_thinking_levels(&m.provider, &m.model_id);
                        if !arg.contains('#') {
                            let reconciled = if supported.is_empty() {
                                None
                            } else if let Some(prev) = prev_thinking
                                && supported.contains(&prev)
                            {
                                Some(prev)
                            } else {
                                catalog.default_thinking_for(&m.provider, &m.model_id)
                            };
                            kernel.set_thinking_level(reconciled);
                        }
                        if let Some(ctx) = catalog.context_window_for(&m.provider, &m.model_id) {
                            kernel.set_context_budget(ctx);
                        }
                        if let Some(vis) = catalog.supports_vision_for(&m.provider, &m.model_id) {
                            kernel.set_supports_vision(vis);
                        }
                        let key = kernel.active_model().canonical_key();
                        let th_label = kernel
                            .active_model()
                            .thinking
                            .map(|t| t.as_str())
                            .unwrap_or("n/a");
                        save_kernel_preferences(kernel);
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✓ model -> {key}  (thinking: {th_label})"),
                            Style::default().fg(Color::Green),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(format!("Model: {key}")))
                    }
                    Err(e) => {
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ failed to switch to '{arg}': {e}"),
                            Style::default().fg(Color::Red),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(format!("Model switch failed: {e}")))
                    }
                }
            }
        }
        "/thinking" | "/effort" => {
            let m = kernel.active_model().clone();
            let supported = catalog.supported_thinking_levels(&m.provider, &m.model_id);
            if arg.is_empty() {
                let current = m.thinking.map(|t| t.as_str()).unwrap_or("n/a");
                let allowed = if supported.is_empty() {
                    "none (model does not support thinking)".to_string()
                } else {
                    supported
                        .iter()
                        .map(|t| t.as_str())
                        .collect::<Vec<_>>()
                        .join(" | ")
                };
                let msg = format!(
                    "Thinking: {current}  (supported for {}: {allowed})",
                    m.model_id
                );
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::Cyan),
                )));
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!("Thinking: {current}")))
            } else {
                match ThinkingLevel::parse(arg) {
                    Ok(lvl) => {
                        if supported.is_empty() {
                            if lvl == ThinkingLevel::Off {
                                kernel.set_thinking_level(None);
                                let msg = format!("{} does not use thinking (off)", m.model_id);
                                transcript.push_line(Line::from(Span::styled(
                                    format!("  ℹ {msg}"),
                                    Style::default().fg(Color::DarkGray),
                                )));
                                transcript.scroll_to_bottom();
                                Ok(SlashOutcome::Note(msg))
                            } else {
                                let msg = format!(
                                    "{} does not support adjustable thinking levels",
                                    m.model_id
                                );
                                transcript.push_line(Line::from(Span::styled(
                                    format!("  ✗ {msg}"),
                                    Style::default().fg(Color::Red),
                                )));
                                transcript.scroll_to_bottom();
                                Ok(SlashOutcome::Note(msg))
                            }
                        } else if !supported.contains(&lvl) {
                            let allowed = supported
                                .iter()
                                .map(|t| t.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            let msg = format!(
                                "'{}' is not supported by {} (allowed: {allowed})",
                                lvl.as_str(),
                                m.model_id
                            );
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ✗ {msg}"),
                                Style::default().fg(Color::Red),
                            )));
                            transcript.scroll_to_bottom();
                            Ok(SlashOutcome::Note(msg))
                        } else {
                            kernel.set_thinking_level(Some(lvl));
                            save_kernel_preferences(kernel);
                            let msg = format!("Thinking -> {} ({})", lvl.as_str(), m.model_id);
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ✓ {msg}"),
                                Style::default().fg(Color::Green),
                            )));
                            transcript.scroll_to_bottom();
                            Ok(SlashOutcome::Note(format!("Thinking: {}", lvl.as_str())))
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e}");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ {msg}"),
                            Style::default().fg(Color::Red),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(msg))
                    }
                }
            }
        }
        "/mode" => {
            if arg.is_empty() {
                let cur = kernel.approval_mode();
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        format!("Approval mode: {}", cur.as_str()),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                for (m, desc) in [
                    (
                        ApprovalMode::FullAuto,
                        "Auto-approve file edits & bash commands (default)",
                    ),
                    (
                        ApprovalMode::AutoEdit,
                        "Auto-approve edits, read-only & local tests; ask for other bash",
                    ),
                    (
                        ApprovalMode::Suggest,
                        "Auto-approve read-only bash; ask before edits & mutating bash",
                    ),
                ] {
                    let mark = if m == cur { "●" } else { " " };
                    lines.push(Line::from(format!("  {mark} {:<10} {desc}", m.as_str())));
                }
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!("Mode: {}", cur.as_str())))
            } else {
                match ApprovalMode::parse(arg) {
                    Ok(m) => {
                        kernel.set_approval_mode(m);
                        save_kernel_preferences(kernel);
                        let msg = format!("Approval mode -> {}", m.as_str());
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✓ {msg}"),
                            Style::default().fg(Color::Green),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(format!("Mode: {}", m.as_str())))
                    }
                    Err(e) => {
                        let msg = format!("{e}");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ {msg}"),
                            Style::default().fg(Color::Red),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(msg))
                    }
                }
            }
        }
        "/undo" => match kernel.undo_last_turn().await {
            Ok(Some((label, files))) => {
                let remaining = kernel.checkpoint_count();
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        format!(
                            "  ↺ Reverted last turn ({} file(s), {remaining} checkpoint(s) left): {label}",
                            files.len()
                        ),
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                for f in &files {
                    lines.push(Line::from(Span::styled(
                        format!("    - {f}"),
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!("Undid {} file(s)", files.len())))
            }
            Ok(None) => {
                let msg = "Nothing to undo (no file edits recorded in this session)";
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::DarkGray),
                )));
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note("Nothing to undo".into()))
            }
            Err(e) => {
                let msg = format!("Undo failed: {e}");
                transcript.push_line(Line::from(Span::styled(
                    format!("  ✗ {msg}"),
                    Style::default().fg(Color::Red),
                )));
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(msg))
            }
        },
        "/rewind" => Ok(SlashOutcome::RewindLastTurn),
        "/new" => Ok(SlashOutcome::NewSession {
            initial_prompt: (!arg.is_empty()).then(|| arg.to_string()),
        }),
        "/paste-image" | "/image" => Ok(SlashOutcome::PasteClipboardImage),
        "/theme" => {
            if arg.is_empty() {
                let cur = theme::mode();
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        format!("Color theme: {}", cur.as_str()),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                for (m, desc) in [
                    (
                        theme::ThemeMode::Dark,
                        "TrueColor muted dark palette (default)",
                    ),
                    (
                        theme::ThemeMode::Light,
                        "High-contrast TrueColor palette for light terminals",
                    ),
                    (
                        theme::ThemeMode::Ansi,
                        "16-color ANSI palette inheriting terminal colors",
                    ),
                ] {
                    let mark = if m == cur { "●" } else { " " };
                    lines.push(Line::from(format!("  {mark} {:<8} {desc}", m.as_str())));
                }
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!("Theme: {}", cur.as_str())))
            } else {
                match theme::ThemeMode::parse(arg) {
                    Ok(m) => Ok(SlashOutcome::SetTheme(m)),
                    Err(e) => {
                        transcript.push_line(Line::from(Span::styled(
                            format!("  ✗ {e}"),
                            Style::default().fg(Color::Red),
                        )));
                        transcript.scroll_to_bottom();
                        Ok(SlashOutcome::Note(e))
                    }
                }
            }
        }
        "/resume" => {
            let sessions = discover_recent_sessions(&sessions_root_dir(), kernel.cwd(), 10);
            if sessions.is_empty() {
                let msg = "No saved non-empty sessions found";
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::DarkGray),
                )));
                transcript.scroll_to_bottom();
                return Ok(SlashOutcome::Note(msg.into()));
            }
            if arg.is_empty() {
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        "Recent Sessions (run `/resume <idx|id>` or `baekji -c`)",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                for (i, s) in sessions.iter().enumerate() {
                    let model_part = if s.model.is_empty() {
                        String::new()
                    } else {
                        format!(", {}", s.model)
                    };
                    lines.push(Line::from(format!(
                        "  [{}] {} ({}, {}m{model_part}) — {}",
                        i + 1,
                        s.short_id,
                        s.created_label,
                        s.message_count,
                        s.preview
                    )));
                }
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!(
                    "{} recent sessions",
                    sessions.len()
                )))
            } else {
                let chosen = if let Ok(num) = arg.parse::<usize>()
                    && num >= 1
                    && num <= sessions.len()
                {
                    Some(&sessions[num - 1])
                } else {
                    sessions.iter().find(|s| s.short_id.starts_with(arg))
                };
                if let Some(target) = chosen {
                    match kernel.load_session(&target.path).await {
                        Ok(info) => {
                            super::sync_kernel_with_catalog(kernel, catalog);
                            let count = info.message_count;
                            let active_spec = kernel.active_model().display_with_thinking();
                            transcript.clear();
                            transcript.push_line(Line::from(Span::styled(
                                format!(
                                    "  ✓ resumed session {} ({count} messages · {active_spec} · {})",
                                    target.short_id, target.created_label
                                ),
                                Style::default()
                                    .fg(Color::Green)
                                    .add_modifier(Modifier::BOLD),
                            )));
                            if let Some(warn) = info.model_restore_warning {
                                transcript.push_line(Line::from(Span::styled(
                                    format!("  ⚠ {warn}"),
                                    Style::default().fg(Color::Yellow),
                                )));
                            }
                            let max_w = terminal
                                .size()
                                .ok()
                                .map(|sz| sz.width.saturating_sub(8) as usize);
                            transcript.push_lines(render_restored_session(
                                &kernel.session().active_branch_entries(),
                                max_w,
                            ));
                            transcript.scroll_to_bottom();
                            Ok(SlashOutcome::Note(format!(
                                "Resumed {} ({count} msgs · {active_spec})",
                                target.short_id
                            )))
                        }
                        Err(e) => {
                            let msg = format!("Failed to resume {}: {e}", target.short_id);
                            transcript.push_line(Line::from(Span::styled(
                                format!("  ✗ {msg}"),
                                Style::default().fg(Color::Red),
                            )));
                            transcript.scroll_to_bottom();
                            Ok(SlashOutcome::Note(msg))
                        }
                    }
                } else {
                    let msg = format!("No session matching '{arg}'");
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✗ {msg}"),
                        Style::default().fg(Color::Red),
                    )));
                    transcript.scroll_to_bottom();
                    Ok(SlashOutcome::Note(msg))
                }
            }
        }
        "/diff" => {
            let mut git_args: Vec<String> = vec![
                "-C".into(),
                kernel.cwd().to_string_lossy().to_string(),
                "diff".into(),
            ];
            if arg.is_empty() {
                git_args.push("HEAD".into());
            } else {
                git_args.extend(arg.split_whitespace().map(ToString::to_string));
            }
            let out = Command::new("git").args(&git_args).output()?;
            let diff_text = String::from_utf8_lossy(&out.stdout).to_string();
            if diff_text.trim().is_empty() {
                let msg = "Working tree diff is clean";
                transcript.push_line(Line::from(Span::styled(
                    format!("  ✓ {msg}"),
                    Style::default().fg(Color::Green),
                )));
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(msg.into()))
            } else {
                let file_count = diff_text
                    .lines()
                    .filter(|l| l.starts_with("diff --git "))
                    .count();
                let mut lines = vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        format!("git diff ({file_count} file(s))"),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                ];
                lines.extend(format_git_diff_lines(&diff_text, 140));
                transcript.push_lines(lines);
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(format!(
                    "Rendered git diff ({file_count} files)"
                )))
            }
        }
        "/tree" => {
            let summary = kernel.session().format_tree_summary();
            let lines: Vec<Line<'static>> =
                summary.lines().map(|l| Line::from(l.to_string())).collect();
            transcript.push_lines(lines);
            transcript.scroll_to_bottom();
            Ok(SlashOutcome::Note("Rendered session tree".into()))
        }
        "/fork" => {
            if arg.is_empty() {
                let msg = "Usage: /fork <entry-id-prefix>";
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::Yellow),
                )));
                transcript.scroll_to_bottom();
                Ok(SlashOutcome::Note(msg.into()))
            } else {
                let target = kernel
                    .session()
                    .entries()
                    .iter()
                    .find(|e| e.id.starts_with(arg))
                    .map(|e| e.id.clone());
                if let Some(full_id) = target {
                    kernel.session_mut().fork_to(&full_id)?;
                    let msg = format!("Forked active branch to {}", &full_id[..8]);
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✓ {msg}"),
                        Style::default().fg(Color::Green),
                    )));
                    transcript.scroll_to_bottom();
                    Ok(SlashOutcome::Note(msg))
                } else {
                    let msg = format!("No entry matching '{arg}'");
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✗ {msg}"),
                        Style::default().fg(Color::Red),
                    )));
                    transcript.scroll_to_bottom();
                    Ok(SlashOutcome::Note(msg))
                }
            }
        }
        "/compact" => {
            let dropped = kernel.compact_now(8).await?;
            let msg = format!("Compacted {dropped} earlier messages");
            transcript.push_line(Line::from(Span::styled(
                format!("  ✓ {msg}"),
                Style::default().fg(Color::Green),
            )));
            transcript.scroll_to_bottom();
            Ok(SlashOutcome::Note(msg))
        }
        "/context" => {
            let inst = kernel.instruction_report();
            let used = kernel.estimated_context_tokens();
            let (disp_limit, capped) = kernel.display_context_limit_tokens();
            let cap_tag = if capped {
                format!(
                    " ({}k cap of {}k window)",
                    disp_limit / 1000,
                    kernel.context_budget_tokens() / 1000
                )
            } else {
                format!(" ({}k window)", kernel.context_budget_tokens() / 1000)
            };
            let sys_bytes = kernel.system_prompt_bytes();
            let skills = kernel.skills();
            let skill_idx_bytes = if kernel.config().context.inject_skill_index {
                skills
                    .format_prompt_index(DEFAULT_SKILL_INDEX_MAX_BYTES)
                    .len()
            } else {
                0
            };

            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "Context & Instructions ({})",
                        kernel.active_model().display_with_thinking()
                    ),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(format!(
                    "  budget      : ~{}k used{cap_tag} · system prompt {} B (~{} tok)",
                    used / 1000,
                    sys_bytes,
                    sys_bytes / 4
                )),
            ];

            match &inst.user {
                Some(u) => {
                    let trunc = if u.truncated { "  ⚠ truncated" } else { "" };
                    let color = if u.truncated {
                        Color::Yellow
                    } else {
                        Color::Reset
                    };
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  user        : {} ({} B / {} B){trunc}",
                            u.display_path, u.included_bytes, USER_INSTRUCTIONS_MAX_BYTES
                        ),
                        Style::default().fg(color),
                    )));
                }
                None => {
                    let label = if kernel.config().context.inject_user_instructions {
                        "none (~/.config/baekji/AGENTS.md)"
                    } else {
                        "disabled"
                    };
                    lines.push(Line::from(Span::styled(
                        format!("  user        : {label}"),
                        Style::default().fg(Color::DarkGray),
                    )));
                }
            }

            if inst.project.is_empty() {
                let label = if kernel.config().context.inject_project_instructions {
                    "none (AGENTS.md / CLAUDE.md)"
                } else {
                    "disabled"
                };
                lines.push(Line::from(Span::styled(
                    format!("  project     : {label}"),
                    Style::default().fg(Color::DarkGray),
                )));
            } else {
                for p in &inst.project {
                    let trunc = if p.truncated { "  ⚠ truncated" } else { "" };
                    let color = if p.truncated {
                        Color::Yellow
                    } else {
                        Color::Reset
                    };
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  project     : {} ({} B / {} B chain){trunc}",
                            p.display_path, p.included_bytes, PROJECT_INSTRUCTIONS_MAX_BYTES
                        ),
                        Style::default().fg(color),
                    )));
                }
            }

            match &inst.local {
                Some(l) => {
                    let trunc = if l.truncated { "  ⚠ truncated" } else { "" };
                    let color = if l.truncated {
                        Color::Yellow
                    } else {
                        Color::Reset
                    };
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  local       : {} ({} B / {} B){trunc}",
                            l.display_path, l.included_bytes, LOCAL_INSTRUCTIONS_MAX_BYTES
                        ),
                        Style::default().fg(color),
                    )));
                }
                None => {
                    lines.push(Line::from(Span::styled(
                        "  local       : none (AGENTS.local.md)",
                        Style::default().fg(Color::DarkGray),
                    )));
                }
            }

            lines.push(Line::from(format!(
                "  skills      : {} discovered (index {} B / {} B)",
                skills.list().len(),
                skill_idx_bytes,
                DEFAULT_SKILL_INDEX_MAX_BYTES
            )));

            transcript.push_lines(lines);
            transcript.scroll_to_bottom();
            Ok(SlashOutcome::Note(format!(
                "Context: {} B instructions · {} skills",
                inst.total_included_bytes(),
                skills.list().len()
            )))
        }
        "/hooks" => {
            let hooks = &kernel.config().hooks;
            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        "Shell Hooks ({} pre_tool · {} post_edit)",
                        hooks.pre_tool.len(),
                        hooks.post_edit.len()
                    ),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            if hooks.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  (no hooks configured — add `.baekji/hooks.yaml` or `~/.config/baekji/hooks.yaml`)",
                    Style::default().fg(Color::DarkGray),
                )));
                lines.push(Line::from(Span::styled(
                    "  Example: post_edit: [{ path_glob: \"*.rs\", command: \"rustfmt $BAEKJI_TARGET_PATH\" }]",
                    Style::default().fg(Color::DarkGray),
                )));
            } else {
                for r in &hooks.pre_tool {
                    let tool = r.tool.as_deref().unwrap_or("*");
                    lines.push(Line::from(format!(
                        "  [pre_tool:{tool}] {} ({}s)",
                        r.command, r.timeout_sec
                    )));
                }
                for r in &hooks.post_edit {
                    let glob = r.path_glob.as_deref().unwrap_or("*");
                    lines.push(Line::from(format!(
                        "  [post_edit:{glob}] {} ({}s)",
                        r.command, r.timeout_sec
                    )));
                }
            }
            transcript.push_lines(lines);
            transcript.scroll_to_bottom();
            Ok(SlashOutcome::Note(format!(
                "Hooks: {} active",
                hooks.total_rules()
            )))
        }
        "/permissions" => handle_permissions_command(transcript, kernel, arg),
        "/skills" => {
            let list: Vec<Line<'static>> = kernel
                .skills()
                .list()
                .into_iter()
                .map(|s| Line::from(format!("  /skill:{} — {}", s.name, s.description)))
                .collect();
            if list.is_empty() {
                transcript.push_line(Line::from("  (no skills found in ~/.agents/skills)"));
            } else {
                transcript.push_lines(list);
            }
            transcript.scroll_to_bottom();
            Ok(SlashOutcome::Note("Listed available skills".into()))
        }
        "/review" | "/eval" => {
            let spec = if arg.is_empty() {
                "Audit current git diff for correctness, edge cases, and regressions."
            } else {
                arg
            };
            let note = run_streaming_diff_review(
                terminal,
                transcript,
                kernel,
                events,
                header_model,
                header_thinking,
                header_thinking_supported,
                header_right,
                show_trace,
                spec,
            )
            .await?;
            Ok(SlashOutcome::Note(note))
        }
        _ => {
            let msg = format!("Unknown command '{head}' (try /help)");
            transcript.push_line(Line::from(Span::styled(
                format!("  ✗ {msg}"),
                Style::default().fg(Color::Red),
            )));
            transcript.scroll_to_bottom();
            Ok(SlashOutcome::Note(msg))
        }
    }
}

pub fn save_kernel_preferences(kernel: &AgentKernel) {
    let m = kernel.active_model();
    let prefs = UserPreferences {
        last_model: if kernel.is_provider_configured() {
            Some(m.canonical_key())
        } else {
            None
        },
        last_thinking: m.thinking,
        approval_mode: Some(kernel.approval_mode()),
        theme: Some(theme::mode().as_str().to_string()),
    };
    let _ = prefs.save(UserPreferences::default_path());
}

#[allow(clippy::too_many_arguments)]
async fn run_streaming_diff_review(
    terminal: &mut InlineTerminal,
    transcript: &mut Transcript,
    kernel: &AgentKernel,
    events: &mut EventStream,
    header_model: &str,
    header_thinking: &str,
    header_thinking_supported: bool,
    header_right: &str,
    show_trace: bool,
    spec: &str,
) -> Result<String> {
    let cancel = CancellationToken::new();
    let (etx, mut erx) = mpsc::unbounded_channel();
    let reviewer_label = kernel.active_model().canonical_key();
    let eval_fut = kernel.review_diff(spec, etx, cancel.clone());
    tokio::pin!(eval_fut);

    let started = Instant::now();
    let mut tick_interval = tokio::time::interval(Duration::from_millis(100));
    let mut spinner_tick = 0usize;
    let empty_input = InputBuffer::default();
    let mut live_headline = format!("Running read-only review ({reviewer_label})...");
    let mut review_toast = super::TransientToast::default();
    let mut last_review_ctrl_c: Option<Instant> = None;

    transcript.push_lines(vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  ▶ /review ({reviewer_label}) {spec}"),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
    ]);
    transcript.scroll_to_bottom();

    let res = loop {
        let now = Instant::now();
        let elapsed = started.elapsed().as_secs_f64();
        let toast_part = review_toast
            .active(now)
            .map(|m| format!(" · {m}"))
            .unwrap_or_default();
        let scroll_part = transcript
            .scroll_badge()
            .map(|b| format!(" · {b}"))
            .unwrap_or_default();
        let screen = ScreenState {
            header_model: header_model.to_string(),
            header_thinking: header_thinking.to_string(),
            header_thinking_supported,
            header_right: header_right.to_string(),
            status_left: format!(
                "/review ({reviewer_label}) · {elapsed:.1}s{toast_part}{scroll_part}"
            ),
            status_right: "Esc cancel".to_string(),
            status_warn: false,
            busy: true,
            queued_count: 0,
            spinner_tick,
            live_headline: format!("{live_headline} ({elapsed:.1}s)"),
            live_preview: &[],
            live_tail: String::new(),
            input: &empty_input,
            secret_prompt_provider: None,
            completion: None,
            pending_question: None,
            pending_approval: None,
            permissions_panel: None,
        };
        terminal.draw(transcript, &screen)?;

        tokio::select! {
            out = &mut eval_fut => break out,
            _ = tick_interval.tick() => {
                spinner_tick = spinner_tick.wrapping_add(1);
            }
            Some(ev) = erx.recv() => {
                match ev {
                    EvalStreamEvent::Text(t) => {
                        let lines: Vec<Line<'static>> = t
                            .lines()
                            .map(|l| Line::from(Span::styled(
                                format!("  [eval] {l}"),
                                Style::default().fg(Color::Cyan),
                            )))
                            .collect();
                        live_headline = "Streaming diff review...".into();
                        transcript.push_lines(lines);
                    }
                    EvalStreamEvent::Thinking(t) => {
                        live_headline = format!("Review reasoning ({} chars)...", t.chars().count());
                        if show_trace {
                            let lines: Vec<Line<'static>> = t
                                .lines()
                                .take(8)
                                .map(|l| Line::from(Span::styled(
                                    format!("  [eval⋯] {l}"),
                                    Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
                                )))
                                .collect();
                            transcript.push_lines(lines);
                        }
                    }
                    EvalStreamEvent::ToolUse { name, summary } => {
                        live_headline = format!("Review tool {name}: {summary}");
                        transcript.push_line(Line::from(Span::styled(
                            format!("  [eval:tool] {name} {summary}"),
                            Style::default().fg(Color::Yellow),
                        )));
                    }
                }
            }
            Some(Ok(ev)) = events.next() => {
                match ev {
                    Event::Key(k) => {
                        if k.kind == KeyEventKind::Release {
                            continue;
                        }
                        if k.code == KeyCode::PageUp {
                            transcript.scroll_up(10);
                            continue;
                        }
                        if k.code == KeyCode::PageDown {
                            transcript.scroll_down(10);
                            continue;
                        }
                        let key_now = Instant::now();
                        match super::decide_busy_interrupt(
                            k,
                            transcript.has_selection(),
                            false,
                            last_review_ctrl_c,
                            key_now,
                        ) {
                            super::BusyInterruptDecision::CopySelection => {
                                if let Some(msg) = super::copy_active_selection(transcript) {
                                    review_toast.set(msg, key_now);
                                }
                                last_review_ctrl_c = None;
                            }
                            super::BusyInterruptDecision::NoSelectionHint => {
                                review_toast.set(super::NO_SELECTION_COPY_HINT, key_now);
                                last_review_ctrl_c = None;
                            }
                            super::BusyInterruptDecision::ClearSelection => {
                                transcript.clear_selection();
                                last_review_ctrl_c = None;
                            }
                            super::BusyInterruptDecision::ArmCtrlC => {
                                last_review_ctrl_c = Some(key_now);
                                review_toast.set(
                                    "Press Ctrl+C again to cancel (or Esc)",
                                    key_now,
                                );
                            }
                            super::BusyInterruptDecision::CancelTurn => {
                                last_review_ctrl_c = None;
                                review_toast.clear();
                                cancel.cancel();
                                live_headline = "Cancelling review...".into();
                            }
                            super::BusyInterruptDecision::ClearInput
                            | super::BusyInterruptDecision::PassThrough => {
                                last_review_ctrl_c = None;
                            }
                        }
                    }
                    Event::Mouse(m) => {
                        let mut toast = String::new();
                        super::handle_mouse_event(transcript, m, &mut toast);
                        if !toast.is_empty() {
                            review_toast.set(toast, Instant::now());
                        }
                    }
                    _ => {}
                }
            }
        }
    };

    match res {
        Ok(v) => {
            let (badge, color) = if v.passed {
                ("PASS", Color::Green)
            } else {
                ("FAIL", Color::Red)
            };
            transcript.push_line(Line::from(Span::styled(
                format!("  ✓ /review ({}) -> {badge}", v.model),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )));
            Ok(format!("Review ({}): {badge}", v.model))
        }
        Err(e) => {
            transcript.push_line(Line::from(Span::styled(
                format!("  ✗ /review error: {e}"),
                Style::default().fg(Color::Red),
            )));
            Ok(format!("Review error: {e}"))
        }
    }
}

pub fn run_user_shell_escape(
    transcript: &mut Transcript,
    cwd: &std::path::Path,
    cmd: &str,
) -> Result<()> {
    let out = Command::new("bash")
        .args(["-c", cmd])
        .current_dir(cwd)
        .output()?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let rc = out.status.code().unwrap_or(1);
    let color = if rc == 0 { Color::Green } else { Color::Red };
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("$ {cmd} [exit={rc}]"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )),
    ];
    for l in combined.lines().take(30) {
        lines.push(Line::from(vec![
            Span::styled("  │ ", Style::default().fg(Color::DarkGray)),
            Span::raw(l.to_string()),
        ]));
    }
    transcript.push_lines(lines);
    transcript.scroll_to_bottom();
    Ok(())
}

fn push_help_lines(transcript: &mut Transcript) {
    transcript.push_lines(vec![
        Line::from(""),
        Line::from(Span::styled(
            "Slash Commands",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  /connect [provider] Connect OAuth or API key (masked, 0600)"),
        Line::from("  /disconnect <prov>  Remove saved provider credentials"),
        Line::from("  /model [spec|ref]   Switch provider/model or `/model refresh`"),
        Line::from("  /thinking [level]   Set thinking level supported by active model"),
        Line::from("  /mode [level]       Set approval mode (full-auto / auto-edit / suggest)"),
        Line::from(
            "  /permissions [...]  Inspect or edit allow/ask/deny rules (--local supported)",
        ),
        Line::from("  /undo               Revert workspace files changed in the last turn"),
        Line::from("  /rewind             Rewind last turn (conversation + files; or Esc×2)"),
        Line::from("  /theme [name]       Switch color theme (dark / light / ansi)"),
        Line::from("  /trace              Toggle thinking trace display (Ctrl+T)"),
        Line::from("                      Toggle expanded tool outputs (Ctrl+O)"),
        Line::from("  /new [prompt]       Start a fresh session (keeps previous for /resume)"),
        Line::from("  /resume [id|idx]    List or resume a recent workspace session"),
        Line::from("  /diff [git-args]    Show colored git diff for current workspace"),
        Line::from("  /tree               Show append-only session branch tree"),
        Line::from("  /fork <id-prefix>   Fork active branch from a prior message"),
        Line::from("  /compact            Compact earlier messages to free context"),
        Line::from("  /context            Inspect active instructions, skills, and context budget"),
        Line::from("  /review             Read-only diff review with active model"),
        Line::from("  /hooks              Show active pre_tool & post_edit shell hooks"),
        Line::from("  /skills             List discovered ~/.agents/skills/*/SKILL.md"),
        Line::from("  /skill:<name> ...   Inject a skill body on demand"),
        Line::from("  /copy               Copy last assistant response to clipboard"),
        Line::from("  /paste-image        Attach clipboard image (Alt+V / Ctrl+V / drag-drop)"),
        Line::from("  /clear              Clear terminal screen (Ctrl+L)"),
        Line::from("  !<shell command>    Run a local shell command inline"),
        Line::from("  /quit               Exit baekji cleanly"),
    ]);
    transcript.scroll_to_bottom();
}

fn handle_permissions_command(
    transcript: &mut Transcript,
    kernel: &mut AgentKernel,
    arg: &str,
) -> Result<SlashOutcome> {
    let mut rest = arg.trim();
    let mut local = false;
    if let Some(after) = rest.strip_prefix("--local") {
        local = true;
        rest = after.trim();
    }

    if rest.is_empty() {
        return Ok(SlashOutcome::OpenPermissionsPanel { local });
    }

    let mut split = rest.splitn(2, char::is_whitespace);
    let sub = split.next().unwrap_or("").to_ascii_lowercase();
    let mut pat = split.next().unwrap_or("").trim();
    if let Some(after) = pat.strip_prefix("--local") {
        local = true;
        pat = after.trim();
    }
    let pat = pat.trim_matches(['"', '\'']).trim();

    match sub.as_str() {
        "allow" | "ask" | "deny" => {
            if pat.is_empty() {
                let msg =
                    format!("Usage: /permissions [--local] {sub} <pattern> (e.g. `git commit *`)");
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::Yellow),
                )));
                return Ok(SlashOutcome::Note(msg));
            }
            match kernel.add_permission_rule(&sub, pat, local) {
                Ok((added, path)) => {
                    let verb = if added { "Added" } else { "Already present" };
                    let msg = format!("{verb} [{sub}] `{pat}` ({})", path.display());
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✓ {msg}"),
                        Style::default().fg(Color::Green),
                    )));
                    Ok(SlashOutcome::Note(msg))
                }
                Err(e) => {
                    let msg = format!("Failed to save rule: {e}");
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✗ {msg}"),
                        Style::default().fg(Color::Red),
                    )));
                    Ok(SlashOutcome::Note(msg))
                }
            }
        }
        "remove" | "rm" | "del" => {
            if pat.is_empty() {
                let msg = "Usage: /permissions [--local] remove <pattern>";
                transcript.push_line(Line::from(Span::styled(
                    format!("  ℹ {msg}"),
                    Style::default().fg(Color::Yellow),
                )));
                return Ok(SlashOutcome::Note(msg.into()));
            }
            match kernel.remove_permission_rule(pat, local) {
                Ok((removed, path)) => {
                    let msg = if removed {
                        format!("Removed rule `{pat}` from {}", path.display())
                    } else {
                        format!("Rule `{pat}` not found in {}", path.display())
                    };
                    transcript.push_line(Line::from(Span::styled(
                        format!("  {} {msg}", if removed { "✓" } else { "ℹ" }),
                        Style::default().fg(if removed {
                            Color::Green
                        } else {
                            Color::DarkGray
                        }),
                    )));
                    Ok(SlashOutcome::Note(msg))
                }
                Err(e) => {
                    let msg = format!("Failed to remove rule: {e}");
                    transcript.push_line(Line::from(Span::styled(
                        format!("  ✗ {msg}"),
                        Style::default().fg(Color::Red),
                    )));
                    Ok(SlashOutcome::Note(msg))
                }
            }
        }
        "reset" => match kernel.reset_permission_rules(local) {
            Ok(path) => {
                let msg = format!("Reset custom rules in {}", path.display());
                transcript.push_line(Line::from(Span::styled(
                    format!("  ✓ {msg}"),
                    Style::default().fg(Color::Green),
                )));
                Ok(SlashOutcome::Note(msg))
            }
            Err(e) => {
                let msg = format!("Failed to reset rules: {e}");
                transcript.push_line(Line::from(Span::styled(
                    format!("  ✗ {msg}"),
                    Style::default().fg(Color::Red),
                )));
                Ok(SlashOutcome::Note(msg))
            }
        },
        _ => {
            let msg = format!(
                "Unknown /permissions action '{sub}' (use allow | ask | deny | remove | reset)"
            );
            transcript.push_line(Line::from(Span::styled(
                format!("  ✗ {msg}"),
                Style::default().fg(Color::Red),
            )));
            Ok(SlashOutcome::Note(msg))
        }
    }
}

/// Copies UTF-8 text to clipboard immediately via OSC 52 (works in Windows Terminal, VS Code,
/// Ghostty, Kitty, WezTerm, iTerm2, tmux, and SSH) and mirrors asynchronously into the native OS
/// clipboard tool (`pbcopy`, `wl-copy`, `xclip`, `xsel`, or WSL2 PowerShell UTF-8 `Set-Clipboard`).
pub fn copy_to_clipboard(text: &str) {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let mut stdout = io::stdout();
    let _ = write!(stdout, "\x1b]52;c;{encoded}\x07");
    let _ = stdout.flush();

    let owned = text.to_string();
    let _ = std::thread::Builder::new()
        .name("baekji-clip".into())
        .spawn(move || {
            let _ = copy_via_native_clipboard(&owned);
        });
}

fn copy_via_native_clipboard(text: &str) -> bool {
    use std::process::Stdio;
    let try_pipe = |prog: &str, args: &[&str]| -> bool {
        let Ok(mut child) = Command::new(prog)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        child.wait().is_ok_and(|s| s.success())
    };

    #[cfg(target_os = "macos")]
    {
        if try_pipe("pbcopy", &[]) {
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WSL_DISTRO_NAME").is_some()
            && try_pipe(
                "powershell.exe",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); Set-Clipboard -Value ([Console]::In.ReadToEnd())",
                ],
            )
        {
            return true;
        }
        if try_pipe("wl-copy", &[])
            || try_pipe("xclip", &["-selection", "clipboard"])
            || try_pipe("xsel", &["--clipboard", "--input"])
        {
            return true;
        }
    }
    false
}
