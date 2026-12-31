use crate::tui::viewport::theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Renders a user prompt block with a subtle slate background and left accent bar
/// so user turns stand out cleanly in long transcripts.
/// Renders a user prompt as a visually distinct turn block:
/// subtle hairline turn divider + thick accent bar + `❯` prompt + cool tinted surface
/// (zero trailing right-padding spaces so terminal drag-to-copy stays spotless).
pub fn format_user_message_lines(prompt_text: &str) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "────────────────────────────────────────────────────────────",
            Style::default().fg(theme::border()),
        )),
    ];
    for (idx, line) in prompt_text.lines().enumerate() {
        let prompt_glyph = if idx == 0 { "❯ " } else { "  " };
        lines.push(Line::from(vec![
            Span::styled(
                "┃ ",
                Style::default()
                    .fg(theme::accent())
                    .bg(theme::user_bg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                prompt_glyph,
                Style::default()
                    .fg(theme::accent())
                    .bg(theme::user_bg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{line} "),
                Style::default()
                    .fg(theme::text())
                    .bg(theme::user_bg())
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines
}

/// Aligns assistant response lines along a crisp 2-column visual axis with a subtle `✦ ` marker
/// on the first non-empty line of each assistant reply block.
pub fn indent_assistant_lines(lines: Vec<Line<'static>>, started: &mut bool) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|mut line| {
            let is_blank = line.spans.iter().all(|s| s.content.trim().is_empty());
            if is_blank {
                return line;
            }
            if !*started {
                *started = true;
                line.spans.insert(
                    0,
                    Span::styled(
                        "✦ ",
                        Style::default()
                            .fg(theme::accent())
                            .add_modifier(Modifier::BOLD),
                    ),
                );
            } else {
                line.spans.insert(0, Span::raw("  "));
            }
            line
        })
        .collect()
}

/// Renders a muted 1-line turn footer summarizing elapsed time, steps, and tokens.
pub fn format_turn_summary_line(
    elapsed_sec: f64,
    steps: usize,
    input: u64,
    cache_read: u64,
    output: u64,
) -> Line<'static> {
    let total_in = input + cache_read;
    let step_unit = if steps == 1 { "step" } else { "steps" };
    let cache_part = if total_in > 0 {
        let pct = (cache_read as f64 / total_in as f64) * 100.0;
        format!(" · {pct:.0}% cached")
    } else {
        String::new()
    };
    Line::from(vec![
        Span::styled("  ╰ ", Style::default().fg(theme::border())),
        Span::styled(
            format!(
                "{elapsed_sec:.1}s · {steps} {step_unit} · {} in / {} out{cache_part}",
                format_compact_tok(total_in),
                format_compact_tok(output),
            ),
            Style::default().fg(theme::dim()),
        ),
    ])
}

fn format_compact_tok(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

/// Incremental line-level Markdown renderer for transcript streaming:
/// - TrueColor muted palette matching `viewport::theme`
/// - Rounded code block fences (`╭─ lang ─` / `╰───`) with lightweight syntax highlighting
/// - Buffered column-aligned Markdown tables
/// - Inline `` `code` ``, `**bold**`, `*italic*`, and `[label](url)` links
#[derive(Debug, Default)]
pub struct MarkdownStreamRenderer {
    in_code_block: bool,
    code_lang: String,
    pending: String,
    table_rows: Vec<TableRow>,
    max_width: Option<usize>,
}

#[derive(Debug)]
enum TableRow {
    Cells(Vec<String>),
    Separator,
}

impl MarkdownStreamRenderer {
    pub fn push_delta(&mut self, delta: &str) -> Vec<Line<'static>> {
        self.pending.push_str(delta);
        let mut out = Vec::new();
        while let Some(pos) = self.pending.find('\n') {
            let line = self.pending[..pos].trim_end_matches('\r').to_string();
            self.pending.drain(..=pos);
            out.extend(self.process_completed_line(&line));
        }
        out
    }

    pub fn flush(&mut self) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let tail = std::mem::take(&mut self.pending);
            out.extend(self.process_completed_line(tail.trim_end_matches('\r')));
        }
        out.extend(self.flush_table());
        out
    }

    pub fn set_max_width(&mut self, width: usize) {
        self.max_width = Some(width.max(24));
    }

    pub fn pending_tail(&self) -> &str {
        &self.pending
    }

    /// Returns a live column-aligned preview of any currently buffered Markdown table rows
    /// so streamed rows remain visible continuously instead of vanishing at each newline.
    pub fn live_table_preview(&self) -> Vec<Line<'static>> {
        if self.table_rows.is_empty() {
            Vec::new()
        } else {
            render_table_rows(&self.table_rows, self.max_width)
        }
    }

    pub fn reset(&mut self) {
        self.in_code_block = false;
        self.code_lang.clear();
        self.pending.clear();
        self.table_rows.clear();
    }

    fn process_completed_line(&mut self, line: &str) -> Vec<Line<'static>> {
        let trimmed = line.trim_start();

        // If we are outside a code block and this looks like a Markdown table row, buffer it for alignment.
        if !self.in_code_block
            && trimmed.starts_with('|')
            && trimmed.ends_with('|')
            && trimmed.len() >= 3
        {
            let inner = &trimmed[1..trimmed.len() - 1];
            let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
            let is_sep = !cells.is_empty()
                && cells
                    .iter()
                    .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'));
            if is_sep {
                self.table_rows.push(TableRow::Separator);
            } else {
                self.table_rows.push(TableRow::Cells(cells));
            }
            return Vec::new();
        }

        let mut out = self.flush_table();
        out.push(self.render_line(line));
        out
    }

    fn flush_table(&mut self) -> Vec<Line<'static>> {
        if self.table_rows.is_empty() {
            return Vec::new();
        }
        let rows = std::mem::take(&mut self.table_rows);
        render_table_rows(&rows, self.max_width)
    }

    fn render_line(&mut self, line: &str) -> Line<'static> {
        let trimmed = line.trim_start();
        if let Some(after_fence) = trimmed.strip_prefix("```") {
            if self.in_code_block {
                self.in_code_block = false;
                self.code_lang.clear();
                return Line::from(Span::styled(
                    "  ╰────────────────────────────────────────────",
                    Style::default().fg(theme::border()),
                ));
            } else {
                self.in_code_block = true;
                self.code_lang = after_fence.trim().to_string();
                let header = if self.code_lang.is_empty() {
                    "  ╭─ code ─────────────────────────────────────".to_string()
                } else {
                    format!(
                        "  ╭─ {} {}",
                        self.code_lang,
                        "─".repeat(39usize.saturating_sub(self.code_lang.width()))
                    )
                };
                return Line::from(Span::styled(header, Style::default().fg(theme::border())));
            }
        }

        if self.in_code_block {
            let mut spans = vec![Span::styled("  │ ", Style::default().fg(theme::border()))];
            spans.extend(highlight_code_line(&self.code_lang, line));
            return Line::from(spans);
        }

        // Headings
        if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            return Line::from(Span::styled(
                h.to_string(),
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD),
            ));
        }

        // Blockquote
        if let Some(q) = trimmed.strip_prefix("> ") {
            return Line::from(vec![
                Span::styled("  ▎ ", Style::default().fg(theme::border())),
                Span::styled(
                    q.to_string(),
                    Style::default()
                        .fg(theme::muted())
                        .add_modifier(Modifier::ITALIC),
                ),
            ]);
        }

        // Horizontal rule
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            return Line::from(Span::styled(
                "  ────────────────────────────────────────────",
                Style::default().fg(theme::border()),
            ));
        }

        // Unordered bullet
        let indent_len = line.len().saturating_sub(trimmed.len());
        let indent = &line[..indent_len];
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let mut spans = vec![
                Span::raw(indent.to_string()),
                Span::styled("• ", Style::default().fg(theme::amber())),
            ];
            spans.extend(parse_inline_spans(rest));
            return Line::from(spans);
        }

        // Ordered list (`1. `, `2. `)
        if let Some((num_part, rest)) = trimmed.split_once(". ")
            && !num_part.is_empty()
            && num_part.len() <= 3
            && num_part.chars().all(|c| c.is_ascii_digit())
        {
            let mut spans = vec![
                Span::raw(indent.to_string()),
                Span::styled(
                    format!("{num_part}. "),
                    Style::default()
                        .fg(theme::amber())
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            spans.extend(parse_inline_spans(rest));
            return Line::from(spans);
        }

        Line::from(parse_inline_spans(line))
    }
}

