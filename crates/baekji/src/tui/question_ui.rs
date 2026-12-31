use crate::tui::viewport::{theme, truncate_to_width};
use baekji_core::{UserQuestion, UserQuestionAnswer, UserQuestionRequest};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use std::collections::BTreeSet;

pub enum QuestionAction {
    Continue,
    Submitted(Vec<UserQuestionAnswer>),
    Cancelled,
}

pub struct ActiveQuestionPrompt {
    req: Option<UserQuestionRequest>,
    questions: Vec<UserQuestion>,
    step: usize,
    cursor: usize,
    checked: Vec<BTreeSet<usize>>,
    custom_texts: Vec<String>,
    editing_other: bool,
    answers: Vec<Option<UserQuestionAnswer>>,
}

impl ActiveQuestionPrompt {
    pub fn new(req: UserQuestionRequest) -> Self {
        let n = req.questions.len();
        let questions = req.questions.clone();
        Self {
            req: Some(req),
            questions,
            step: 0,
            cursor: 0,
            checked: vec![BTreeSet::new(); n],
            custom_texts: vec![String::new(); n],
            editing_other: false,
            answers: vec![None; n],
        }
    }

    pub fn current_question(&self) -> &UserQuestion {
        &self.questions[self.step]
    }

    #[cfg(test)]
    pub fn current_step(&self) -> usize {
        self.step
    }

    #[cfg(test)]
    pub fn is_editing_other(&self) -> bool {
        self.editing_other
    }

