use unicode_width::UnicodeWidthChar;

/// Multiline UTF-8 / Korean CJK-aware input editor buffer for `ratatui` `Viewport::Inline`.
/// Computes display columns via `unicode-width` so 2-cell Korean characters align cleanly.
#[derive(Debug, Default, Clone)]
pub struct InputBuffer {
    chars: Vec<char>,
    cursor: usize,
}

impl InputBuffer {
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn set_text(&mut self, s: &str) {
        self.chars = s.chars().filter(|&c| c != '\r').collect();
        self.cursor = self.chars.len();
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    pub fn take_text(&mut self) -> String {
        let out = self.text();
        self.clear();
        out
    }

    pub fn insert_char(&mut self, c: char) {
        self.chars.insert(self.cursor, c);
        self.cursor += 1;
    }

    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars() {
            if c == '\r' {
                continue;
            }
            self.insert_char(c);
        }
    }

    pub fn replace_char_range(&mut self, start: usize, end: usize, replacement: &str) {
        let s = start.min(self.chars.len());
        let e = end.min(self.chars.len()).max(s);
        let rep_chars: Vec<char> = replacement.chars().filter(|&c| c != '\r').collect();
        let rep_len = rep_chars.len();
        self.chars.splice(s..e, rep_chars);
        self.cursor = s + rep_len;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        // Atomically delete `[Image #N]` (or `[Image #N] `) pill tokens in a single Backspace.
        if let Some(start) = find_inline_image_pill_before(&self.chars, self.cursor) {
            self.chars.drain(start..self.cursor);
            self.cursor = start;
            return;
        }
        self.cursor -= 1;
        self.chars.remove(self.cursor);
    }