fn render_table_rows(rows: &[TableRow], max_width: Option<usize>) -> Vec<Line<'static>> {
    let col_count = rows
        .iter()
        .filter_map(|r| match r {
            TableRow::Cells(c) => Some(c.len()),
            TableRow::Separator => None,
        })
        .max()
        .unwrap_or(0);
    if col_count == 0 {
        return Vec::new();
    }

    enum StyledRow {
        Separator,
        Cells(Vec<Vec<Span<'static>>>),
    }

    let mut styled_rows = Vec::with_capacity(rows.len());
    let mut col_widths = vec![1usize; col_count];
    let mut seen_header = false;

    for r in rows {
        match r {
            TableRow::Separator => styled_rows.push(StyledRow::Separator),
            TableRow::Cells(cells) => {
                let is_header = !seen_header;
                seen_header = true;
                let mut row_spans = Vec::with_capacity(col_count);
                for (i, col_w) in col_widths.iter_mut().enumerate() {
                    let raw = cells.get(i).map(String::as_str).unwrap_or("");
                    let cell_spans = if is_header {
                        let plain = spans_plain_text(&parse_inline_spans(raw));
                        vec![Span::styled(
                            plain,
                            Style::default()
                                .fg(theme::accent())
                                .add_modifier(Modifier::BOLD),
                        )]
                    } else {
                        parse_inline_spans(raw)
                    };
                    let w = spans_display_width(&cell_spans);
                    *col_w = (*col_w).max(w);
                    row_spans.push(cell_spans);
                }
                styled_rows.push(StyledRow::Cells(row_spans));
            }
        }
    }

    // Fit within available terminal width by shrinking the widest columns cleanly;
    // cells exceeding their column budget will wrap cleanly inside borders.
    // Total rendered width = 2 ("  ") + 1 ("│") + sum(col_w + 3 (" " + col + " │"))
    if let Some(limit) = max_width {
        let overhead = 3 + 3 * col_count;
        if limit > overhead {
            let budget = limit - overhead;
            let min_col = (budget / col_count).clamp(4, 10);
            while col_widths.iter().sum::<usize>() > budget {
                let Some((widest_idx, &widest_val)) =
                    col_widths.iter().enumerate().max_by_key(|&(_, w)| w)
                else {
                    break;
                };
                if widest_val <= min_col {
                    break;
                }
                col_widths[widest_idx] -= 1;
            }
        }
    }

    let border = Style::default().fg(theme::border());
    let mut out = Vec::new();

    for r in styled_rows {
        match r {
            StyledRow::Separator => {
                let bar: String = col_widths
                    .iter()
                    .map(|&w| "─".repeat(w + 2))
                    .collect::<Vec<_>>()
                    .join("┼");
                out.push(Line::from(Span::styled(format!("  ├{bar}┤"), border)));
            }
            StyledRow::Cells(cells) => {
                let wrapped_cells: Vec<Vec<Vec<Span<'static>>>> = cells
                    .iter()
                    .enumerate()
                    .map(|(i, sp)| wrap_spans_to_width(sp, col_widths[i]))
                    .collect();
                let row_height = wrapped_cells.iter().map(|c| c.len()).max().unwrap_or(1);

                for line_idx in 0..row_height {
                    let mut spans = vec![Span::styled("  │ ", border)];
                    for (i, &col_w) in col_widths.iter().enumerate() {
                        if let Some(cell_line) = wrapped_cells[i].get(line_idx) {
                            let used_w = spans_display_width(cell_line);
                            spans.extend(cell_line.iter().cloned());
                            if used_w < col_w {
                                spans.push(Span::raw(" ".repeat(col_w - used_w)));
                            }
                        } else {
                            spans.push(Span::raw(" ".repeat(col_w)));
                        }
                        if i + 1 < col_count {
                            spans.push(Span::styled(" │ ", border));
                        } else {
                            spans.push(Span::styled(" │", border));
                        }
                    }
                    out.push(Line::from(spans));
                }
            }
        }
    }
    out
}