    fn other_idx(&self) -> usize {
        self.current_question().options.len()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> QuestionAction {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.finish(None);
            return QuestionAction::Cancelled;
        }

        if self.editing_other {
            return match key.code {
                KeyCode::Esc => {
                    self.editing_other = false;
                    QuestionAction::Continue
                }
                KeyCode::Enter => {
                    self.editing_other = false;
                    self.confirm_current_step()
                }
                KeyCode::Backspace => {
                    self.custom_texts[self.step].pop();
                    QuestionAction::Continue
                }
                KeyCode::Up => {
                    self.editing_other = false;
                    if self.cursor > 0 {
                        self.cursor -= 1;
                    }
                    QuestionAction::Continue
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    self.custom_texts[self.step].push(c);
                    QuestionAction::Continue
                }
                _ => QuestionAction::Continue,
            };
        }

        let max_idx = self.other_idx();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.cursor = if self.cursor == 0 {
                    max_idx
                } else {
                    self.cursor - 1
                };
                QuestionAction::Continue
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.cursor = (self.cursor + 1) % (max_idx + 1);
                QuestionAction::Continue
            }
            KeyCode::Char(' ') => {
                if self.cursor == max_idx {
                    self.editing_other = true;
                } else if self.current_question().multi_select {
                    let set = &mut self.checked[self.step];
                    if !set.remove(&self.cursor) {
                        set.insert(self.cursor);
                    }
                }
                QuestionAction::Continue
            }
            KeyCode::Left | KeyCode::BackTab => {
                if self.step > 0 {
                    self.step -= 1;
                    self.cursor = 0;
                    self.editing_other = false;
                }
                QuestionAction::Continue
            }
            KeyCode::Esc => {
                self.finish(None);
                QuestionAction::Cancelled
            }
            KeyCode::Enter => {
                if self.cursor == max_idx && self.custom_texts[self.step].trim().is_empty() {
                    self.editing_other = true;
                    return QuestionAction::Continue;
                }
                self.confirm_current_step()
            }
            KeyCode::Char(c)
                if self.cursor == max_idx
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.editing_other = true;
                self.custom_texts[self.step].push(c);
                QuestionAction::Continue
            }
            _ => QuestionAction::Continue,
        }
    }

    pub fn insert_paste(&mut self, text: &str) {
        if self.cursor == self.other_idx() {
            self.editing_other = true;
            let clean = text.replace(['\r', '\n'], " ");
            self.custom_texts[self.step].push_str(&clean);
        }
    }

    fn confirm_current_step(&mut self) -> QuestionAction {
        let q = self.current_question().clone();
        let other_idx = q.options.len();
        let custom = self.custom_texts[self.step].trim().to_string();

        let (selected, custom_text) = if q.multi_select {
            let mut sel: Vec<String> = self.checked[self.step]
                .iter()
                .filter_map(|&idx| q.options.get(idx).map(|o| o.label.clone()))
                .collect();
            let custom_opt = if !custom.is_empty() {
                Some(custom)
            } else {
                None
            };
            if sel.is_empty() && custom_opt.is_none() && self.cursor < other_idx {
                sel.push(q.options[self.cursor].label.clone());
            }
            (sel, custom_opt)
        } else if self.cursor == other_idx {
            (Vec::new(), Some(custom))
        } else {
            (vec![q.options[self.cursor].label.clone()], None)
        };

        self.answers[self.step] = Some(UserQuestionAnswer {
            question: q.question,
            selected,
            custom_text,
        });

        if self.step + 1 < self.questions.len() {
            self.step += 1;
            self.cursor = 0;
            self.editing_other = false;
            QuestionAction::Continue
        } else {
            let final_answers: Vec<UserQuestionAnswer> =
                self.answers.iter().filter_map(|a| a.clone()).collect();
            self.finish(Some(final_answers.clone()));
            QuestionAction::Submitted(final_answers)
        }
    }

    fn finish(&mut self, answers: Option<Vec<UserQuestionAnswer>>) {
        if let Some(req) = self.req.take() {
            let _ = req.respond.send(answers);
        }
    }

    /// Computes exact rendered card height (including borders).
    pub fn desired_height(&self) -> u16 {
        // border(2) + question(1) + blank(1) + options(N) + other(1) + blank(1) + hint(1)
        let rows = 2 + 1 + 1 + self.current_question().options.len() + 1 + 1 + 1;
        (rows as u16).clamp(7, 15)
    }

    pub fn title(&self) -> String {
        let q = self.current_question();
        let step_tag = if self.questions.len() > 1 {
            format!(" {}/{} ", self.step + 1, self.questions.len())
        } else {
            String::new()
        };
        match &q.header {
            Some(h) => format!(" Question{step_tag}· {h} "),
            None => format!(" Question{step_tag}"),
        }
    }

    pub fn render_lines(&self, inner_w: usize) -> Vec<Line<'static>> {
        let q = self.current_question();
        let other_idx = q.options.len();
        let mut lines = vec![
            Line::from(vec![
                Span::styled("  ", Style::default()),
                Span::styled(
                    truncate_to_width(&q.question, inner_w),
                    Style::default()
                        .fg(theme::text())
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(""),
        ];

        for (i, opt) in q.options.iter().enumerate() {
            let focused = i == self.cursor;
            let prefix = if q.multi_select {
                let mark = if self.checked[self.step].contains(&i) {
                    "[x]"
                } else {
                    "[ ]"
                };
                if focused {
                    format!(" ▸ {mark} ")
                } else {
                    format!("   {mark} ")
                }
            } else if focused {
                " ▸ ".to_string()
            } else {
                "   ".to_string()
            };

            let lbl_style = if focused {
                Style::default()
                    .fg(theme::accent())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::text())
            };
            let mut spans = vec![
                Span::styled(prefix, lbl_style),
                Span::styled(opt.label.clone(), lbl_style),
            ];
            if let Some(desc) = &opt.description {
                let used = opt.label.chars().count() + 10;
                let rem = inner_w.saturating_sub(used);
                if rem > 6 {
                    spans.push(Span::styled(" — ", Style::default().fg(theme::dim())));
                    spans.push(Span::styled(
                        truncate_to_width(desc, rem),
                        Style::default().fg(theme::muted()),
                    ));
                }
            }
            lines.push(Line::from(spans));
        }

        // Built-in `Other` free-text row
        let on_other = self.cursor == other_idx;
        let other_prefix = if on_other { " ▸ " } else { "   " };
        let other_style = if on_other {
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::muted())
        };
        let typed = &self.custom_texts[self.step];
        let other_val = if self.editing_other {
            format!("Other: {typed}▏")
        } else if !typed.is_empty() {
            format!("Other: {typed}")
        } else {
            "Other (type custom answer)".to_string()
        };
        lines.push(Line::from(vec![
            Span::styled(other_prefix, other_style),
            Span::styled(
                truncate_to_width(&other_val, inner_w.saturating_sub(4)),
                other_style,
            ),
        ]));

        lines.push(Line::from(""));
        let hint = if self.editing_other {
            "  Enter confirm · Esc stop typing"
        } else if q.multi_select {
            "  ↑/↓ move · Space toggle · Enter confirm · Esc cancel"
        } else if self.questions.len() > 1 {
            "  ↑/↓ move · Enter select · ← prev · Esc cancel"
        } else {
            "  ↑/↓ move · Enter select · Esc cancel"
        };
        lines.push(Line::from(Span::styled(
            hint,
            Style::default().fg(theme::dim()),
        )));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_core::UserQuestionOption;
    use tokio::sync::oneshot;

    #[test]
    fn supports_multi_select_and_custom_other_input() {
        let (tx, mut rx) = oneshot::channel();
        let req = UserQuestionRequest {
            questions: vec![
                UserQuestion {
                    header: Some("Mode".into()),
                    question: "Pick features".into(),
                    multi_select: true,
                    options: vec![
                        UserQuestionOption {
                            label: "A".into(),
                            description: Some("First".into()),
                        },
                        UserQuestionOption {
                            label: "B".into(),
                            description: None,
                        },
                    ],
                },
                UserQuestion {
                    header: None,
                    question: "Custom note?".into(),
                    multi_select: false,
                    options: vec![UserQuestionOption {
                        label: "Default".into(),
                        description: None,
                    }],
                },
            ],
            respond: tx,
        };

        let mut prompt = ActiveQuestionPrompt::new(req);
        // Toggle option A and B on Q1
        prompt.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        prompt.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        prompt.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(matches!(
            prompt.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            QuestionAction::Continue
        ));
        assert_eq!(prompt.current_step(), 1);

        // Move to Other on Q2, type "custom", press Enter
        prompt.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        for c in "hi".chars() {
            prompt.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert!(prompt.is_editing_other());
        let act = prompt.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(act, QuestionAction::Submitted(_)));

        let ans = rx.try_recv().unwrap().unwrap();
        assert_eq!(ans.len(), 2);
        assert_eq!(ans[0].selected, vec!["A".to_string(), "B".to_string()]);
        assert_eq!(ans[1].custom_text.as_deref(), Some("hi"));
    }
}
