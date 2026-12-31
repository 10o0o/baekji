use crate::tui::completion::CompletionPopup;
use crate::tui::input::InputBuffer;
use crate::tui::permissions_ui::ActivePermissionsPanel;
use crate::tui::question_ui::ActiveQuestionPrompt;
use anyhow::Result;
use baekji_core::PermissionRules;
use baekji_protocol::ApprovalMode;
use crossterm::cursor::MoveTo;
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
#[cfg(test)]
use ratatui::widgets::{Scrollbar, ScrollbarOrientation, ScrollbarState};
use ratatui::{Terminal, TerminalOptions, Viewport};
use std::fmt::Write as _;
use std::io::{self, Write as _};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Runtime-switchable color palette supporting Dark (default), Light (white terminal),
/// and ANSI 16-color (inherits terminal native palette).
pub mod theme {
    use ratatui::style::Color;
    use std::sync::atomic::{AtomicU8, Ordering};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(u8)]
    pub enum ThemeMode {
        Dark = 0,
        Light = 1,
        Ansi = 2,
    }

    impl ThemeMode {
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Dark => "dark",
                Self::Light => "light",
                Self::Ansi => "ansi",
            }
        }

        pub fn parse(raw: &str) -> Result<Self, String> {
            match raw.trim().to_ascii_lowercase().as_str() {
                "dark" => Ok(Self::Dark),
                "light" => Ok(Self::Light),
                "ansi" | "native" | "16" => Ok(Self::Ansi),
                other => Err(format!("invalid theme '{other}' (use dark|light|ansi)")),
            }
        }
    }

    static ACTIVE_THEME: AtomicU8 = AtomicU8::new(ThemeMode::Dark as u8);

    pub fn set_mode(mode: ThemeMode) {
        ACTIVE_THEME.store(mode as u8, Ordering::Relaxed);
    }

    pub fn mode() -> ThemeMode {
        match ACTIVE_THEME.load(Ordering::Relaxed) {
            1 => ThemeMode::Light,
            2 => ThemeMode::Ansi,
            _ => ThemeMode::Dark,
        }
    }

    pub fn accent() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(56, 189, 248), // Sky 400
            ThemeMode::Light => Color::Rgb(3, 105, 161), // Sky 700
            ThemeMode::Ansi => Color::Cyan,
        }
    }

    pub fn amber() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(251, 191, 36), // Amber 400
            ThemeMode::Light => Color::Rgb(180, 83, 9),  // Amber 700
            ThemeMode::Ansi => Color::Yellow,
        }
    }

    pub fn green() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(74, 222, 128), // Green 400
            ThemeMode::Light => Color::Rgb(21, 128, 61), // Green 700
            ThemeMode::Ansi => Color::Green,
        }
    }

    pub fn red() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(248, 113, 113), // Red 400
            ThemeMode::Light => Color::Rgb(185, 28, 28),  // Red 700
            ThemeMode::Ansi => Color::Red,
        }
    }

    pub fn purple() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(192, 132, 252), // Purple 400
            ThemeMode::Light => Color::Rgb(126, 34, 206), // Purple 700
            ThemeMode::Ansi => Color::Magenta,
        }
    }

    pub fn text() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(226, 232, 240), // Slate 200
            ThemeMode::Light => Color::Rgb(15, 23, 42),   // Slate 900
            ThemeMode::Ansi => Color::Reset,
        }
    }

    pub fn muted() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(148, 163, 184), // Slate 400
            ThemeMode::Light => Color::Rgb(71, 85, 105),  // Slate 600
            ThemeMode::Ansi => Color::Gray,
        }
    }

    pub fn dim() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(100, 116, 139), // Slate 500
            ThemeMode::Light => Color::Rgb(100, 116, 139), // Slate 500
            ThemeMode::Ansi => Color::DarkGray,
        }
    }

    pub fn border() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(71, 85, 105), // Slate 600
            ThemeMode::Light => Color::Rgb(203, 213, 225), // Slate 300
            ThemeMode::Ansi => Color::DarkGray,
        }
    }

    pub fn sel_bg() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(30, 41, 59),     // Slate 800
            ThemeMode::Light => Color::Rgb(241, 245, 249), // Slate 100
            ThemeMode::Ansi => Color::DarkGray,
        }
    }

    pub fn user_bg() -> Color {
        match mode() {
            ThemeMode::Dark => Color::Rgb(23, 37, 58), // Cool Slate-Sky tint
            ThemeMode::Light => Color::Rgb(224, 242, 254), // Sky 100
            ThemeMode::Ansi => Color::DarkGray,
        }
    }
}

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_TRANSCRIPT_LINES: usize = 6000;

/// Transcript buffer supporting both native terminal scrollback (`Viewport::Inline` + `insert_before`)
/// and in-memory `TestBackend` rendering for unit tests.
#[derive(Debug, Default)]
pub struct Transcript {
    lines: Vec<Line<'static>>,
    pending_flush: Vec<Line<'static>>,
    /// Distance in visual rows above the bottom (`0` = pinned to latest output).
    scroll_from_bottom: usize,
    last_max_scroll: usize,
}

impl Transcript {
    pub fn push_line(&mut self, line: Line<'static>) {
        self.pending_flush.push(line.clone());
        self.lines.push(line);
        self.trim_cap();
    }

    pub fn push_lines(&mut self, lines: Vec<Line<'static>>) {
        if lines.is_empty() {
            return;
        }
        self.pending_flush.extend(lines.iter().cloned());
        self.lines.extend(lines);
        self.trim_cap();
    }

    pub fn take_pending_flush(&mut self) -> Vec<Line<'static>> {
        std::mem::take(&mut self.pending_flush)
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.pending_flush.clear();
        self.scroll_from_bottom = 0;
        self.last_max_scroll = 0;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    fn trim_cap(&mut self) {
        if self.lines.len() > MAX_TRANSCRIPT_LINES {
            let excess = self.lines.len() - MAX_TRANSCRIPT_LINES;
            self.lines.drain(..excess);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ApprovalView<'a> {
    pub tool_name: &'a str,
    pub summary: &'a str,
    pub reason: Option<&'a str>,
    pub suggested_prefix: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub struct PermissionsPanelView<'a> {
    pub panel: &'a ActivePermissionsPanel,
    pub mode: ApprovalMode,
    pub rules: &'a PermissionRules,
}

pub struct ScreenState<'a> {
    pub header_model: String,
    pub header_thinking: String,
    pub header_thinking_supported: bool,
    pub header_right: String,
    pub status_left: String,
    pub status_right: String,
    pub status_warn: bool,
    pub busy: bool,
    pub queued_count: usize,
    pub spinner_tick: usize,
    pub live_headline: String,
    pub live_preview: &'a [Line<'static>],
    pub live_tail: String,
    pub input: &'a InputBuffer,
    pub secret_prompt_provider: Option<&'a str>,
    pub completion: Option<&'a CompletionPopup>,
    pub pending_question: Option<&'a ActiveQuestionPrompt>,
    pub pending_approval: Option<ApprovalView<'a>>,
    pub permissions_panel: Option<PermissionsPanelView<'a>>,
}