fn spans_display_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

fn spans_plain_text(spans: &[Span<'_>]) -> String {
    let mut out = String::new();
    for s in spans {
        out.push_str(s.content.as_ref());
    }
    out
}

fn wrap_spans_to_width(spans: &[Span<'static>], max_w: usize) -> Vec<Vec<Span<'static>>> {
    if max_w == 0 || spans.is_empty() {
        return vec![Vec::new()];
    }
    if spans_display_width(spans) <= max_w {
        return vec![spans.to_vec()];
    }

    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur_line: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;

    for span in spans {
        let style = span.style;
        let mut chunk = String::new();
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(1);
            if cur_w + cw > max_w && cur_w > 0 {
                if !chunk.is_empty() {
                    cur_line.push(Span::styled(std::mem::take(&mut chunk), style));
                }
                lines.push(std::mem::take(&mut cur_line));
                cur_w = 0;
                if ch == ' ' {
                    continue;
                }
            }
            chunk.push(ch);
            cur_w += cw;
        }
        if !chunk.is_empty() {
            cur_line.push(Span::styled(chunk, style));
        }
    }
    if !cur_line.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }
    lines
}

/// Parses inline `` `code` ``, `**bold**`, `*italic*`, and `[label](url)` links into styled spans.
pub fn parse_inline_spans(text: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    let mut buf = String::new();

    while i < chars.len() {
        // Inline code: `...`
        if chars[i] == '`'
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '`')
        {
            let end = i + 1 + rel_end;
            if !buf.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut buf),
                    Style::default().fg(theme::text()),
                ));
            }
            let code: String = chars[i + 1..end].iter().collect();
            spans.push(Span::styled(
                code,
                Style::default().fg(theme::amber()).bg(theme::sel_bg()),
            ));
            i = end + 1;
            continue;
        }

        // Bold: **...**
        if i + 1 < chars.len()
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && let Some(rel_end) = chars[i + 2..]
                .windows(2)
                .position(|w| w[0] == '*' && w[1] == '*')
        {
            let end = i + 2 + rel_end;
            if !buf.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut buf),
                    Style::default().fg(theme::text()),
                ));
            }
            let bold: String = chars[i + 2..end].iter().collect();
            spans.push(Span::styled(
                bold,
                Style::default()
                    .fg(theme::text())
                    .add_modifier(Modifier::BOLD),
            ));
            i = end + 2;
            continue;
        }

        // Italic: *...*
        if chars[i] == '*'
            && (i + 1 < chars.len() && chars[i + 1] != ' ' && chars[i + 1] != '*')
            && let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '*')
        {
            let end = i + 1 + rel_end;
            if end > i + 1 {
                if !buf.is_empty() {
                    spans.push(Span::styled(
                        std::mem::take(&mut buf),
                        Style::default().fg(theme::text()),
                    ));
                }
                let italic: String = chars[i + 1..end].iter().collect();
                spans.push(Span::styled(
                    italic,
                    Style::default()
                        .fg(theme::muted())
                        .add_modifier(Modifier::ITALIC),
                ));
                i = end + 1;
                continue;
            }
        }

        // Markdown link: [label](url)
        if chars[i] == '['
            && let Some(rel_close_br) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let close_br = i + 1 + rel_close_br;
            if close_br + 1 < chars.len()
                && chars[close_br + 1] == '('
                && let Some(rel_close_p) = chars[close_br + 2..].iter().position(|&c| c == ')')
            {
                let close_p = close_br + 2 + rel_close_p;
                if !buf.is_empty() {
                    spans.push(Span::styled(
                        std::mem::take(&mut buf),
                        Style::default().fg(theme::text()),
                    ));
                }
                let label: String = chars[i + 1..close_br].iter().collect();
                spans.push(Span::styled(
                    label,
                    Style::default()
                        .fg(theme::accent())
                        .add_modifier(Modifier::UNDERLINED),
                ));
                i = close_p + 1;
                continue;
            }
        }

        buf.push(chars[i]);
        i += 1;
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, Style::default().fg(theme::text())));
    }
    if spans.is_empty() {
        spans.push(Span::raw(String::new()));
    }
    spans
}

pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

/// Renders a completed tool execution card with visual hierarchy:
/// - Quiet muted style for read-only exploration (`read`, `grep`)
/// - Clear accent + colored diff/preview for mutations & shell runs (`apply_patch`, `bash`)
pub fn format_tool_end_lines(
    name: &str,
    arg_summary: &str,
    is_error: bool,
    duration_ms: u64,
    result_summary: &str,
    preview: &[String],
    expanded: bool,
) -> Vec<Line<'static>> {
    let is_detached = result_summary.starts_with("detached ->");
    let is_readonly = matches!(name, "read" | "grep") && !is_error;

    let (icon, icon_color) = if is_error {
        ("✗", theme::red())
    } else if is_detached {
        ("⇄", theme::purple())
    } else if is_readonly {
        ("·", theme::dim())
    } else {
        ("●", theme::green())
    };

    let dur = format_duration(duration_ms);
    let name_style = if is_readonly {
        Style::default().fg(theme::muted())
    } else {
        Style::default()
            .fg(theme::amber())
            .add_modifier(Modifier::BOLD)
    };
    let arg_style = if is_readonly {
        Style::default().fg(theme::dim())
    } else {
        Style::default().fg(theme::text())
    };

    let mut header_spans = vec![
        Span::styled(
            format!("{icon} "),
            Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{name} "), name_style),
    ];
    if !arg_summary.is_empty() {
        header_spans.push(Span::styled(format!("{arg_summary} "), arg_style));
    }
    header_spans.push(Span::styled(
        format!("({result_summary} · {dur})"),
        Style::default().fg(if is_error { theme::red() } else { theme::dim() }),
    ));

    let mut lines = vec![Line::from(header_spans)];

    if name == "apply_patch" && !preview.is_empty() {
        let max_diff = if expanded { 80 } else { 14 };
        let filtered: Vec<&String> = preview
            .iter()
            .filter(|r| r.as_str() != "*** Begin Patch" && r.as_str() != "*** End Patch")
            .collect();
        let shown_len = filtered.len().min(max_diff);
        let has_more = filtered.len() > max_diff;
        for (idx, raw) in filtered.iter().take(max_diff).enumerate() {
            let style = if raw.starts_with("*** ") {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else if raw.starts_with("@@") {
                Style::default().fg(theme::purple())
            } else if raw.starts_with('+') {
                Style::default().fg(theme::green())
            } else if raw.starts_with('-') {
                Style::default().fg(theme::red())
            } else {
                Style::default().fg(theme::dim())
            };
            let rail = if !has_more && idx + 1 == shown_len {
                "  ╰ "
            } else {
                "  │ "
            };
            lines.push(Line::from(vec![
                Span::styled(rail, Style::default().fg(theme::border())),
                Span::styled((*raw).clone(), style),
            ]));
        }
        if has_more {
            lines.push(Line::from(vec![
                Span::styled("  ╰ ", Style::default().fg(theme::border())),
                Span::styled(
                    format!(
                        "+{} more patch lines · Ctrl+O expand",
                        filtered.len() - max_diff
                    ),
                    Style::default().fg(theme::dim()),
                ),
            ]));
        }
    } else if !preview.is_empty() {
        let limit = if expanded {
            40
        } else if is_readonly {
            0
        } else if is_error {
            6
        } else {
            2
        };
        let preview_color = if is_error {
            theme::red()
        } else {
            theme::muted()
        };
        let shown_len = preview.len().min(limit);
        let has_more = limit > 0 && preview.len() > limit;
        for (idx, raw) in preview.iter().take(limit).enumerate() {
            let rail = if !has_more && idx + 1 == shown_len {
                "  ╰ "
            } else {
                "  │ "
            };
            lines.push(Line::from(vec![
                Span::styled(rail, Style::default().fg(theme::border())),
                Span::styled(raw.clone(), Style::default().fg(preview_color)),
            ]));
        }
        if has_more {
            lines.push(Line::from(vec![
                Span::styled("  ╰ ", Style::default().fg(theme::border())),
                Span::styled(
                    format!("+{} more lines · Ctrl+O expand", preview.len() - limit),
                    Style::default().fg(theme::dim()),
                ),
            ]));
        }
    }

    lines
}

pub fn format_thinking_lines(text: &str) -> Vec<Line<'static>> {
    text.lines()
        .map(|l| {
            Line::from(vec![
                Span::styled("  ⋯ ", Style::default().fg(theme::dim())),
                Span::styled(
                    l.to_string(),
                    Style::default()
                        .fg(theme::dim())
                        .add_modifier(Modifier::ITALIC),
                ),
            ])
        })
        .collect()
}

