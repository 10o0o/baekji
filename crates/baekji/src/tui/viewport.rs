use crate::tui::completion::CompletionPopup;
use crate::tui::input::InputBuffer;
use crate::tui::permissions_ui::ActivePermissionsPanel;
use crate::tui::question_ui::ActiveQuestionPrompt;
use anyhow::Result;
use baekji_core::PermissionRules;
use baekji_protocol::ApprovalMode;
use crossterm::event::{DisableMouseCapture, EnableMouseCapture};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use std::io;
use std::time::{Duration, Instant};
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
const MAX_TRANSCRIPT_LINES: usize = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionAnchor {
    /// Absolute wrapped-line index inside the latest rendered transcript (`0` = top).
    pub line_idx: usize,
    /// Display column (0-based) within the transcript text area.
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: SelectionAnchor,
    pub head: SelectionAnchor,
    pub dragging: bool,
}

impl TextSelection {
    /// Returns `(start, end)` ordered top-left to bottom-right.
    pub fn ordered(self) -> (SelectionAnchor, SelectionAnchor) {
        if (self.anchor.line_idx, self.anchor.col) <= (self.head.line_idx, self.head.col) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }
}

/// Full-screen AlternateScreen transcript buffer with smooth wheel scrolling,
/// soft-wrap-aware mouse drag selection, and zero-artifact split/fullscreen reflow.
#[derive(Debug, Default)]
pub struct Transcript {
    lines: Vec<Line<'static>>,
    /// Distance in visual rows above the bottom (`0` = pinned to latest output).
    scroll_from_bottom: usize,
    last_max_scroll: usize,
    last_total_visual_rows: usize,
    last_transcript_area: Rect,
    last_scrollbar_area: Rect,
    scrollbar_dragging: bool,
    last_view_start: usize,
    /// Incremental wrap cache for `lines` so steady-state frames & scrolling stay O(viewport_height).
    wrapped_cache_width: usize,
    wrapped_cached_src_len: usize,
    cached_wrapped_lines: Vec<Line<'static>>,
    /// `(plain_text, is_soft_wrap_continuation)` for cached wrapped `lines`.
    last_wrapped_plain: Vec<(String, bool)>,
    /// Transient wrapped plain lines for the live streaming tail (empty when idle).
    last_live_wrapped_plain: Vec<(String, bool)>,
    selection: Option<TextSelection>,
    /// `(timestamp, col, row, click_count 1..=3)` for double-click word & triple-click line select.
    last_click: Option<(Instant, u16, u16, u8)>,
}

impl Transcript {
    pub fn push_line(&mut self, line: Line<'static>) {
        self.lines.push(line);
        self.trim_cap();
    }

    pub fn push_lines(&mut self, lines: Vec<Line<'static>>) {
        if lines.is_empty() {
            return;
        }
        self.lines.extend(lines);
        self.trim_cap();
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.scroll_from_bottom = 0;
        self.last_max_scroll = 0;
        self.last_total_visual_rows = 0;
        self.last_view_start = 0;
        self.wrapped_cache_width = 0;
        self.wrapped_cached_src_len = 0;
        self.cached_wrapped_lines.clear();
        self.last_wrapped_plain.clear();
        self.last_live_wrapped_plain.clear();
        self.last_scrollbar_area = Rect::default();
        self.scrollbar_dragging = false;
        self.selection = None;
        self.last_click = None;
    }

    pub fn is_scrollbar_dragging(&self) -> bool {
        self.scrollbar_dragging
    }

    /// Starts a scrollbar click-jump / drag when the pointer hits the right scrollbar gutter.
    pub fn start_scrollbar_drag(&mut self, col: u16, row: u16) -> bool {
        let sb = self.last_scrollbar_area;
        if self.last_max_scroll == 0
            || sb.width == 0
            || sb.height == 0
            || col < sb.left()
            || col >= sb.right()
            || row < sb.top()
            || row >= sb.bottom()
        {
            return false;
        }
        self.selection = None;
        self.last_click = None;
        self.scrollbar_dragging = true;
        self.scroll_to_scrollbar_row(row)
    }

