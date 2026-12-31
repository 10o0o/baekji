use crate::tui::viewport::{theme, truncate_to_width};
use baekji_core::PermissionRules;
use baekji_protocol::ApprovalMode;
use baekji_tools::SandboxBackend;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermTab {
    Mode,
    Allow,
    Ask,
    Deny,
}

impl PermTab {
    const ALL: [PermTab; 4] = [PermTab::Mode, PermTab::Allow, PermTab::Ask, PermTab::Deny];

    fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn rule_kind(self) -> Option<&'static str> {
        match self {
            PermTab::Mode => None,
            PermTab::Allow => Some("allow"),
            PermTab::Ask => Some("ask"),
            PermTab::Deny => Some("deny"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionsAction {
    Continue,
    SetMode(ApprovalMode),
    AddRule {
        kind: &'static str,
        pattern: String,
        local: bool,
    },
    RemoveRule {
        pattern: String,
        local: bool,
    },
    Close,
}

const MODES: [(ApprovalMode, &str, &str); 3] = [
    (
        ApprovalMode::Suggest,
        "suggest",
        "Ask before every file edit or mutating shell command",
    ),
    (
        ApprovalMode::AutoEdit,
        "auto-edit",
        "Auto-run workspace edits & sandboxed commands; ask on external/high-impact (Recommended)",
    ),
    (
        ApprovalMode::FullAuto,
        "full-auto",
        "Run everything without approval prompts (for isolated containers)",
    ),
];

/// Interactive Claude-Code-style 4-tab permissions card (`[Mode]`, `[Allow]`, `[Ask]`, `[Deny]`)
/// with live Global/Repo scope switching (`s`), inline `+ Add rule` typing, and instant rule delete.
pub struct ActivePermissionsPanel {
    tab: PermTab,
    cursor: usize,
    local_scope: bool,
    adding: bool,
    draft: String,
    feedback: Option<(String, bool)>,
    sandbox_backend: SandboxBackend,
}

impl ActivePermissionsPanel {
    pub fn new(
        current_mode: ApprovalMode,
        local_scope: bool,
        sandbox_backend: SandboxBackend,
    ) -> Self {
        let initial_cursor = MODES
            .iter()
            .position(|(m, _, _)| *m == current_mode)
            .unwrap_or(1);
        Self {
            tab: PermTab::Mode,
            cursor: initial_cursor,
            local_scope,
            adding: false,
            draft: String::new(),
            feedback: None,
            sandbox_backend,
        }
    }

    pub fn set_feedback(&mut self, msg: String, ok: bool) {
        self.feedback = Some((msg, ok));
    }

    #[cfg(test)]
    pub fn is_local_scope(&self) -> bool {
        self.local_scope
    }

    #[cfg(test)]
    pub fn active_tab(&self) -> PermTab {
        self.tab
    }

    #[cfg(test)]
    pub fn is_adding(&self) -> bool {
        self.adding
    }

    fn rules_for_tab<'a>(&self, rules: &'a PermissionRules) -> &'a [String] {
        match self.tab {
            PermTab::Mode => &[],
            PermTab::Allow => &rules.allow,
            PermTab::Ask => &rules.ask,
            PermTab::Deny => &rules.deny,
        }
    }

    fn row_count(&self, rules: &PermissionRules) -> usize {
        match self.tab {
            PermTab::Mode => MODES.len(),
            PermTab::Allow | PermTab::Ask | PermTab::Deny => 1 + self.rules_for_tab(rules).len(),
        }
    }

    fn clamp_cursor(&mut self, rules: &PermissionRules) {
        let count = self.row_count(rules);
        if count == 0 {
            self.cursor = 0;
        } else if self.cursor >= count {
            self.cursor = count - 1;
        }
    }

    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        current_mode: ApprovalMode,
        rules: &PermissionRules,
    ) -> PermissionsAction {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return PermissionsAction::Close;
        }

        if self.adding {
            return match key.code {
                KeyCode::Esc => {
                    self.adding = false;
                    self.draft.clear();
                    PermissionsAction::Continue
                }
                KeyCode::Enter => {
                    let pat = self.draft.trim().to_string();
                    self.adding = false;
                    self.draft.clear();
                    if pat.is_empty() {
                        self.set_feedback("Empty pattern cancelled".into(), false);
                        PermissionsAction::Continue
                    } else if let Some(kind) = self.tab.rule_kind() {
                        PermissionsAction::AddRule {
                            kind,
                            pattern: pat,
                            local: self.local_scope,
                        }
                    } else {
                        PermissionsAction::Continue
                    }
                }
                KeyCode::Backspace => {
                    self.draft.pop();
                    PermissionsAction::Continue
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.draft.clear();
                    PermissionsAction::Continue
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    self.draft.push(c);
                    PermissionsAction::Continue
                }
                _ => PermissionsAction::Continue,
            };
        }