/// Renders unified `git diff` output with muted TrueColor headers, hunks, and +/- lines.
pub fn format_git_diff_lines(diff: &str, max_lines: usize) -> Vec<Line<'static>> {
    let all: Vec<&str> = diff.lines().collect();
    let mut out = Vec::new();
    for raw in all.iter().take(max_lines) {
        let style = if raw.starts_with("diff --git")
            || raw.starts_with("+++ ")
            || raw.starts_with("--- ")
        {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
        } else if raw.starts_with("@@") {
            Style::default().fg(theme::purple())
        } else if raw.starts_with('+') {
            Style::default().fg(theme::green())
        } else if raw.starts_with('-') {
            Style::default().fg(theme::red())
        } else {
            Style::default().fg(theme::dim())
        };
        out.push(Line::from(vec![
            Span::styled("  │ ", Style::default().fg(theme::border())),
            Span::styled((*raw).to_string(), style),
        ]));
    }
    if all.len() > max_lines {
        out.push(Line::from(Span::styled(
            format!("  … (+{} more diff lines)", all.len() - max_lines),
            Style::default().fg(theme::dim()),
        )));
    }
    out
}

/// Zero-dependency lightweight syntax highlighter for fenced code blocks.
pub fn highlight_code_line(lang: &str, line: &str) -> Vec<Span<'static>> {
    let l = lang.trim().to_ascii_lowercase();
    let hash_comments = matches!(
        l.as_str(),
        "py" | "python" | "sh" | "bash" | "zsh" | "yaml" | "yml" | "toml"
    );
    let slash_comments = matches!(
        l.as_str(),
        "" | "rs" | "rust" | "ts" | "tsx" | "js" | "jsx" | "go" | "c" | "cpp" | "java"
    );

    let mut spans = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0usize;
    let mut plain = String::new();

    while i < chars.len() {
        if (slash_comments && i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '/')
            || (hash_comments && chars[i] == '#')
        {
            if !plain.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut plain),
                    Style::default().fg(theme::text()),
                ));
            }
            let rest: String = chars[i..].iter().collect();
            spans.push(Span::styled(
                rest,
                Style::default()
                    .fg(theme::dim())
                    .add_modifier(Modifier::ITALIC),
            ));
            break;
        }

        if chars[i] == '"' || chars[i] == '\'' {
            let quote = chars[i];
            if !plain.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut plain),
                    Style::default().fg(theme::text()),
                ));
            }
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let s: String = chars[start..i].iter().collect();
            spans.push(Span::styled(s, Style::default().fg(theme::green())));
            continue;
        }

        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if is_code_keyword(&word) {
                if !plain.is_empty() {
                    spans.push(Span::styled(
                        std::mem::take(&mut plain),
                        Style::default().fg(theme::text()),
                    ));
                }
                spans.push(Span::styled(
                    word,
                    Style::default()
                        .fg(theme::accent())
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                plain.push_str(&word);
            }
            continue;
        }

        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            if !plain.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut plain),
                    Style::default().fg(theme::text()),
                ));
            }
            let num: String = chars[start..i].iter().collect();
            spans.push(Span::styled(num, Style::default().fg(theme::purple())));
            continue;
        }

        plain.push(chars[i]);
        i += 1;
    }

    if !plain.is_empty() {
        spans.push(Span::styled(plain, Style::default().fg(theme::text())));
    }
    if spans.is_empty() {
        spans.push(Span::raw(String::new()));
    }
    spans
}