    /// Updates scroll position continuously while dragging the scrollbar (ignores X drift).
    pub fn update_scrollbar_drag(&mut self, row: u16) -> bool {
        if !self.scrollbar_dragging {
            return false;
        }
        self.scroll_to_scrollbar_row(row)
    }

    /// Releases an active scrollbar drag without triggering text copy.
    pub fn finish_scrollbar_drag(&mut self) -> bool {
        if self.scrollbar_dragging {
            self.scrollbar_dragging = false;
            true
        } else {
            false
        }
    }

    fn scroll_to_scrollbar_row(&mut self, row: u16) -> bool {
        let sb = self.last_scrollbar_area;
        if self.last_max_scroll == 0 || sb.height == 0 {
            return false;
        }
        let top = sb.top();
        let bottom = sb.bottom().saturating_sub(1);
        let clamped = row.clamp(top, bottom);
        let span = bottom.saturating_sub(top);
        let scroll_y = if span == 0 {
            0
        } else {
            (((clamped - top) as f64 / span as f64) * self.last_max_scroll as f64).round() as usize
        };
        self.scroll_from_bottom = self
            .last_max_scroll
            .saturating_sub(scroll_y.min(self.last_max_scroll));
        true
    }

    pub fn scroll_up(&mut self, rows: usize) {
        self.scroll_from_bottom = self
            .scroll_from_bottom
            .saturating_add(rows)
            .min(self.last_max_scroll);
    }