    pub fn delete(&mut self) {
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    pub fn delete_to_end(&mut self) {
        let mut end = self.cursor;
        while end < self.chars.len() && self.chars[end] != '\n' {
            end += 1;
        }
        if end > self.cursor {
            self.chars.drain(self.cursor..end);
        } else if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.chars.len() {
            self.cursor += 1;
        }
    }

    pub fn move_word_left(&mut self) {
        while self.cursor > 0 && self.chars[self.cursor - 1].is_whitespace() {
            self.cursor -= 1;
        }
        while self.cursor > 0 && !self.chars[self.cursor - 1].is_whitespace() {
            self.cursor -= 1;
        }
    }

    pub fn move_word_right(&mut self) {
        while self.cursor < self.chars.len() && !self.chars[self.cursor].is_whitespace() {
            self.cursor += 1;
        }
        while self.cursor < self.chars.len() && self.chars[self.cursor].is_whitespace() {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        while self.cursor > 0 && self.chars[self.cursor - 1] != '\n' {
            self.cursor -= 1;
        }
    }

    pub fn move_end(&mut self) {
        while self.cursor < self.chars.len() && self.chars[self.cursor] != '\n' {
            self.cursor += 1;
        }
    }

    /// Moves cursor up one logical line; returns `false` if already on the first line
    /// (allowing caller to fall through to prompt history navigation).
    pub fn move_up(&mut self) -> bool {
        let line_start = self.current_line_start();
        if line_start == 0 {
            return false;
        }
        let target_col = self.display_col_from(line_start, self.cursor);
        let prev_end = line_start - 1;
        let mut prev_start = prev_end;
        while prev_start > 0 && self.chars[prev_start - 1] != '\n' {
            prev_start -= 1;
        }
        self.cursor = self.index_at_display_col(prev_start, prev_end, target_col);
        true
    }

    /// Moves cursor down one logical line; returns `false` if already on the last line.
    pub fn move_down(&mut self) -> bool {
        let line_start = self.current_line_start();
        let line_end = self.current_line_end();
        if line_end >= self.chars.len() {
            return false;
        }
        let target_col = self.display_col_from(line_start, self.cursor);
        let next_start = line_end + 1;
        let mut next_end = next_start;
        while next_end < self.chars.len() && self.chars[next_end] != '\n' {
            next_end += 1;
        }
        self.cursor = self.index_at_display_col(next_start, next_end, target_col);
        true
    }

    pub fn delete_word_backward(&mut self) {
        while self.cursor > 0 && self.chars[self.cursor - 1].is_whitespace() {
            self.backspace();
        }
        while self.cursor > 0 && !self.chars[self.cursor - 1].is_whitespace() {
            self.backspace();
        }
    }

    /// Returns `(start_char_idx, end_char_idx, token_text)` for the whitespace-delimited token
    /// ending at the cursor.
    pub fn token_before_cursor(&self) -> Option<(usize, usize, String)> {
        if self.cursor == 0 {
            return None;
        }
        let mut start = self.cursor;
        while start > 0 && !self.chars[start - 1].is_whitespace() {
            start -= 1;
        }
        if start == self.cursor {
            return None;
        }
        let token: String = self.chars[start..self.cursor].iter().collect();
        Some((start, self.cursor, token))
    }

    /// Returns `(row, display_col)` of the cursor without wrapping.
    #[cfg(test)]
    pub fn cursor_row_col(&self) -> (u16, u16) {
        let mut row = 0u16;
        let mut col = 0u16;
        for &c in &self.chars[..self.cursor] {
            if c == '\n' {
                row = row.saturating_add(1);
                col = 0;
            } else {
                col = col.saturating_add(char_width(c));
            }
        }
        (row, col)
    }

    /// Computes wrapped `(visual_row, visual_col, total_visual_rows)` for a box of width `inner_width`.
    pub fn visual_cursor_and_rows(&self, inner_width: u16) -> (u16, u16, u16) {
        let width = inner_width.max(1);
        let mut row = 0u16;
        let mut col = 0u16;
        let mut cursor_row = 0u16;
        let mut cursor_col = 0u16;

        for (idx, &c) in self.chars.iter().enumerate() {
            if idx == self.cursor {
                cursor_row = row;
                cursor_col = col;
            }
            if c == '\n' {
                row = row.saturating_add(1);
                col = 0;
            } else {
                let cw = char_width(c);
                if col.saturating_add(cw) > width && col > 0 {
                    row = row.saturating_add(1);
                    col = cw;
                } else {
                    col = col.saturating_add(cw);
                }
            }
        }
        if self.cursor == self.chars.len() {
            cursor_row = row;
            cursor_col = col;
        }
        (cursor_row, cursor_col, row.saturating_add(1))
    }

    fn current_line_start(&self) -> usize {
        let mut i = self.cursor;
        while i > 0 && self.chars[i - 1] != '\n' {
            i -= 1;
        }
        i
    }

    fn current_line_end(&self) -> usize {
        let mut i = self.cursor;
        while i < self.chars.len() && self.chars[i] != '\n' {
            i += 1;
        }
        i
    }

    fn display_col_from(&self, start: usize, end: usize) -> u16 {
        self.chars[start..end]
            .iter()
            .fold(0u16, |acc, &c| acc.saturating_add(char_width(c)))
    }

    fn index_at_display_col(&self, start: usize, end: usize, target_col: u16) -> usize {
        let mut col = 0u16;
        for (idx, &c) in self.chars.iter().enumerate().take(end).skip(start) {
            let cw = char_width(c);
            if col.saturating_add(cw) > target_col {
                return idx;
            }
            col = col.saturating_add(cw);
        }
        end
    }
}

fn char_width(c: char) -> u16 {
    c.width().unwrap_or(1) as u16
}

/// Prompt history with draft preservation (`Up`/`Down`) and optional lightweight file persistence.
#[derive(Debug, Default, Clone)]
pub struct PromptHistory {
    entries: Vec<String>,
    index: Option<usize>,
    draft: String,
    persist_path: Option<std::path::PathBuf>,
}

impl PromptHistory {
    const MAX_ENTRIES: usize = 200;

    pub fn load(path: std::path::PathBuf) -> Self {
        let mut entries = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                let decoded = decode_history_line(line);
                if !decoded.trim().is_empty() {
                    entries.push(decoded);
                }
            }
            if entries.len() > Self::MAX_ENTRIES {
                let excess = entries.len() - Self::MAX_ENTRIES;
                entries.drain(..excess);
            }
        }
        Self {
            entries,
            index: None,
            draft: String::new(),
            persist_path: Some(path),
        }
    }