/// Manages a Codex/Claude-Code-style `Viewport::Inline` terminal with native terminal scrollback.
/// Bottom-anchored inline TUI terminal backed by `Viewport::Fixed` at the bottom rows of the
/// terminal (NO `AlternateScreen`, NO mouse capture).
/// - The input box, status bar, and interactive cards stay pinned to the bottom of the screen
///   even when the conversation has only a few lines (just like Claude Code / Codex / OpenCode).
/// - Committed transcript lines write directly above the bottom pane as native UTF-8 + ANSI text,
///   flowing naturally into native terminal scrollback so wheel scroll, drag-to-copy, and terminal
///   search work simultaneously at all times with zero CJK spacing bugs.
pub struct InlineTerminal {
    term: Terminal<CrosstermBackend<io::Stdout>>,
    current_height: u16,
    history_rows: u16,
    last_term_w: u16,
    last_term_h: u16,
}

impl InlineTerminal {
    pub fn enter() -> Result<Self> {
        let (term_w, term_h) = crossterm::terminal::size().unwrap_or((80, 24));
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, Clear(ClearType::All), MoveTo(0, 0))?;
        let initial_h = 4u16.min(term_h.max(1));
        let pane_y = term_h.saturating_sub(initial_h);
        let term = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, pane_y, term_w, initial_h)),
            },
        )?;
        Ok(Self {
            term,
            current_height: initial_h,
            history_rows: 0,
            last_term_w: term_w,
            last_term_h: term_h,
        })
    }

    pub fn size(&self) -> io::Result<ratatui::layout::Size> {
        let (w, h) = crossterm::terminal::size()?;
        Ok(ratatui::layout::Size::new(w, h))
    }

    pub fn clear_all(&mut self, transcript: &mut Transcript) -> Result<()> {
        transcript.clear();
        let (term_w, term_h) = crossterm::terminal::size().unwrap_or((80, 24));
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, Clear(ClearType::All), MoveTo(0, 0))?;
        self.current_height = 4u16.min(term_h.max(1));
        self.history_rows = 0;
        self.last_term_w = term_w;
        self.last_term_h = term_h;
        let pane_y = term_h.saturating_sub(self.current_height);
        self.term = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, pane_y, term_w, self.current_height)),
            },
        )?;
        Ok(())
    }

    pub fn suspend_for_external_io(&mut self) -> Result<()> {
        self.clear_bottom_pane(self.last_term_h)?;
        let resume_y = self.history_rows.min(self.last_term_h.saturating_sub(1));
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, MoveTo(0, resume_y))?;
        let _ = self.term.show_cursor();
        Ok(())
    }

    pub fn resume_after_external_io(&mut self) -> Result<()> {
        let (term_w, term_h) = crossterm::terminal::size().unwrap_or((80, 24));
        let (_, cur_y) = crossterm::cursor::position().unwrap_or((0, self.history_rows));
        self.current_height = 4u16.min(term_h.max(1));
        self.last_term_w = term_w;
        self.last_term_h = term_h;
        let max_hist = term_h.saturating_sub(self.current_height);
        if cur_y > max_hist {
            let extra = (cur_y - max_hist) as usize;
            let mut stdout = io::stdout();
            let mut seq = String::new();
            let _ = write!(seq, "\x1b[{};1H{}", term_h.max(1), "\n".repeat(extra));
            stdout.write_all(seq.as_bytes())?;
            stdout.flush()?;
            self.history_rows = max_hist;
        } else {
            self.history_rows = cur_y;
        }
        self.term = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, max_hist, term_w, self.current_height)),
            },
        )?;
        Ok(())
    }

    pub fn finish_cleanly(&mut self) -> Result<()> {
        let _ = self.clear_bottom_pane(self.last_term_h);
        let exit_y = self.history_rows.min(self.last_term_h.saturating_sub(1));
        let mut stdout = io::stdout();
        let _ = crossterm::execute!(stdout, MoveTo(0, exit_y));
        let _ = self.term.show_cursor();
        Ok(())
    }

    pub fn draw(&mut self, transcript: &mut Transcript, state: &ScreenState<'_>) -> Result<()> {
        let _ = crossterm::execute!(io::stdout(), BeginSynchronizedUpdate);
        let res = self.draw_inner(transcript, state);
        let _ = crossterm::execute!(io::stdout(), EndSynchronizedUpdate);
        res
    }

    fn clear_bottom_pane(&self, term_h: u16) -> Result<()> {
        let old_top = self
            .last_term_h
            .saturating_sub(self.current_height)
            .min(term_h.saturating_sub(1));
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, MoveTo(0, old_top), Clear(ClearType::FromCursorDown))?;
        Ok(())
    }

    /// Reflows the entire in-memory transcript cleanly whenever terminal width or height changes
    /// (e.g. split pane <-> fullscreen), clearing stale hard-wrapped lines & ghost borders and
    /// re-anchoring the bottom pane at `(0, term_h - desired_h)`.
    fn reflow_all_history(
        &mut self,
        all_lines: &[Line<'static>],
        term_w: u16,
        term_h: u16,
        desired_h: u16,
    ) -> Result<()> {
        let new_max_hist = term_h.saturating_sub(desired_h);
        let (out, next_history_rows) = build_reflow_sequence(all_lines, term_w, term_h, desired_h);
        let mut stdout = io::stdout();
        stdout.write_all(out.as_bytes())?;
        stdout.flush()?;

        self.history_rows = next_history_rows;
        self.current_height = desired_h;
        self.last_term_w = term_w;
        self.last_term_h = term_h;
        self.term = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, new_max_hist, term_w, desired_h)),
            },
        )?;
        Ok(())
    }

    /// Flushes newly committed lines above the bottom-anchored pane (and/or resizes/repositions
    /// the bottom pane) in a single atomic write so history grows naturally from the top while the
    /// input box & status bar remain pinned to the bottom of the screen at all times.
    fn sync_history_and_pane(
        &mut self,
        lines: &[Line<'static>],
        term_w: u16,
        term_h: u16,
        desired_h: u16,
    ) -> Result<()> {
        let pane_changed = desired_h != self.current_height;
        if lines.is_empty() && !pane_changed {
            return Ok(());
        }

        let old_top = self
            .last_term_h
            .saturating_sub(self.current_height)
            .min(term_h.saturating_sub(1));
        let new_max_hist = term_h.saturating_sub(desired_h);
        let start_row = self.history_rows.min(term_h.saturating_sub(1));

        let mut out = String::with_capacity(lines.len().saturating_mul(96) + 64);
        // 1. Erase previous bottom pane completely so history writes cleanly over blank cells.
        let _ = write!(out, "\x1b[{};1H\x1b[J", old_top + 1);

        let (next_history_rows, extra_scroll) =
            compute_bottom_scroll_plan(start_row, lines.len(), term_h, desired_h);

        if !lines.is_empty() {
            // 2. Write committed ANSI lines starting right after previous history row.
            let _ = write!(out, "\x1b[{};1H", start_row + 1);
            for line in lines {
                format_line_ansi_into(line, " ", &mut out);
                out.push_str("\r\n");
            }
        }

        if extra_scroll > 0 {
            // 3. Scroll up naturally at the bottom row so overflow pushes into native scrollback
            //    and leaves `desired_h` clean rows for the bottom-pinned pane.
            let _ = write!(out, "\x1b[{};1H", term_h.max(1));
            for _ in 0..extra_scroll {
                out.push('\n');
            }
        }

        let mut stdout = io::stdout();
        stdout.write_all(out.as_bytes())?;
        stdout.flush()?;

        self.history_rows = next_history_rows;
        self.current_height = desired_h;
        self.last_term_w = term_w;
        self.last_term_h = term_h;
        self.term = Terminal::with_options(
            CrosstermBackend::new(io::stdout()),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, new_max_hist, term_w, desired_h)),
            },
        )?;
        Ok(())
    }

    fn draw_inner(&mut self, transcript: &mut Transcript, state: &ScreenState<'_>) -> Result<()> {
        let size = self.size()?;
        let term_w = size.width;
        let term_h = size.height;

        // 1. Compute exact needed height for the bottom-anchored live region.
        let padded_width = term_w.saturating_sub(2).max(10);
        let input_text_width = padded_width.saturating_sub(4).max(4);
        let (_, _, visual_input_rows) = state.input.visual_cursor_and_rows(input_text_width);
        let max_input_rows = if state.busy { 4 } else { 6 };
        let input_box_height = visual_input_rows.clamp(1, max_input_rows) + 2;

        let perm_height = state
            .permissions_panel
            .map(|p| p.panel.desired_height(p.rules))
            .unwrap_or(0);
        let question_height = if perm_height > 0 {
            0u16
        } else {
            state
                .pending_question
                .map(|q| q.desired_height())
                .unwrap_or(0)
        };
        let approval_height = if perm_height > 0 || question_height > 0 {
            0u16
        } else {
            match state.pending_approval {
                Some(view) if view.reason.is_some() => 6u16,
                Some(_) => 5u16,
                None => 0u16,
            }
        };
        let pop_height = if perm_height == 0 && question_height == 0 && approval_height == 0 {
            state
                .completion
                .map(|pop| (pop.items.len() as u16).clamp(1, 7) + 2)
                .unwrap_or(0)
        } else {
            0u16
        };
        let activity_height =
            if state.busy && perm_height == 0 && question_height == 0 && approval_height == 0 {
                1u16
            } else {
                0u16
            };

        let mut live_wrapped: Vec<Line<'static>> = Vec::new();
        if state.busy {
            let content_w = term_w.saturating_sub(2).max(4) as usize;
            for line in state.live_preview {
                wrap_styled_line(line, content_w, &mut live_wrapped);
            }
            if !state.live_tail.is_empty() {
                let live = Line::from(vec![
                    Span::styled(state.live_tail.clone(), Style::default().fg(theme::text())),
                    Span::styled("▍", Style::default().fg(theme::accent())),
                ]);
                wrap_styled_line(&live, content_w, &mut live_wrapped);
            }
            if live_wrapped.len() > 14 {
                let start = live_wrapped.len() - 14;
                live_wrapped = live_wrapped[start..].to_vec();
            }
        }
        let live_height = live_wrapped.len() as u16;

        let desired_h = (live_height
            + activity_height
            + perm_height
            + question_height
            + approval_height
            + pop_height
            + input_box_height
            + 1)
        .min(term_h.saturating_sub(1).max(4))
        .max(4);

        // 2. If terminal dimensions changed (split <-> fullscreen), reflow the entire transcript
        //    at the new width so lines never stay stuck at narrow split wrapping.
        let pending = transcript.take_pending_flush();
        let resized = term_w != self.last_term_w || term_h != self.last_term_h;
        if resized && term_w >= 8 {
            self.reflow_all_history(&transcript.lines, term_w, term_h, desired_h)?;
        } else {
            let mut wrapped: Vec<Line<'static>> = Vec::new();
            if !pending.is_empty() && term_w >= 8 {
                let content_w = term_w.saturating_sub(2).max(4) as usize;
                wrapped.reserve(pending.len());
                for line in &pending {
                    wrap_styled_line(line, content_w, &mut wrapped);
                }
            }
            self.sync_history_and_pane(&wrapped, term_w, term_h, desired_h)?;
        }

        // 3. Render only the compact live bottom area inside `Viewport::Inline`.
        self.term.draw(|frame| {
            let area = frame.area();
            if area.height < 4 || area.width < 24 {
                let msg = Paragraph::new("Terminal too small (min 24x4)")
                    .style(Style::default().fg(theme::muted()));
                frame.render_widget(msg, area);
                return;
            }

            let mut constraints = Vec::new();
            if live_height > 0 {
                constraints.push(Constraint::Length(live_height));
            }
            if activity_height > 0 {
                constraints.push(Constraint::Length(activity_height));
            }
            if perm_height > 0 {
                constraints.push(Constraint::Length(perm_height));
            } else if question_height > 0 {
                constraints.push(Constraint::Length(question_height));
            } else if approval_height > 0 {
                constraints.push(Constraint::Length(approval_height));
            }
            if pop_height > 0 {
                constraints.push(Constraint::Length(pop_height));
            }
            constraints.push(Constraint::Length(input_box_height));
            constraints.push(Constraint::Length(1));

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints(constraints)
                .split(area);

            let mut idx = 0usize;
            if live_height > 0 {
                frame.render_widget(
                    Paragraph::new(live_wrapped.clone()),
                    inset_h(chunks[idx], 1),
                );
                idx += 1;
            }
            if activity_height > 0 {
                render_activity_bar(
                    frame,
                    inset_h(chunks[idx], 1),
                    state.spinner_tick,
                    &state.live_headline,
                    state.queued_count,
                );
                idx += 1;
            }
            if perm_height > 0
                && let Some(p) = state.permissions_panel
            {
                render_permissions_card(frame, inset_h(chunks[idx], 1), p);
                idx += 1;
            } else if question_height > 0
                && let Some(q) = state.pending_question
            {
                render_question_card(frame, inset_h(chunks[idx], 1), q);
                idx += 1;
            } else if approval_height > 0
                && let Some(view) = state.pending_approval
            {
                render_approval_card(frame, inset_h(chunks[idx], 1), view);
                idx += 1;
            }
            if pop_height > 0
                && let Some(pop) = state.completion
            {
                render_completion_popup(frame, inset_h(chunks[idx], 1), pop);
                idx += 1;
            }
            if idx < chunks.len() {
                render_prompt_box(frame, inset_h(chunks[idx], 1), state);
                idx += 1;
            }
            if idx < chunks.len() {
                render_footer_bar(
                    frame,
                    inset_h(chunks[idx], 1),
                    &state.status_left,
                    &state.status_right,
                    state.busy,
                    state.status_warn,
                );
            }
        })?;
        Ok(())
    }
}