        self.clamp_cursor(rules);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => PermissionsAction::Close,
            KeyCode::Right | KeyCode::Tab => {
                self.tab = self.tab.next();
                self.reset_cursor_for_tab(current_mode);
                PermissionsAction::Continue
            }
            KeyCode::Left | KeyCode::BackTab => {
                self.tab = self.tab.prev();
                self.reset_cursor_for_tab(current_mode);
                PermissionsAction::Continue
            }
            KeyCode::Char('1') => {
                self.tab = PermTab::Mode;
                self.reset_cursor_for_tab(current_mode);
                PermissionsAction::Continue
            }
            KeyCode::Char('2') => {
                self.tab = PermTab::Allow;
                self.cursor = 0;
                PermissionsAction::Continue
            }
            KeyCode::Char('3') => {
                self.tab = PermTab::Ask;
                self.cursor = 0;
                PermissionsAction::Continue
            }
            KeyCode::Char('4') => {
                self.tab = PermTab::Deny;
                self.cursor = 0;
                PermissionsAction::Continue
            }
            KeyCode::Char('s') => {
                self.local_scope = !self.local_scope;
                let scope = if self.local_scope {
                    "Local (.baekji/permissions.yaml)"
                } else {
                    "Global (~/.config/baekji/permissions.yaml)"
                };
                self.set_feedback(format!("Target scope -> {scope}"), true);
                PermissionsAction::Continue
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let count = self.row_count(rules);
                if count > 0 {
                    self.cursor = if self.cursor == 0 {
                        count - 1
                    } else {
                        self.cursor - 1
                    };
                }
                PermissionsAction::Continue
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let count = self.row_count(rules);
                if count > 0 {
                    self.cursor = (self.cursor + 1) % count;
                }
                PermissionsAction::Continue
            }
            KeyCode::Char('a') if self.tab != PermTab::Mode => {
                self.cursor = 0;
                self.adding = true;
                self.draft.clear();
                self.feedback = None;
                PermissionsAction::Continue
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.tab {
                PermTab::Mode => {
                    if let Some((mode, _, _)) = MODES.get(self.cursor) {
                        PermissionsAction::SetMode(*mode)
                    } else {
                        PermissionsAction::Continue
                    }
                }
                PermTab::Allow | PermTab::Ask | PermTab::Deny => {
                    if self.cursor == 0 {
                        self.adding = true;
                        self.draft.clear();
                        self.feedback = None;
                    }
                    PermissionsAction::Continue
                }
            },
            KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace
                if self.tab != PermTab::Mode && self.cursor > 0 =>
            {
                let list = self.rules_for_tab(rules);
                if let Some(pat) = list.get(self.cursor - 1) {
                    let pattern = pat.clone();
                    if self.cursor > 1 && self.cursor >= list.len() {
                        self.cursor -= 1;
                    }
                    PermissionsAction::RemoveRule {
                        pattern,
                        local: self.local_scope,
                    }
                } else {
                    PermissionsAction::Continue
                }
            }
            _ => PermissionsAction::Continue,
        }
    }

    fn reset_cursor_for_tab(&mut self, current_mode: ApprovalMode) {
        self.cursor = if self.tab == PermTab::Mode {
            MODES
                .iter()
                .position(|(m, _, _)| *m == current_mode)
                .unwrap_or(1)
        } else {
            0
        };
    }

    pub fn desired_height(&self, rules: &PermissionRules) -> u16 {
        let body_rows = match self.tab {
            PermTab::Mode => MODES.len(),
            PermTab::Allow | PermTab::Ask | PermTab::Deny => {
                let n = self.rules_for_tab(rules).len();
                if n == 0 { 2 } else { 1 + n.min(5) }
            }
        };
        let feedback_rows = usize::from(self.feedback.is_some());
        // 2 borders + tabs + sandbox line + blank + body + blank + feedback + footer
        (2 + 3 + body_rows + 1 + feedback_rows + 1).clamp(9, 15) as u16
    }

    pub fn render_lines(
        &self,
        current_mode: ApprovalMode,
        rules: &PermissionRules,
        inner_w: usize,
    ) -> Vec<Line<'static>> {
        let mut lines = Vec::new();

        // 1. Tab bar + Scope pill
        let tab_specs = [
            (PermTab::Mode, "Mode".to_string()),
            (PermTab::Allow, format!("Allow ({})", rules.allow.len())),
            (PermTab::Ask, format!("Ask ({})", rules.ask.len())),
            (PermTab::Deny, format!("Deny ({})", rules.deny.len())),
        ];
        let mut tab_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        for (idx, (t, label)) in tab_specs.into_iter().enumerate() {
            if idx > 0 {
                tab_spans.push(Span::raw("  "));
            }
            let active = t == self.tab;
            if active {
                tab_spans.push(Span::styled(
                    format!(" {label} "),
                    Style::default()
                        .fg(Color::Black)
                        .bg(theme::accent())
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                tab_spans.push(Span::styled(label, Style::default().fg(theme::muted())));
            }
        }
        let scope_text = if self.local_scope {
            "  |  Scope: Local (.baekji) [s]"
        } else {
            "  |  Scope: Global [s]"
        };
        tab_spans.push(Span::styled(
            scope_text,
            Style::default().fg(if self.local_scope {
                theme::amber()
            } else {
                theme::dim()
            }),
        ));
        lines.push(Line::from(tab_spans));

        // 2. Sandbox + active mode summary
        let sandbox_desc = match self.sandbox_backend {
            SandboxBackend::Bwrap => "bwrap (kernel isolation ON)",
            SandboxBackend::Landlock => "landlock (kernel isolation ON)",
            SandboxBackend::Seatbelt => "seatbelt (kernel isolation ON)",
            SandboxBackend::None => "none (fallback rules only)",
        };
        lines.push(Line::from(vec![
            Span::styled(" Sandbox: ", Style::default().fg(theme::dim())),
            Span::styled(
                sandbox_desc,
                Style::default().fg(if self.sandbox_backend == SandboxBackend::None {
                    theme::amber()
                } else {
                    theme::green()
                }),
            ),
            Span::styled(
                format!("   Mode: {}", current_mode.as_str()),
                Style::default().fg(theme::muted()),
            ),
        ]));
        lines.push(Line::from(""));

        // 3. Body
        match self.tab {
            PermTab::Mode => {
                for (idx, (mode, name, desc)) in MODES.iter().enumerate() {
                    let focused = idx == self.cursor;
                    let active = *mode == current_mode;
                    let pointer = if focused { " ▸ " } else { "   " };
                    let dot = if active { "● " } else { "○ " };
                    let dot_color = if active { theme::green() } else { theme::dim() };
                    let name_style = if focused {
                        Style::default()
                            .fg(theme::text())
                            .bg(theme::sel_bg())
                            .add_modifier(Modifier::BOLD)
                    } else if active {
                        Style::default()
                            .fg(theme::accent())
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme::text())
                    };
                    let desc_budget = inner_w.saturating_sub(18);
                    lines.push(Line::from(vec![
                        Span::styled(
                            pointer,
                            Style::default()
                                .fg(theme::accent())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(dot, Style::default().fg(dot_color)),
                        Span::styled(format!("{name:<10} "), name_style),
                        Span::styled(
                            truncate_to_width(desc, desc_budget),
                            Style::default().fg(theme::muted()),
                        ),
                    ]));
                }
            }
            PermTab::Allow | PermTab::Ask | PermTab::Deny => {
                let kind = self.tab.rule_kind().unwrap_or("allow");
                let list = self.rules_for_tab(rules);

                // Row 0: `+ Add rule` or live pattern input
                let add_focused = self.cursor == 0;
                if self.adding {
                    let prompt = format!(" ▸ Add {kind} pattern: {}▍", self.draft);
                    lines.push(Line::from(Span::styled(
                        truncate_to_width(&prompt, inner_w.saturating_sub(2)),
                        Style::default()
                            .fg(theme::text())
                            .bg(theme::sel_bg())
                            .add_modifier(Modifier::BOLD),
                    )));
                } else {
                    let pointer = if add_focused { " ▸ " } else { "   " };
                    let style = if add_focused {
                        Style::default()
                            .fg(theme::accent())
                            .bg(theme::sel_bg())
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme::accent())
                    };
                    lines.push(Line::from(vec![
                        Span::styled(pointer, style),
                        Span::styled(format!("+ Add {kind} rule... (e.g. git commit *)"), style),
                    ]));
                }

                if list.is_empty() {
                    lines.push(Line::from(Span::styled(
                        format!("     No {kind} rules yet — press Enter or 'a' to add one"),
                        Style::default().fg(theme::dim()),
                    )));
                } else {
                    let max_visible = 5usize;
                    let selected_rule = self.cursor.saturating_sub(1);
                    let start = if selected_rule >= max_visible {
                        selected_rule + 1 - max_visible
                    } else {
                        0
                    };
                    let end = (start + max_visible).min(list.len());
                    let badge_color = match self.tab {
                        PermTab::Allow => theme::green(),
                        PermTab::Ask => theme::amber(),
                        PermTab::Deny => Color::Red,
                        PermTab::Mode => theme::muted(),
                    };
                    for (offset, pat) in list[start..end].iter().enumerate() {
                        let rule_idx = start + offset;
                        let focused = !self.adding && self.cursor == rule_idx + 1;
                        let pointer = if focused { " ▸ " } else { "   " };
                        let pat_style = if focused {
                            Style::default()
                                .fg(theme::text())
                                .bg(theme::sel_bg())
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme::text())
                        };
                        let suffix = if focused { "   [d] delete" } else { "" };
                        lines.push(Line::from(vec![
                            Span::styled(
                                pointer,
                                Style::default()
                                    .fg(theme::accent())
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(format!("[{kind}] "), Style::default().fg(badge_color)),
                            Span::styled(
                                truncate_to_width(pat, inner_w.saturating_sub(24)),
                                pat_style,
                            ),
                            Span::styled(suffix, Style::default().fg(theme::dim())),
                        ]));
                    }
                }
            }
        }

        // 4. Optional feedback + keybind footer
        lines.push(Line::from(""));
        if let Some((msg, ok)) = &self.feedback {
            let color = if *ok { theme::green() } else { Color::Red };
            lines.push(Line::from(Span::styled(
                truncate_to_width(&format!(" {msg}"), inner_w.saturating_sub(2)),
                Style::default().fg(color),
            )));
        }
        let footer = if self.adding {
            " Enter save rule · Esc cancel"
        } else if self.tab == PermTab::Mode {
            " ←/→ Tab switch · ↑/↓ move · Enter apply mode · s scope · Esc close"
        } else {
            " ←/→ Tab switch · ↑/↓ move · Enter/a add · d delete · s scope · Esc close"
        };
        lines.push(Line::from(Span::styled(
            truncate_to_width(footer, inner_w.saturating_sub(1)),
            Style::default().fg(theme::dim()),
        )));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_tabs_changes_mode_adds_and_removes_rules() {
        let mut panel =
            ActivePermissionsPanel::new(ApprovalMode::AutoEdit, false, SandboxBackend::Bwrap);
        let rules = PermissionRules {
            allow: vec!["git commit *".into()],
            ask: vec![],
            deny: vec![],
        };

        // Select Suggest mode (Up from AutoEdit index 1 -> index 0)
        panel.handle_key(
            KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
            ApprovalMode::AutoEdit,
            &rules,
        );
        assert_eq!(
            panel.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                ApprovalMode::AutoEdit,
                &rules,
            ),
            PermissionsAction::SetMode(ApprovalMode::Suggest)
        );

        // Switch to Allow tab, toggle scope to Local, add a rule
        panel.handle_key(
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            ApprovalMode::Suggest,
            &rules,
        );
        assert_eq!(panel.active_tab(), PermTab::Allow);
        panel.handle_key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            ApprovalMode::Suggest,
            &rules,
        );
        assert!(panel.is_local_scope());
        panel.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            ApprovalMode::Suggest,
            &rules,
        );
        assert!(panel.is_adding());
        for c in "npm test *".chars() {
            panel.handle_key(
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                ApprovalMode::Suggest,
                &rules,
            );
        }
        assert_eq!(
            panel.handle_key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                ApprovalMode::Suggest,
                &rules,
            ),
            PermissionsAction::AddRule {
                kind: "allow",
                pattern: "npm test *".into(),
                local: true,
            }
        );

        // Move down to existing rule and press 'd' to remove
        panel.handle_key(
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            ApprovalMode::Suggest,
            &rules,
        );
        assert_eq!(
            panel.handle_key(
                KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
                ApprovalMode::Suggest,
                &rules,
            ),
            PermissionsAction::RemoveRule {
                pattern: "git commit *".into(),
                local: true,
            }
        );
    }
}