    pub fn scroll_down(&mut self, rows: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(rows);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    pub fn scroll_badge(&self) -> Option<String> {
        if self.scroll_from_bottom > 0 {
            Some(format!("↑{}", self.scroll_from_bottom))
        } else {
            None
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|s| !s.is_empty())
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    fn wrapped_plain_len(&self) -> usize {
        self.last_wrapped_plain.len() + self.last_live_wrapped_plain.len()
    }

    fn wrapped_plain_at(&self, idx: usize) -> Option<&(String, bool)> {
        if idx < self.last_wrapped_plain.len() {
            self.last_wrapped_plain.get(idx)
        } else {
            self.last_live_wrapped_plain
                .get(idx - self.last_wrapped_plain.len())
        }
    }

    fn sync_wrap_cache(&mut self, width: usize) {
        if self.wrapped_cache_width != width || self.wrapped_cached_src_len > self.lines.len() {
            self.cached_wrapped_lines.clear();
            self.last_wrapped_plain.clear();
            self.wrapped_cache_width = width;
            self.wrapped_cached_src_len = 0;
        }
        if self.wrapped_cached_src_len < self.lines.len() {
            let mut chunk: Vec<(Line<'static>, bool)> =
                Vec::with_capacity(self.lines.len() - self.wrapped_cached_src_len);
            for line in &self.lines[self.wrapped_cached_src_len..] {
                wrap_styled_line_tracked(line, width, &mut chunk);
            }
            self.cached_wrapped_lines.reserve(chunk.len());
            self.last_wrapped_plain.reserve(chunk.len());
            for (wrapped_line, is_cont) in chunk {
                let plain: String = wrapped_line
                    .spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect();
                self.last_wrapped_plain.push((plain, is_cont));
                self.cached_wrapped_lines.push(wrapped_line);
            }
            self.wrapped_cached_src_len = self.lines.len();
        }
    }

    fn screen_to_anchor(&self, col: u16, row: u16) -> Option<SelectionAnchor> {
        let total = self.wrapped_plain_len();
        if total == 0 || self.last_transcript_area.height == 0 {
            return None;
        }
        let area = self.last_transcript_area;
        let clamped_row = row.clamp(area.top(), area.bottom().saturating_sub(1));
        let rel_y = (clamped_row - area.top()) as usize;
        let line_idx = (self.last_view_start + rel_y).min(total - 1);
        let rel_x = col.saturating_sub(area.left()) as usize;
        Some(SelectionAnchor {
            line_idx,
            col: rel_x,
        })
    }

    pub fn start_selection(&mut self, col: u16, row: u16) -> bool {
        let area = self.last_transcript_area;
        if row < area.top() || row >= area.bottom() || col < area.left() || col >= area.right() {
            self.last_click = None;
            return self.selection.take().is_some();
        }
        let Some(anchor) = self.screen_to_anchor(col, row) else {
            return false;
        };

        let now = Instant::now();
        let click_count = match self.last_click {
            Some((t, pc, pr, count))
                if pc == col
                    && pr == row
                    && now.duration_since(t) <= Duration::from_millis(400) =>
            {
                (count % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, col, row, click_count));

        match click_count {
            2 => {
                // Double-click: select word around cursor (auto-copied on mouse-up).
                if let Some((plain, _)) = self.wrapped_plain_at(anchor.line_idx)
                    && let Some((start_col, end_col_inclusive)) =
                        word_bounds_at_display_col(plain, anchor.col)
                {
                    self.selection = Some(TextSelection {
                        anchor: SelectionAnchor {
                            line_idx: anchor.line_idx,
                            col: start_col,
                        },
                        head: SelectionAnchor {
                            line_idx: anchor.line_idx,
                            col: end_col_inclusive,
                        },
                        dragging: true,
                    });
                    return true;
                }
            }
            3 => {
                // Triple-click: select entire logical line (including soft-wrapped continuations).
                let total = self.wrapped_plain_len();
                let (mut s_line, mut e_line) = (anchor.line_idx, anchor.line_idx);
                while s_line > 0 && self.wrapped_plain_at(s_line).is_some_and(|(_, c)| *c) {
                    s_line -= 1;
                }
                while e_line + 1 < total
                    && self.wrapped_plain_at(e_line + 1).is_some_and(|(_, c)| *c)
                {
                    e_line += 1;
                }
                let end_col = self
                    .wrapped_plain_at(e_line)
                    .map(|(p, _)| p.width().saturating_sub(1))
                    .unwrap_or(0);
                self.selection = Some(TextSelection {
                    anchor: SelectionAnchor {
                        line_idx: s_line,
                        col: 0,
                    },
                    head: SelectionAnchor {
                        line_idx: e_line,
                        col: end_col,
                    },
                    dragging: true,
                });
                return true;
            }
            _ => {}
        }

        self.selection = Some(TextSelection {
            anchor,
            head: anchor,
            dragging: true,
        });
        true
    }

    pub fn update_selection(&mut self, col: u16, row: u16) -> bool {
        let Some(mut sel) = self.selection else {
            return false;
        };
        if !sel.dragging {
            return false;
        }
        let area = self.last_transcript_area;
        if row < area.top() {
            self.scroll_up(1);
        } else if row >= area.bottom() {
            self.scroll_down(1);
        }
        if let Some(head) = self.screen_to_anchor(col, row) {
            sel.head = head;
            self.selection = Some(sel);
            return true;
        }
        false
    }

    /// Finishes an active drag selection, returning the extracted text (joining soft-wrapped
    /// lines seamlessly without spurious newlines and stripping trailing whitespace).
    pub fn finish_selection(&mut self) -> Option<String> {
        let sel = self.selection.as_mut()?;
        if !sel.dragging {
            return None;
        }
        sel.dragging = false;
        if sel.is_empty() {
            self.selection = None;
            return None;
        }
        let text = self.extract_selected_text();
        if text.as_deref().is_none_or(|t| t.is_empty()) {
            self.selection = None;
            return None;
        }
        text
    }

    pub fn extract_selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        let total = self.wrapped_plain_len();
        if sel.is_empty() || total == 0 {
            return None;
        }
        let (start, end) = sel.ordered();
        let last_idx = total - 1;
        let s_line = start.line_idx.min(last_idx);
        let e_line = end.line_idx.min(last_idx);

        let mut out = String::new();
        for idx in s_line..=e_line {
            let Some((plain, is_cont)) = self.wrapped_plain_at(idx) else {
                break;
            };
            if idx > s_line && !*is_cont {
                out.push('\n');
            }
            let c_start = if idx == s_line { start.col } else { 0 };
            let c_end = if idx == e_line {
                end.col.saturating_add(1)
            } else {
                usize::MAX
            };
            let slice = slice_by_display_cols(plain, c_start, c_end);
            let next_is_cont = idx < e_line
                && self
                    .wrapped_plain_at(idx + 1)
                    .is_some_and(|(_, cont)| *cont);
            if !next_is_cont {
                out.push_str(slice.trim_end());
            } else {
                out.push_str(slice);
            }
        }
        Some(out)
    }

    fn trim_cap(&mut self) {
        if self.lines.len() > MAX_TRANSCRIPT_LINES {
            let excess = self.lines.len() - MAX_TRANSCRIPT_LINES;
            self.lines.drain(..excess);
            self.wrapped_cache_width = 0;
            self.wrapped_cached_src_len = 0;
            self.cached_wrapped_lines.clear();
            self.last_wrapped_plain.clear();
            self.last_live_wrapped_plain.clear();
            self.selection = None;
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

/// Alternate-screen full-height TUI terminal (`EnterAlternateScreen` + `EnableMouseCapture`):
/// - Restores the user's prior shell screen & scrollback 100% cleanly on exit.
/// - Supports smooth mouse-wheel scrolling AND built-in mouse drag-to-copy (OSC 52 + OS clipboard)
///   simultaneously, with instant 0ms split <-> fullscreen reflow and zero CJK cell bugs.
pub struct InlineTerminal {
    term: Terminal<CrosstermBackend<io::Stdout>>,
    mouse_captured: bool,
}

impl InlineTerminal {
    pub fn enter() -> Result<Self> {
        let mut stdout = io::stdout();
        crossterm::execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
        let term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        Ok(Self {
            term,
            mouse_captured: true,
        })
    }

    pub fn size(&self) -> io::Result<ratatui::layout::Size> {
        self.term.size()
    }

    pub fn toggle_mouse_capture(&mut self) -> Result<bool> {
        let mut stdout = io::stdout();
        if self.mouse_captured {
            crossterm::execute!(stdout, DisableMouseCapture)?;
            self.mouse_captured = false;
        } else {
            crossterm::execute!(stdout, EnableMouseCapture)?;
            self.mouse_captured = true;
        }
        Ok(self.mouse_captured)
    }

    pub fn clear_all(&mut self, transcript: &mut Transcript) -> Result<()> {
        transcript.clear();
        self.term.clear()?;
        Ok(())
    }

    pub fn suspend_for_external_io(&mut self) -> Result<()> {
        let mut stdout = io::stdout();
        let _ = crossterm::execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
        let _ = self.term.show_cursor();
        Ok(())
    }

    pub fn resume_after_external_io(&mut self) -> Result<()> {
        let mut stdout = io::stdout();
        if self.mouse_captured {
            crossterm::execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
        } else {
            crossterm::execute!(stdout, EnterAlternateScreen)?;
        }
        self.term.clear()?;
        Ok(())
    }

    pub fn finish_cleanly(&mut self) -> Result<()> {
        let mut stdout = io::stdout();
        let _ = crossterm::execute!(stdout, DisableMouseCapture, LeaveAlternateScreen);
        let _ = self.term.show_cursor();
        Ok(())
    }

    pub fn draw(&mut self, transcript: &mut Transcript, state: &ScreenState<'_>) -> Result<()> {
        draw_screen(&mut self.term, transcript, state)
    }
}

pub fn draw_screen<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    transcript: &mut Transcript,
    state: &ScreenState<'_>,
) -> Result<()>
where
    B::Error: Send + Sync + 'static,
{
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

    transcript.sync_wrap_cache(width);

    let mut live_wrapped: Vec<(Line<'static>, bool)> = Vec::new();
    if busy {
        for line in live_preview {
            let mut indented = line.clone();
            indented.spans.insert(0, Span::raw("  "));
            wrap_styled_line_tracked(&indented, width, &mut live_wrapped);
        }
        if !live_tail.is_empty() {
            let live = Line::from(vec![
                Span::raw("  "),
                Span::styled(live_tail.to_string(), Style::default().fg(theme::text())),
                Span::styled("▍", Style::default().fg(theme::accent())),
            ]);
            wrap_styled_line_tracked(&live, width, &mut live_wrapped);
        }
    }
    transcript.last_live_wrapped_plain.clear();
    if !live_wrapped.is_empty() {
        transcript
            .last_live_wrapped_plain
            .reserve(live_wrapped.len());
        for (l, cont) in &live_wrapped {
            let plain: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
            transcript.last_live_wrapped_plain.push((plain, *cont));
        }
    }

    let base_len = transcript.cached_wrapped_lines.len();
    let total_visual_rows = base_len + live_wrapped.len();
    // Scroll-lock: when the user has scrolled up to read history, keep the exact lines on screen
    // anchored even as new streaming rows append at the bottom.
    if transcript.scroll_from_bottom > 0 && total_visual_rows > transcript.last_total_visual_rows {
        let delta = total_visual_rows - transcript.last_total_visual_rows;
        transcript.scroll_from_bottom = transcript.scroll_from_bottom.saturating_add(delta);
    }
    transcript.last_total_visual_rows = total_visual_rows;
    let max_scroll = total_visual_rows.saturating_sub(height);
    transcript.last_max_scroll = max_scroll;
    transcript.scroll_from_bottom = transcript.scroll_from_bottom.min(max_scroll);

    let scroll_y = max_scroll.saturating_sub(transcript.scroll_from_bottom);
    let end = (scroll_y + height).min(total_visual_rows);

    transcript.last_transcript_area = text_area;
    transcript.last_view_start = scroll_y;

    let sel = transcript.selection.filter(|s| !s.is_empty());
    let mut slice: Vec<Line<'static>> = Vec::with_capacity(end.saturating_sub(scroll_y));
    for abs_idx in scroll_y..end {
        let line = if abs_idx < base_len {
            &transcript.cached_wrapped_lines[abs_idx]
        } else {
            &live_wrapped[abs_idx - base_len].0
        };
        if let Some(s) = sel {
            slice.push(apply_selection_highlight(line, abs_idx, s));
        } else {
            slice.push(line.clone());
        }
    }

    frame.render_widget(Paragraph::new(slice), text_area);

    if max_scroll > 0 {
        let sb_x = text_area.right();
        let sb_w = area.right().saturating_sub(sb_x);
        transcript.last_scrollbar_area = if sb_w > 0 {
            Rect::new(sb_x, area.y, sb_w, area.height)
        } else {
            Rect::default()
        };
        let thumb_color = if transcript.scrollbar_dragging {
            theme::accent()
        } else {
            theme::muted()
        };
        let mut sb_state = ScrollbarState::new(max_scroll + 1).position(scroll_y);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .thumb_symbol("┃")
            .track_style(Style::default().fg(theme::border()))
            .thumb_style(Style::default().fg(thumb_color));
        frame.render_stateful_widget(scrollbar, area, &mut sb_state);
    } else {
        transcript.last_scrollbar_area = Rect::default();
        transcript.scrollbar_dragging = false;
    }
}

fn wrap_styled_line_tracked(
    line: &Line<'_>,
    max_width: usize,
    out: &mut Vec<(Line<'static>, bool)>,
) {
    if line.spans.is_empty() {
        out.push((Line::from(""), false));
        return;
    }
    let mut cur_spans: Vec<Span<'static>> = Vec::new();
    let mut cur_width: usize = 0;
    let mut is_cont = false;

    for span in &line.spans {
        let style = span.style;
        let mut chunk = String::new();
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(1);
            if cur_width + cw > max_width && cur_width > 0 {
                if !chunk.is_empty() {
                    cur_spans.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                out.push((Line::from(std::mem::take(&mut cur_spans)), is_cont));
                is_cont = true;
                cur_width = 0;
            }
            chunk.push(ch);
            cur_width += cw;
        }
        if !chunk.is_empty() {
            cur_spans.push(Span::styled(chunk, style));
        }
    }
    out.push((Line::from(cur_spans), is_cont));
}

fn wrap_styled_line(line: &Line<'_>, max_width: usize, out: &mut Vec<Line<'static>>) {
    let mut tracked = Vec::new();
    wrap_styled_line_tracked(line, max_width, &mut tracked);
    out.extend(tracked.into_iter().map(|(l, _)| l));
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':' | '@')
}

/// Finds `(start_display_col, end_display_col_inclusive)` of the word covering `target_col`.
fn word_bounds_at_display_col(s: &str, target_col: usize) -> Option<(usize, usize)> {
    let mut cells: Vec<(usize, usize, char)> = Vec::new();
    let mut col = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(1).max(1);
        cells.push((col, col + cw - 1, ch));
        col += cw;
    }
    if cells.is_empty() {
        return None;
    }
    let idx = cells
        .iter()
        .position(|&(s_c, e_c, _)| target_col >= s_c && target_col <= e_c)
        .unwrap_or(cells.len() - 1);
    let target_is_word = is_word_char(cells[idx].2);
    let mut left = idx;
    while left > 0 && is_word_char(cells[left - 1].2) == target_is_word {
        left -= 1;
    }
    let mut right = idx;
    while right + 1 < cells.len() && is_word_char(cells[right + 1].2) == target_is_word {
        right += 1;
    }
    Some((cells[left].0, cells[right].1))
}

fn slice_by_display_cols(s: &str, col_start: usize, col_end: usize) -> &str {
    if col_start >= col_end {
        return "";
    }
    let mut col = 0usize;
    let mut byte_start = None;
    let mut byte_end = s.len();
    for (idx, ch) in s.char_indices() {
        let cw = ch.width().unwrap_or(1);
        let next_col = col + cw;
        if byte_start.is_none() && next_col > col_start {
            byte_start = Some(idx);
        }
        if col >= col_end {
            byte_end = idx;
            break;
        }
        col = next_col;
    }
    match byte_start {
        Some(bs) if bs <= byte_end => &s[bs..byte_end],
        _ => "",
    }
}

fn apply_selection_highlight(
    line: &Line<'static>,
    abs_idx: usize,
    sel: TextSelection,
) -> Line<'static> {
    let (start, end) = sel.ordered();
    if abs_idx < start.line_idx || abs_idx > end.line_idx {
        return line.clone();
    }
    let col_start = if abs_idx == start.line_idx {
        start.col
    } else {
        0
    };
    let col_end = if abs_idx == end.line_idx {
        end.col.saturating_add(1)
    } else {
        usize::MAX
    };
    let hl_style = Style::default()
        .fg(Color::Black)
        .bg(theme::accent())
        .add_modifier(Modifier::BOLD);

    let mut out_spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 2);
    let mut col = 0usize;
    for span in &line.spans {
        let mut buf = String::new();
        let mut buf_hl = false;
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(1);
            let ch_end = col + cw;
            let in_sel = ch_end > col_start && col < col_end;
            if !buf.is_empty() && in_sel != buf_hl {
                let st = if buf_hl { hl_style } else { span.style };
                out_spans.push(Span::styled(std::mem::take(&mut buf), st));
            }
            buf_hl = in_sel;
            buf.push(ch);
            col = ch_end;
        }
        if !buf.is_empty() {
            let st = if buf_hl { hl_style } else { span.style };
            out_spans.push(Span::styled(buf, st));
        }
    }
    Line::from(out_spans)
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
        } else if trimmed.starts_with("✓ ") {
            Style::default()
                .fg(theme::green())
                .add_modifier(Modifier::BOLD)
        } else if trimmed.starts_with("Press Ctrl+C")
            || trimmed.starts_with("Drag to select")
            || trimmed.starts_with("Cleared input")
        {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_selection_extracts_korean_and_joins_soft_wraps_cleanly() {
        let mut t = Transcript {
            last_transcript_area: Rect::new(1, 0, 40, 10),
            last_view_start: 0,
            last_wrapped_plain: vec![
                ("한글 테스트 문장".to_string(), false),
                ("이어지는 줄입니다".to_string(), true),
                ("다음 문단".to_string(), false),
            ],
            ..Default::default()
        };

        // Drag from col 5 ("테") on line 0 across soft-wrapped line 1 to col 3 ("음") on line 2
        assert!(t.start_selection(6, 0));
        assert!(t.update_selection(4, 2));
        let extracted = t.finish_selection().unwrap();
        assert_eq!(extracted, "테스트 문장이어지는 줄입니다\n다음");

        // Reversed drag (bottom-right to top-left) produces the exact same text
        assert!(t.start_selection(4, 2));
        assert!(t.update_selection(6, 0));
        assert_eq!(
            t.finish_selection().unwrap(),
            "테스트 문장이어지는 줄입니다\n다음"
        );
    }

    #[test]
    fn selection_highlight_preserves_full_line_text() {
        let line = Line::from(vec![
            Span::raw("hello "),
            Span::styled("한글", Style::default().fg(Color::Yellow)),
            Span::raw(" world"),
        ]);
        let sel = TextSelection {
            anchor: SelectionAnchor {
                line_idx: 0,
                col: 6,
            },
            head: SelectionAnchor {
                line_idx: 0,
                col: 9,
            },
            dragging: false,
        };
        let hl = apply_selection_highlight(&line, 0, sel);
        let text: String = hl.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "hello 한글 world");
        assert!(
            hl.spans
                .iter()
                .any(|s| s.content == "한글" && s.style.bg == Some(theme::accent()))
        );
    }

    #[test]
    fn double_click_selects_word_and_triple_click_selects_full_logical_line() {
        let mut t = Transcript {
            last_transcript_area: Rect::new(1, 0, 40, 10),
            last_view_start: 0,
            last_wrapped_plain: vec![
                ("run cargo_test 한글테스트".to_string(), false),
                ("이어지는_소프트랩".to_string(), true),
                ("next line".to_string(), false),
            ],
            ..Default::default()
        };

        // 1st click + 2nd click (double-click) inside `cargo_test` (display col 7 -> screen col 8)
        assert!(t.start_selection(8, 0));
        assert!(t.finish_selection().is_none());
        assert!(t.start_selection(8, 0));
        assert_eq!(t.finish_selection().as_deref(), Some("cargo_test"));

        // 3rd click (triple-click) selects the entire logical line including its soft wrap
        assert!(t.start_selection(8, 0));
        assert_eq!(
            t.finish_selection().as_deref(),
            Some("run cargo_test 한글테스트이어지는_소프트랩")
        );
    }

    #[test]
    fn scrollbar_click_jump_and_drag_scroll_work_without_triggering_selection() {
        let mut t = Transcript {
            last_max_scroll: 100,
            last_transcript_area: Rect::new(0, 2, 78, 21),
            last_scrollbar_area: Rect::new(78, 2, 2, 21),
            ..Default::default()
        };

        // Click inside text area does NOT engage scrollbar drag
        assert!(!t.start_scrollbar_drag(40, 12));
        assert!(!t.is_scrollbar_dragging());

        // Click at top of scrollbar gutter jumps all the way to the top (`scroll_from_bottom = 100`)
        assert!(t.start_scrollbar_drag(79, 2));
        assert!(t.is_scrollbar_dragging());
        assert_eq!(t.scroll_badge().as_deref(), Some("↑100"));
        assert!(!t.has_selection());

        // Dragging to the midpoint jumps to 50% even if mouse X drifted away from the scrollbar
        assert!(t.update_scrollbar_drag(12));
        assert_eq!(t.scroll_badge().as_deref(), Some("↑50"));

        // Dragging past bottom clamps to latest output (`scroll_from_bottom = 0`)
        assert!(t.update_scrollbar_drag(99));
        assert_eq!(t.scroll_badge(), None);

        // Mouse-up finishes drag cleanly without emitting selection text
        assert!(t.finish_scrollbar_drag());
        assert!(!t.is_scrollbar_dragging());
        assert!(t.finish_selection().is_none());
    }

    #[test]
    fn incremental_wrap_cache_appends_without_rewrapping_and_rebuilds_on_resize() {
        let mut t = Transcript::default();
        t.push_line(Line::from("short line"));
        t.push_line(Line::from("1234567890abcdefghij"));
        t.sync_wrap_cache(10);
        assert_eq!(t.wrapped_cache_width, 10);
        assert_eq!(t.wrapped_cached_src_len, 2);
        assert_eq!(t.cached_wrapped_lines.len(), 3); // 1 + 2 wrapped rows

        // Appending 1 more line only wraps the delta
        t.push_line(Line::from("tail"));
        t.sync_wrap_cache(10);
        assert_eq!(t.wrapped_cached_src_len, 3);
        assert_eq!(t.cached_wrapped_lines.len(), 4);

        // Resizing to wider width rebuilds cache cleanly
        t.sync_wrap_cache(40);
        assert_eq!(t.wrapped_cache_width, 40);
        assert_eq!(t.cached_wrapped_lines.len(), 3);
    }

    #[test]
    fn scroll_lock_preserves_reading_position_while_streaming() {
        let backend = ratatui::backend::TestBackend::new(60, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut transcript = Transcript::default();
        for i in 0..20 {
            transcript.push_line(Line::from(format!("line {i}")));
        }
        let input = InputBuffer::default();
        let mk_screen = |busy: bool, live_tail: &str| ScreenState {
            header_model: "m".into(),
            header_thinking: "t".into(),
            header_thinking_supported: true,
            header_right: "r".into(),
            status_left: "s".into(),
            status_right: String::new(),
            status_warn: false,
            busy,
            queued_count: 0,
            spinner_tick: 0,
            live_headline: "Streaming...".into(),
            live_preview: &[],
            live_tail: live_tail.into(),
            input: &input,
            secret_prompt_provider: None,
            completion: None,
            pending_question: None,
            pending_approval: None,
            permissions_panel: None,
        };

        // Initial draw at bottom, then scroll up 5 lines to read earlier output
        draw_screen(&mut terminal, &mut transcript, &mk_screen(true, "tail")).unwrap();
        transcript.scroll_up(5);
        draw_screen(&mut terminal, &mut transcript, &mk_screen(true, "tail")).unwrap();
        let locked_view_start = transcript.last_view_start;

        // Append 3 new streaming lines -> viewport must stay pinned to the exact same `view_start`
        for i in 20..23 {
            transcript.push_line(Line::from(format!("line {i}")));
        }
        draw_screen(&mut terminal, &mut transcript, &mk_screen(true, "tail")).unwrap();
        assert_eq!(transcript.last_view_start, locked_view_start);
    }
}