#[cfg(test)]
pub fn draw_screen<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    transcript: &mut Transcript,
    state: &ScreenState<'_>,
) -> Result<()> {
    let _ = crossterm::execute!(io::stdout(), BeginSynchronizedUpdate);
    let res = terminal.draw(|frame| {
        let area = frame.area();
        if area.height < 7 || area.width < 24 {
            let msg = Paragraph::new("Terminal too small (min 24x7)")
                .style(Style::default().fg(theme::muted()));
            frame.render_widget(msg, area);
            return;
        }

        // Inner width accounting for 1-col horizontal padding, borders, and `❯ ` prefix (2 cols).
        let padded_width = area.width.saturating_sub(2).max(10);
        let input_text_width = padded_width.saturating_sub(4).max(4);
        let (_, _, visual_input_rows) = state.input.visual_cursor_and_rows(input_text_width);
        let max_rows = if state.busy { 4 } else { 6 };
        let input_box_height = visual_input_rows.clamp(1, max_rows) + 2;

        let perm_height = state
            .permissions_panel
            .map(|p| p.panel.desired_height(p.rules))
            .unwrap_or(0);
        let question_height = if perm_height > 0 {
            0u16
        } else {
            state
                .pending_question
                .map(|q| q.desired_height())
                .unwrap_or(0)
        };
        let approval_height = if perm_height > 0 || question_height > 0 {
            0u16
        } else {
            match state.pending_approval {
                Some(view) if view.reason.is_some() => 6u16,
                Some(_) => 5u16,
                None => 0u16,
            }
        };
        let pop_height = if perm_height == 0 && question_height == 0 && approval_height == 0 {
            state
                .completion
                .map(|pop| (pop.items.len() as u16).clamp(1, 7) + 2)
                .unwrap_or(0)
        } else {
            0u16
        };
        let activity_height =
            if state.busy && perm_height == 0 && question_height == 0 && approval_height == 0 {
                1u16
            } else {
                0u16
            };

        let mut constraints = vec![
            Constraint::Min(3), // full-height scrollable transcript + scrollbar
        ];
        if activity_height > 0 {
            constraints.push(Constraint::Length(activity_height));
        }
        if perm_height > 0 {
            constraints.push(Constraint::Length(perm_height));
        } else if question_height > 0 {
            constraints.push(Constraint::Length(question_height));
        } else if approval_height > 0 {
            constraints.push(Constraint::Length(approval_height));
        }
        if pop_height > 0 {
            constraints.push(Constraint::Length(pop_height));
        }
        constraints.push(Constraint::Length(input_box_height)); // rounded prompt input w/ unified model/thinking header
        constraints.push(Constraint::Length(1)); // clean bottom meta bar

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints(constraints)
            .split(area);

        let mut idx = 0usize;
        render_transcript(
            frame,
            inset_h(chunks[idx], 1),
            transcript,
            state.busy,
            state.live_preview,
            &state.live_tail,
        );
        idx += 1;

        if activity_height > 0 {
            render_activity_bar(
                frame,
                inset_h(chunks[idx], 1),
                state.spinner_tick,
                &state.live_headline,
                state.queued_count,
            );
            idx += 1;
        }

        if perm_height > 0
            && let Some(p) = state.permissions_panel
        {
            render_permissions_card(frame, inset_h(chunks[idx], 1), p);
            idx += 1;
        } else if question_height > 0
            && let Some(q) = state.pending_question
        {
            render_question_card(frame, inset_h(chunks[idx], 1), q);
            idx += 1;
        } else if approval_height > 0
            && let Some(view) = state.pending_approval
        {
            render_approval_card(frame, inset_h(chunks[idx], 1), view);
            idx += 1;
        }

        if pop_height > 0
            && let Some(pop) = state.completion
        {
            render_completion_popup(frame, inset_h(chunks[idx], 1), pop);
            idx += 1;
        }

        render_prompt_box(frame, inset_h(chunks[idx], 1), state);
        idx += 1;

        render_footer_bar(
            frame,
            inset_h(chunks[idx], 1),
            &state.status_left,
            &state.status_right,
            state.busy,
            state.status_warn,
        );
    });
    let _ = crossterm::execute!(io::stdout(), EndSynchronizedUpdate);
    res?;
    Ok(())
}