    pub fn push(&mut self, prompt: String) {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            self.reset_nav();
            return;
        }
        if self.entries.last().map(String::as_str) != Some(trimmed) {
            self.entries.push(trimmed.to_string());
            if self.entries.len() > Self::MAX_ENTRIES {
                self.entries.remove(0);
            }
            self.save_best_effort();
        }
        self.reset_nav();
    }

    fn save_best_effort(&self) {
        let Some(path) = &self.persist_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut body = String::new();
        for e in &self.entries {
            body.push_str(&encode_history_line(e));
            body.push('\n');
        }
        let _ = std::fs::write(path, body);
    }

    pub fn reset_nav(&mut self) {
        self.index = None;
        self.draft.clear();
    }

    pub fn prev(&mut self, current_input: &str) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let next_idx = match self.index {
            None => {
                self.draft = current_input.to_string();
                self.entries.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.index = Some(next_idx);
        self.entries.get(next_idx).cloned()
    }

    pub fn next(&mut self) -> Option<String> {
        let idx = self.index?;
        if idx + 1 < self.entries.len() {
            self.index = Some(idx + 1);
            self.entries.get(idx + 1).cloned()
        } else {
            self.index = None;
            Some(std::mem::take(&mut self.draft))
        }
    }
}

fn encode_history_line(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n")
}

fn decode_history_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn find_inline_image_pill_before(chars: &[char], cursor: usize) -> Option<usize> {
    if cursor == 0 {
        return None;
    }
    let mut end = cursor;
    if chars[end - 1] == ' ' {
        end -= 1;
    }
    if end == 0 || chars[end - 1] != ']' {
        return None;
    }
    let mut i = end - 1;
    let mut digits = 0usize;
    while i > 0 && chars[i - 1].is_ascii_digit() {
        i -= 1;
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    const PREFIX: &[char] = &['[', 'I', 'm', 'a', 'g', 'e', ' ', '#'];
    if i >= PREFIX.len() && &chars[i - PREFIX.len()..i] == PREFIX {
        Some(i - PREFIX.len())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_korean_cjk_display_columns_and_multiline_paste() {
        let mut buf = InputBuffer::default();
        buf.insert_str("한글 a");
        // '한'(2) + '글'(2) + ' '(1) + 'a'(1) == 6 display columns
        assert_eq!(buf.cursor_row_col(), (0, 6));

        buf.move_left();
        buf.move_left();
        buf.backspace(); // removes '글'
        assert_eq!(buf.text(), "한 a");
        assert_eq!(buf.cursor_row_col(), (0, 2));

        buf.move_end();
        buf.insert_str("\n둘째줄");
        assert_eq!(buf.cursor_row_col(), (1, 6));
    }

    #[test]
    fn multiline_up_down_and_history_roundtrip() {
        let mut buf = InputBuffer::default();
        buf.insert_str("첫째줄\n둘째");
        assert!(buf.move_up());
        assert_eq!(buf.cursor_row_col().0, 0);
        assert!(!buf.move_up()); // top line -> falls through to history
        assert!(buf.move_down());
        assert_eq!(buf.cursor_row_col().0, 1);
        assert!(!buf.move_down());

        let mut hist = PromptHistory::default();
        hist.push("first".into());
        hist.push("second".into());
        assert_eq!(hist.prev("typing").as_deref(), Some("second"));
        assert_eq!(hist.prev("second").as_deref(), Some("first"));
        assert_eq!(hist.next().as_deref(), Some("second"));
        assert_eq!(hist.next().as_deref(), Some("typing"));
    }

    #[test]
    fn replaces_token_range_for_completion() {
        let mut buf = InputBuffer::default();
        buf.insert_str("inspect @src/ma");
        let (s, e, tok) = buf.token_before_cursor().unwrap();
        assert_eq!(tok, "@src/ma");
        buf.replace_char_range(s, e, "@src/main.rs ");
        assert_eq!(buf.text(), "inspect @src/main.rs ");
    }

    #[test]
    fn backspace_deletes_inline_image_pill_atomically() {
        let mut buf = InputBuffer::default();
        buf.insert_str("look at [Image #1] ");
        buf.backspace();
        assert_eq!(buf.text(), "look at ");

        buf.insert_str("[Image #12]");
        buf.backspace();
        assert_eq!(buf.text(), "look at ");
    }
}