fn is_code_keyword(w: &str) -> bool {
    matches!(
        w,
        "fn" | "let"
            | "mut"
            | "pub"
            | "struct"
            | "enum"
            | "impl"
            | "trait"
            | "match"
            | "use"
            | "mod"
            | "async"
            | "await"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "break"
            | "continue"
            | "def"
            | "class"
            | "import"
            | "from"
            | "with"
            | "try"
            | "except"
            | "raise"
            | "yield"
            | "const"
            | "var"
            | "function"
            | "export"
            | "interface"
            | "type"
            | "true"
            | "false"
            | "None"
            | "null"
            | "self"
            | "Self"
            | "Ok"
            | "Err"
            | "Some"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_stream_renders_aligned_tables_links_italics_and_rounded_code() {
        let mut r = MarkdownStreamRenderer::default();
        let lines = r.push_delta(
            "# Title\n1. Use `cargo test` for *fast* [docs](https://example.com)\n| Metric | Value |\n|---|---|\n| a | 12345 |\n```rust\nfn main() { let x = 42; }\n```\ntail",
        );
        assert_eq!(lines.len(), 8);
        assert_eq!(r.pending_tail(), "tail");

        // Table cells should be column-aligned
        let table_header: String = lines[2].spans.iter().map(|s| s.content.as_ref()).collect();
        let table_row: String = lines[4].spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(table_header.width(), table_row.width());

        // Code block uses rounded top fence and TrueColor accent keyword
        let fence: String = lines[5].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(fence.contains("╭─ rust"));
        assert!(
            lines[6]
                .spans
                .iter()
                .any(|s| s.content == "fn" && s.style.fg == Some(theme::accent()))
        );

        let flushed = r.flush();
        assert_eq!(flushed.len(), 1);
    }

    #[test]
    fn streams_table_preview_live_without_vanishing_rows() {
        let mut r = MarkdownStreamRenderer::default();
        assert!(r.push_delta("| Name | Score |\n").is_empty());
        assert_eq!(r.live_table_preview().len(), 1);

        assert!(r.push_delta("|---|---|\n| ah | 99 |\n").is_empty());
        let preview = r.live_table_preview();
        assert_eq!(preview.len(), 3);
        let row_txt: String = preview[2]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(row_txt.contains("ah") && row_txt.contains("99"));

        let committed = r.push_delta("Done\n");
        assert_eq!(committed.len(), 4);
        assert!(r.live_table_preview().is_empty());
    }

    #[test]
    fn table_aligns_wide_inline_code_and_wraps_cleanly_in_narrow_width() {
        let md_table = "| 어댑터 | 대상 벤치마크 |\n\
                        |---|---|\n\
                        | `swebench`, `swebench_live`, `swebench_pro` | SWE-bench 계열 |\n\
                        | `senior_swebench`, `git_history`, `cleanroom`, `fullstack_v2` | 자체·통제 실험용 |\n";

        // 1. Wide terminal: all rows (header, separator, data) have identical exact display width.
        let mut wide = MarkdownStreamRenderer::default();
        wide.set_max_width(140);
        let wide_lines = wide.push_delta(&format!("{md_table}\n"));
        let widths: Vec<usize> = wide_lines[..4]
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.width()).sum())
            .collect();
        assert!(
            widths.iter().all(|&w| w == widths[0] && w <= 140),
            "got {widths:?}"
        );

        // 2. Narrow terminal: long cell wraps inside column borders with zero overflow.
        let mut narrow = MarkdownStreamRenderer::default();
        narrow.set_max_width(58);
        let narrow_lines = narrow.push_delta(&format!("{md_table}\n"));
        assert!(narrow_lines.len() > 5, "expected wrapped multi-line rows");
        let n_widths: Vec<usize> = narrow_lines[..narrow_lines.len() - 1]
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.width()).sum())
            .collect();
        assert!(
            n_widths.iter().all(|&w| w == n_widths[0] && w <= 58),
            "got {n_widths:?}"
        );
    }

    #[test]
    fn tool_end_formats_colored_apply_patch_diff() {
        let preview = vec![
            "*** Begin Patch".into(),
            "*** Update File: src/app.rs".into(),
            "@@".into(),
            "-let x = 1;".into(),
            "+let x = 2;".into(),
            "*** End Patch".into(),
        ];
        let lines = format_tool_end_lines(
            "apply_patch",
            "src/app.rs",
            false,
            14,
            "patched src/app.rs",
            &preview,
            false,
        );
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[3].spans[1].style.fg, Some(theme::red()));
        assert_eq!(lines[4].spans[1].style.fg, Some(theme::green()));
    }

    #[test]
    fn tool_end_collapses_and_expands_bash_output() {
        let preview: Vec<String> = (1..=10).map(|i| format!("output line {i}")).collect();
        let collapsed = format_tool_end_lines(
            "bash",
            "$ cargo test",
            false,
            120,
            "exit=0",
            &preview,
            false,
        );
        // 1 header + 2 preview lines + 1 "... (+8 more lines · Ctrl+O expand)"
        assert_eq!(collapsed.len(), 4);
        let hint: String = collapsed[3]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(hint.contains("+8 more lines") && hint.contains("Ctrl+O"));

        let expanded =
            format_tool_end_lines("bash", "$ cargo test", false, 120, "exit=0", &preview, true);
        assert_eq!(expanded.len(), 11);
    }
}