fn inset_h(area: Rect, pad: u16) -> Rect {
    if area.width <= pad * 2 + 4 {
        return area;
    }
    Rect {
        x: area.x + pad,
        y: area.y,
        width: area.width - pad * 2,
        height: area.height,
    }
}

#[cfg(test)]
fn render_transcript(
    frame: &mut ratatui::Frame<'_>,
    area: Rect,
    transcript: &mut Transcript,
    busy: bool,
    live_preview: &[Line<'static>],
    live_tail: &str,
) {
    let text_area = Rect {
        width: area.width.saturating_sub(2).max(1),
        ..area
    };
    let width = text_area.width as usize;
    let height = text_area.height as usize;

    let mut wrapped: Vec<Line<'static>> =
        Vec::with_capacity(transcript.lines.len() + live_preview.len() + 2);
    for line in &transcript.lines {
        wrap_styled_line(line, width, &mut wrapped);
    }
    if busy {
        for line in live_preview {
            wrap_styled_line(line, width, &mut wrapped);
        }
        if !live_tail.is_empty() {
            let live = Line::from(vec![
                Span::styled(live_tail.to_string(), Style::default().fg(theme::text())),
                Span::styled("▍", Style::default().fg(theme::accent())),
            ]);
            wrap_styled_line(&live, width, &mut wrapped);
        }
    }

    let total_visual_rows = wrapped.len();
    let max_scroll = total_visual_rows.saturating_sub(height);
    transcript.last_max_scroll = max_scroll;
    transcript.scroll_from_bottom = transcript.scroll_from_bottom.min(max_scroll);

    let scroll_y = max_scroll.saturating_sub(transcript.scroll_from_bottom);
    let end = (scroll_y + height).min(total_visual_rows);
    let slice: Vec<Line<'static>> = wrapped[scroll_y..end].to_vec();

    frame.render_widget(Paragraph::new(slice), text_area);

    if max_scroll > 0 {
        let mut sb_state = ScrollbarState::new(max_scroll + 1).position(scroll_y);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .thumb_symbol("┃")
            .track_style(Style::default().fg(theme::border()))
            .thumb_style(Style::default().fg(theme::muted()));
        frame.render_stateful_widget(scrollbar, area, &mut sb_state);
    }
}

fn wrap_styled_line(line: &Line<'_>, max_width: usize, out: &mut Vec<Line<'static>>) {
    if line.spans.is_empty() {
        out.push(Line::from(""));
        return;
    }
    let mut cur_spans: Vec<Span<'static>> = Vec::new();
    let mut cur_width: usize = 0;

    for span in &line.spans {
        let style = span.style;
        let mut chunk = String::new();
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(1);
            if cur_width + cw > max_width && cur_width > 0 {
                if !chunk.is_empty() {
                    cur_spans.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                out.push(Line::from(std::mem::take(&mut cur_spans)));
                cur_width = 0;
            }
            chunk.push(ch);
            cur_width += cw;
        }
        if !chunk.is_empty() {
            cur_spans.push(Span::styled(chunk, style));
        }
    }
    out.push(Line::from(cur_spans));
}

fn render_activity_bar(
    frame: &mut ratatui::Frame<'_>,
    area: Rect,
    spinner_tick: usize,
    headline: &str,
    queued_count: usize,
) {
    let spinner = SPINNER_FRAMES[spinner_tick % SPINNER_FRAMES.len()];
    let mut spans = vec![
        Span::styled(
            format!("{spinner} "),
            Style::default()
                .fg(theme::amber())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_to_width(headline, area.width.saturating_sub(18) as usize),
            Style::default().fg(theme::accent()),
        ),
    ];
    if queued_count > 0 {
        spans.push(Span::styled(
            format!("  · queued: {queued_count}"),
            Style::default().fg(theme::amber()),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_footer_bar(
    frame: &mut ratatui::Frame<'_>,
    area: Rect,
    left: &str,
    right: &str,
    busy: bool,
    warn: bool,
) {
    let total_w = area.width as usize;
    let right_w = right.width();
    let show_right = !right.is_empty() && total_w > right_w + 14;
    let max_left = if show_right {
        total_w.saturating_sub(right_w + 2)
    } else {
        total_w
    };
    let left_fit = truncate_to_width(left.trim(), max_left);

    let mut spans: Vec<Span<'static>> = Vec::new();
    for (idx, seg) in left_fit.split(" · ").enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(theme::border())));
        }
        let trimmed = seg.trim();
        let style = if idx == 0 {
            if busy || warn {
                Style::default()
                    .fg(theme::amber())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::text())
            }
        } else if let Some(mode_name) = trimmed.strip_prefix("mode:") {
            let color = match mode_name {
                "auto-edit" => theme::green(),
                "suggest" => theme::accent(),
                "full-auto" => theme::amber(),
                _ => theme::muted(),
            };
            Style::default().fg(color).add_modifier(Modifier::BOLD)
        } else if trimmed.starts_with("ctx ") {
            if warn {
                Style::default()
                    .fg(theme::amber())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::muted())
            }
        } else if trimmed.starts_with("undo:") {
            Style::default().fg(theme::purple())
        } else {
            Style::default().fg(theme::dim())
        };
        spans.push(Span::styled(seg.to_string(), style));
    }

    if show_right {
        let pad = total_w.saturating_sub(left_fit.width() + right_w);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            right.to_string(),
            Style::default().fg(theme::dim()),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_approval_card(frame: &mut ratatui::Frame<'_>, area: Rect, view: ApprovalView<'_>) {
    let inner_w = area.width.saturating_sub(4) as usize;
    let clean_summary = view.summary.replace('\n', " ↵ ");
    let mut lines = vec![Line::from(vec![
        Span::styled("  ", Style::default()),
        Span::styled(
            truncate_to_width(&clean_summary, inner_w),
            Style::default()
                .fg(theme::text())
                .add_modifier(Modifier::BOLD),
        ),
    ])];
    if let Some(reason) = view.reason {
        lines.push(Line::from(vec![
            Span::styled("  ↳ ", Style::default().fg(theme::amber())),
            Span::styled(
                truncate_to_width(reason, inner_w.saturating_sub(2)),
                Style::default().fg(theme::muted()),
            ),
        ]));
    }
    lines.push(Line::from(""));

    let mut actions = vec![
        Span::styled("  ", Style::default()),
        Span::styled(
            "[y / Enter]",
            Style::default()
                .fg(theme::green())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Allow once   ", Style::default().fg(theme::muted())),
    ];
    if let Some(prefix) = view.suggested_prefix {
        actions.push(Span::styled(
            "[a]",
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::styled(
            format!(" Always allow `{prefix}`   "),
            Style::default().fg(theme::muted()),
        ));
    } else if view.tool_name != "bash" {
        actions.push(Span::styled(
            "[a]",
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::styled(
            " Allow always (session)   ",
            Style::default().fg(theme::muted()),
        ));
    }
    actions.push(Span::styled(
        "[n / Esc]",
        Style::default()
            .fg(theme::red())
            .add_modifier(Modifier::BOLD),
    ));
    actions.push(Span::styled(" Deny", Style::default().fg(theme::muted())));
    lines.push(Line::from(actions));

    let title = format!(" Approval Required · {} ", view.tool_name);
    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::amber()))
            .title(Span::styled(
                title,
                Style::default()
                    .fg(theme::amber())
                    .add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(widget, area);
}

fn render_completion_popup(frame: &mut ratatui::Frame<'_>, area: Rect, pop: &CompletionPopup) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let visible_slots = area.height.saturating_sub(2).max(1) as usize;
    let start = if pop.selected >= visible_slots {
        pop.selected + 1 - visible_slots
    } else {
        0
    };
    let end = (start + visible_slots).min(pop.items.len());

    // Dynamic column width based on visible labels (prevents wasted padding & text clipping).
    let max_label_w = pop.items[start..end]
        .iter()
        .map(|i| i.label.width())
        .max()
        .unwrap_or(10)
        .clamp(10, (inner_w / 2).clamp(10, 34));

    let lines: Vec<Line<'_>> = pop.items[start..end]
        .iter()
        .enumerate()
        .map(|(offset, item)| {
            let idx = start + offset;
            let selected = idx == pop.selected;
            let row_bg = if selected {
                theme::sel_bg()
            } else {
                Color::Reset
            };

            let bar_span = if selected {
                Span::styled(
                    "▎",
                    Style::default()
                        .fg(theme::accent())
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(" ", Style::default().bg(row_bg))
            };

            let active_span = if item.is_active {
                Span::styled(
                    "● ",
                    Style::default()
                        .fg(theme::green())
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled("  ", Style::default().bg(row_bg))
            };

            let label_fit = pad_or_truncate(&item.label, max_label_w);
            let label_style = if selected {
                Style::default()
                    .fg(theme::text())
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD)
            } else if item.is_active {
                Style::default()
                    .fg(theme::accent())
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::accent()).bg(row_bg)
            };

            let prefix_used = 1 + 2 + max_label_w + 2; // bar + active + label + gap
            let desc_budget = inner_w.saturating_sub(prefix_used);
            let desc_fit = truncate_to_width(&item.description, desc_budget);
            let desc_pad = desc_budget.saturating_sub(desc_fit.width());
            let desc_style = Style::default()
                .fg(if selected {
                    theme::text()
                } else {
                    theme::dim()
                })
                .bg(row_bg);

            Line::from(vec![
                bar_span,
                active_span,
                Span::styled(label_fit, label_style),
                Span::styled("  ", Style::default().bg(row_bg)),
                Span::styled(desc_fit, desc_style),
                Span::styled(" ".repeat(desc_pad), Style::default().bg(row_bg)),
            ])
        })
        .collect();

    let count_hint = if pop.items.len() > visible_slots {
        format!(" {}/{} ", pop.selected + 1, pop.items.len())
    } else {
        String::new()
    };
    let title = format!(" {} {count_hint}", pop.title);

    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::border()))
            .title(Span::styled(title, Style::default().fg(theme::muted()))),
    );
    frame.render_widget(widget, area);
}

fn render_permissions_card(
    frame: &mut ratatui::Frame<'_>,
    area: Rect,
    view: PermissionsPanelView<'_>,
) {
    let inner_w = area.width.saturating_sub(4) as usize;
    let lines = view.panel.render_lines(view.mode, view.rules, inner_w);
    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::accent()))
            .title(Span::styled(
                " Permissions & Sandbox ",
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(widget, area);
}

fn render_question_card(frame: &mut ratatui::Frame<'_>, area: Rect, q: &ActiveQuestionPrompt) {
    let inner_w = area.width.saturating_sub(4) as usize;
    let lines = q.render_lines(inner_w);
    let title = q.title();
    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(theme::accent()))
            .title(Span::styled(
                truncate_to_width(&title, inner_w),
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(widget, area);
}

fn render_prompt_box(frame: &mut ratatui::Frame<'_>, area: Rect, state: &ScreenState<'_>) {
    let input = state.input;
    let busy = state.busy;
    let queued_count = state.queued_count;
    let secret_prompt_provider = state.secret_prompt_provider;
    let inner_width = area.width.saturating_sub(2).max(4);
    let inner_height = area.height.saturating_sub(2).max(1);

    if let Some(prov) = secret_prompt_provider {
        let masked_len = input.text().chars().count();
        let masked = "•".repeat(masked_len);
        let title = format!(" Connect {prov} · paste API key (Enter save · Esc cancel) ");
        let body = if masked_len == 0 {
            Line::from(vec![
                Span::styled(
                    "❯ ",
                    Style::default()
                        .fg(theme::purple())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "Paste secret key (masked)…",
                    Style::default().fg(theme::dim()),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(
                    "❯ ",
                    Style::default()
                        .fg(theme::purple())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(masked, Style::default().fg(theme::text())),
            ])
        };
        let prompt_widget = Paragraph::new(body).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(theme::purple()))
                .title(Span::styled(title, Style::default().fg(theme::purple()))),
        );
        frame.render_widget(prompt_widget, area);
        let col = (masked_len as u16).min(inner_width.saturating_sub(3));
        frame.set_cursor_position((area.x.saturating_add(3).saturating_add(col), area.y + 1));
        return;
    }

    let text_width = inner_width.saturating_sub(2).max(1);
    let (cursor_row, cursor_col, _total_rows) = input.visual_cursor_and_rows(text_width);
    let scroll_y = cursor_row.saturating_sub(inner_height.saturating_sub(1));

    let border_color = if busy {
        theme::amber()
    } else {
        theme::border()
    };
    let prompt_color = if busy {
        theme::amber()
    } else {
        theme::accent()
    };

    // Bottom-unified prompt header: model + thinking on left border, repo/branch on right border.
    let title_budget = inner_width.saturating_sub(2) as usize;
    let sep = " · ";
    let th_str = state.header_thinking.trim();
    let th_style = if state.header_thinking_supported {
        Style::default()
            .fg(theme::amber())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme::dim())
    };
    let queue_tag = if busy && queued_count > 0 {
        format!(" · queued: {queued_count}")
    } else {
        String::new()
    };
    let fixed_w = 2 + sep.width() + th_str.width() + queue_tag.width();
    let max_model_w = title_budget.saturating_sub(fixed_w).max(8);
    let model_fit = truncate_to_width(state.header_model.trim(), max_model_w);

    let mut left_spans = vec![
        Span::raw(" "),
        Span::styled(
            model_fit.clone(),
            Style::default()
                .fg(theme::text())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(sep, Style::default().fg(theme::dim())),
        Span::styled(th_str.to_string(), th_style),
    ];
    if !queue_tag.is_empty() {
        left_spans.push(Span::styled(
            queue_tag.clone(),
            Style::default().fg(theme::amber()),
        ));
    }
    left_spans.push(Span::raw(" "));

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title_top(Line::from(left_spans).left_aligned());

    let left_used = 2 + model_fit.width() + sep.width() + th_str.width() + queue_tag.width();
    let rem_right = title_budget.saturating_sub(left_used + 4);
    if rem_right >= 6 && !state.header_right.trim().is_empty() {
        let right_fit = truncate_to_width(state.header_right.trim(), rem_right);
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {right_fit} "),
                Style::default().fg(theme::dim()),
            ))
            .right_aligned(),
        );
    }

    let content_lines: Vec<Line<'static>> = if input.is_empty() {
        let placeholder = if busy {
            "Type next instruction & press Enter to queue…"
        } else {
            "Ask anything, / for commands, @ for files…"
        };
        vec![Line::from(vec![
            Span::styled(
                "❯ ",
                Style::default()
                    .fg(prompt_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                truncate_to_width(placeholder, text_width as usize),
                Style::default().fg(theme::dim()),
            ),
        ])]
    } else {
        let raw_text = input.text();
        let mut lines = Vec::new();
        for (idx, logical) in raw_text.split('\n').enumerate() {
            let prefix = if idx == 0 { "❯ " } else { "  " };
            let mut wrapped = Vec::new();
            wrap_styled_line(
                &style_prompt_line(logical),
                text_width as usize,
                &mut wrapped,
            );
            for (wi, mut wline) in wrapped.into_iter().enumerate() {
                let p = if idx == 0 && wi == 0 { prefix } else { "  " };
                wline.spans.insert(
                    0,
                    Span::styled(
                        p.to_string(),
                        Style::default()
                            .fg(prompt_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                );
                lines.push(wline);
            }
        }
        lines
    };

    let prompt_widget = Paragraph::new(content_lines)
        .block(block)
        .scroll((scroll_y, 0));
    frame.render_widget(prompt_widget, area);

    let x = area
        .x
        .saturating_add(3) // 1 border + 2 (`❯ `)
        .saturating_add(cursor_col)
        .min(area.right().saturating_sub(2));
    let y = area
        .y
        .saturating_add(1)
        .saturating_add(cursor_row.saturating_sub(scroll_y))
        .min(area.bottom().saturating_sub(2));
    frame.set_cursor_position((x, y));
}

/// Styles `[Image #N]` tokens inside the prompt box as purple pill badges while keeping
/// exact character widths aligned with `InputBuffer` cursor coordinates.
fn style_prompt_line(logical: &str) -> Line<'static> {
    let mut spans = Vec::new();
    let mut rest = logical;
    while let Some(start) = rest.find("[Image #") {
        if start > 0 {
            spans.push(Span::styled(
                rest[..start].to_string(),
                Style::default().fg(theme::text()),
            ));
        }
        let after = &rest[start..];
        if let Some(close) = after.find(']') {
            let token = &after[..=close];
            let digits = &after["[Image #".len()..close];
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                spans.push(Span::styled(
                    token.to_string(),
                    Style::default()
                        .fg(theme::purple())
                        .bg(theme::sel_bg())
                        .add_modifier(Modifier::BOLD),
                ));
                rest = &after[close + 1..];
                continue;
            }
        }
        spans.push(Span::styled(
            "[Image #".to_string(),
            Style::default().fg(theme::text()),
        ));
        rest = &rest[start + "[Image #".len()..];
    }
    if !rest.is_empty() || spans.is_empty() {
        spans.push(Span::styled(
            rest.to_string(),
            Style::default().fg(theme::text()),
        ));
    }
    Line::from(spans)
}

pub fn truncate_to_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let target = max_width - 1;
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(1);
        if w + cw > target {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn pad_or_truncate(s: &str, width: usize) -> String {
    let fitted = truncate_to_width(s, width);
    let pad = width.saturating_sub(fitted.width());
    if pad > 0 {
        format!("{fitted}{}", " ".repeat(pad))
    } else {
        fitted
    }
}

/// Builds the atomic ANSI sequence that clears stale narrow/ghost lines (`\x1b[3J\x1b[2J\x1b[H`)
/// and reflows `all_lines` cleanly to `term_w`, returning `(ansi_output, next_history_rows)`.
fn build_reflow_sequence(
    all_lines: &[Line<'static>],
    term_w: u16,
    term_h: u16,
    desired_h: u16,
) -> (String, u16) {
    let content_w = term_w.saturating_sub(2).max(4) as usize;
    let mut wrapped: Vec<Line<'static>> = Vec::with_capacity(all_lines.len());
    for line in all_lines {
        wrap_styled_line(line, content_w, &mut wrapped);
    }

    let (next_history_rows, extra_scroll) =
        compute_bottom_scroll_plan(0, wrapped.len(), term_h, desired_h);

    let mut out = String::with_capacity(wrapped.len().saturating_mul(96) + 32);
    out.push_str("\x1b[3J\x1b[2J\x1b[H");
    for line in &wrapped {
        format_line_ansi_into(line, " ", &mut out);
        out.push_str("\r\n");
    }
    if extra_scroll > 0 {
        let _ = write!(out, "\x1b[{};1H", term_h.max(1));
        for _ in 0..extra_scroll {
            out.push('\n');
        }
    }
    (out, next_history_rows)
}

/// Computes `(next_history_rows, extra_bottom_scroll_lines)` after writing `new_lines` starting at
/// `start_row` on a terminal of height `term_h` whose bottom `desired_h` rows are reserved for the
/// bottom-anchored input/status pane.
fn compute_bottom_scroll_plan(
    start_row: u16,
    new_lines: usize,
    term_h: u16,
    desired_h: u16,
) -> (u16, usize) {
    let max_hist = term_h.saturating_sub(desired_h) as usize;
    let end_row = (start_row as usize).saturating_add(new_lines);
    let actual_cursor_row = end_row.min(term_h.saturating_sub(1) as usize);
    let extra_scroll = actual_cursor_row.saturating_sub(max_hist);
    let next_history_rows = end_row.min(max_hist) as u16;
    (next_history_rows, extra_scroll)
}

/// Serializes a `ratatui::text::Line` into exact UTF-8 + ANSI SGR escape sequences without
/// converting through `Buffer` cells (preserving CJK double-width glyphs and avoiding right-pad).
fn format_line_ansi_into(line: &Line<'_>, left_pad: &str, out: &mut String) {
    if !left_pad.is_empty() {
        out.push_str(left_pad);
    }
    for span in &line.spans {
        if span.content.is_empty() {
            continue;
        }
        let style = line.style.patch(span.style);
        let has_style = write_sgr_style(style, out);
        for ch in span.content.chars() {
            if ch != '\r' && ch != '\n' {
                out.push(ch);
            }
        }
        if has_style {
            out.push_str("\x1b[0m");
        }
    }
}

fn write_sgr_style(style: Style, out: &mut String) -> bool {
    let mut codes: Vec<String> = Vec::new();
    let mods = style.add_modifier;
    if mods.contains(Modifier::BOLD) {
        codes.push("1".into());
    }
    if mods.contains(Modifier::DIM) {
        codes.push("2".into());
    }
    if mods.contains(Modifier::ITALIC) {
        codes.push("3".into());
    }
    if mods.contains(Modifier::UNDERLINED) {
        codes.push("4".into());
    }
    if mods.contains(Modifier::REVERSED) {
        codes.push("7".into());
    }
    if mods.contains(Modifier::CROSSED_OUT) {
        codes.push("9".into());
    }
    if let Some(fg) = style.fg
        && let Some(code) = ansi_color_code(fg, false)
    {
        codes.push(code);
    }
    if let Some(bg) = style.bg
        && let Some(code) = ansi_color_code(bg, true)
    {
        codes.push(code);
    }
    if codes.is_empty() {
        return false;
    }
    let _ = write!(out, "\x1b[{}m", codes.join(";"));
    true
}

fn ansi_color_code(color: Color, is_bg: bool) -> Option<String> {
    let base = if is_bg { 40 } else { 30 };
    let bright = if is_bg { 100 } else { 90 };
    match color {
        Color::Reset => None,
        Color::Black => Some((base).to_string()),
        Color::Red => Some((base + 1).to_string()),
        Color::Green => Some((base + 2).to_string()),
        Color::Yellow => Some((base + 3).to_string()),
        Color::Blue => Some((base + 4).to_string()),
        Color::Magenta => Some((base + 5).to_string()),
        Color::Cyan => Some((base + 6).to_string()),
        Color::Gray => Some((base + 7).to_string()),
        Color::DarkGray => Some((bright).to_string()),
        Color::LightRed => Some((bright + 1).to_string()),
        Color::LightGreen => Some((bright + 2).to_string()),
        Color::LightYellow => Some((bright + 3).to_string()),
        Color::LightBlue => Some((bright + 4).to_string()),
        Color::LightMagenta => Some((bright + 5).to_string()),
        Color::LightCyan => Some((bright + 6).to_string()),
        Color::White => Some((bright + 7).to_string()),
        Color::Indexed(n) => Some(format!("{};5;{n}", if is_bg { 48 } else { 38 })),
        Color::Rgb(r, g, b) => Some(format!("{};2;{r};{g};{b}", if is_bg { 48 } else { 38 })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_scrollback_serializer_preserves_korean_without_extra_spaces() {
        let line = Line::from(vec![
            Span::styled(
                "확인한 값 (6-2 \"번호 기록\" 단계)",
                Style::default()
                    .fg(Color::Rgb(120, 175, 255))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" · "),
            Span::styled("이미지", Style::default().fg(Color::Yellow)),
        ]);
        let mut out = String::new();
        format_line_ansi_into(&line, " ", &mut out);
        assert!(out.starts_with(' '));
        assert!(out.contains("확인한 값 (6-2 \"번호 기록\" 단계)"));
        assert!(out.contains("이미지"));
        assert!(!out.contains("확 인"));
        assert!(!out.contains("이 미 지"));
        assert!(out.contains("\x1b[1;38;2;120;175;255m"));
        assert!(out.ends_with("\x1b[0m"));
    }

    #[test]
    fn bottom_scroll_plan_pins_pane_and_scrolls_overflow_exactly() {
        // term_h = 10, desired_h = 4 -> history area is rows 0..6 (max_hist = 6)
        assert_eq!(compute_bottom_scroll_plan(0, 3, 10, 4), (3, 0));
        assert_eq!(compute_bottom_scroll_plan(3, 3, 10, 4), (6, 0));
        // Overflow by 2 rows (6 + 2 = 8 -> scroll 2 so last line lands on row 5)
        assert_eq!(compute_bottom_scroll_plan(6, 2, 10, 4), (6, 2));
        // Reaching or exceeding terminal bottom (last `\r\n` already scrolled 1 -> need desired_h - 1 = 3)
        assert_eq!(compute_bottom_scroll_plan(6, 4, 10, 4), (6, 3));
        assert_eq!(compute_bottom_scroll_plan(6, 15, 10, 4), (6, 3));
        // Pane grows (4 -> 7, max_hist = 3) with 0 new lines while history was at 6 -> scroll 3
        assert_eq!(compute_bottom_scroll_plan(6, 0, 10, 7), (3, 3));
        // Pane shrinks (7 -> 4, max_hist = 6) with 0 new lines while history was at 3 -> stay at 3, 0 scroll
        assert_eq!(compute_bottom_scroll_plan(3, 0, 10, 4), (3, 0));
    }

    #[test]
    fn reflow_sequence_restores_full_width_after_narrow_split() {
        let long_line = Line::from(
            "This is a long sentence that wraps into multiple lines in a narrow split pane and must unwrap cleanly back to a single line in fullscreen.",
        );
        let (narrow_out, narrow_rows) =
            build_reflow_sequence(std::slice::from_ref(&long_line), 40, 20, 4);
        let (wide_out, wide_rows) =
            build_reflow_sequence(std::slice::from_ref(&long_line), 160, 20, 4);

        assert!(narrow_out.starts_with("\x1b[3J\x1b[2J\x1b[H"));
        assert!(wide_out.starts_with("\x1b[3J\x1b[2J\x1b[H"));
        assert!(narrow_rows >= 3, "narrow split should wrap across rows");
        assert_eq!(wide_rows, 1, "fullscreen reflow must unwrap back to 1 row");
    }
}
