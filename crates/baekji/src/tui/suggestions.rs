/// Zero-token interactive suggestion extractor for agent turns:
/// parses numbered/lettered options or confirmation prompts from the assistant's
/// final response so users can pick a reply with `↑/↓ + Enter` (or `Tab` to edit),
/// with `+0` prompt tokens and zero impact on headless/benchmark runs.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionOption {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub reply_text: String,
}

#[derive(Debug, Clone)]
pub struct SuggestionPicker {
    pub title: String,
    pub options: Vec<SuggestionOption>,
    pub selected: usize,
}

impl SuggestionPicker {
    pub fn select_next(&mut self) {
        if !self.options.is_empty() {
            self.selected = (self.selected + 1) % self.options.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.options.is_empty() {
            self.selected = if self.selected == 0 {
                self.options.len() - 1
            } else {
                self.selected - 1
            };
        }
    }

    pub fn selected_option(&self) -> Option<&SuggestionOption> {
        self.options.get(self.selected)
    }
}

/// Inspects the assistant's final message and returns a `SuggestionPicker` only when
/// the assistant clearly invites the user to choose among options or confirm an action.
pub fn extract_suggestions(final_text: &str) -> Option<SuggestionPicker> {
    let trimmed = final_text.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Require an explicit question / invitation cue to avoid annoying false positives on plain lists.
    if !has_question_or_prompt_cue(trimmed) {
        return None;
    }

    // 1. Prefer structured options (e.g. `A안: ...`, `1안: ...`, `1. ...`, `Option A: ...`)
    let options = parse_structured_options(trimmed);
    if (2..=6).contains(&options.len()) {
        return Some(SuggestionPicker {
            title: "Suggested Replies".into(),
            options,
            selected: 0,
        });
    }

    // 2. Fallback: explicit confirmation question in the final lines -> quick Yes / No replies
    if let Some(confirm_opts) = parse_confirmation_options(trimmed) {
        return Some(SuggestionPicker {
            title: "Quick Confirm".into(),
            options: confirm_opts,
            selected: 0,
        });
    }

    None
}

fn has_question_or_prompt_cue(text: &str) -> bool {
    let tail: String = text
        .lines()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    let lower = tail.to_ascii_lowercase();
    tail.contains('?')
        || tail.contains('？')
        || tail.contains("할까요")
        || tail.contains("드릴까요")
        || tail.contains("어느 쪽")
        || tail.contains("어떤 걸")
        || tail.contains("골라")
        || tail.contains("선택해")
        || tail.contains("말씀해")
        || tail.contains("알려주")
        || lower.contains("which option")
        || lower.contains("would you like")
        || lower.contains("should i")
        || lower.contains("let me know which")
}

fn parse_structured_options(text: &str) -> Vec<SuggestionOption> {
    let mut in_code = false;
    let mut found: Vec<SuggestionOption> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();

    // Scan from the last ~30 lines so we capture the decision section rather than an earlier overview.
    let start = lines.len().saturating_sub(32);
    for raw in &lines[start..] {
        let t = raw.trim();
        if t.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code || t.is_empty() {
            continue;
        }
        if let Some(opt) = parse_option_line(t) {
            // Avoid duplicating identical keys in the same block (keep latest decision block).
            if found.iter().any(|existing| existing.key == opt.key) {
                found.clear();
            }
            found.push(opt);
        }
    }

    // Filter out accidental 1-word fragments
    found.retain(|o| !o.label.trim().is_empty());
    found
}

fn parse_option_line(line: &str) -> Option<SuggestionOption> {
    let stripped = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .or_else(|| line.strip_prefix("• "))
        .unwrap_or(line)
        .trim();

    let clean = strip_leading_bold(stripped);

    // Pattern 1: Korean `1안`, `2안`, `A안`, `B안`, `방안 1`, `옵션 1`
    for prefix_pat in [
        "1안", "2안", "3안", "4안", "5안", "A안", "B안", "C안", "D안", "방안 1", "방안 2",
        "방안 3", "옵션 1", "옵션 2", "옵션 3",
    ] {
        if let Some(rest) = clean.strip_prefix(prefix_pat) {
            let trimmed_rest = rest
                .trim_start_matches("**")
                .trim_start_matches([':', ')', '.', '-', '—', ' '])
                .trim();
            if !trimmed_rest.is_empty() {
                let (label, detail) = split_label_detail(prefix_pat, trimmed_rest);
                return Some(SuggestionOption {
                    key: prefix_pat.to_string(),
                    label,
                    detail,
                    reply_text: format!("{prefix_pat}으로 진행해줘"),
                });
            }
        }
    }

    // Pattern 2: English `Option A:`, `Option 1:`, `Approach 1:`
    for word in ["Option ", "Approach ", "Choice "] {
        if let Some(after) = clean.strip_prefix(word)
            && let Some((id_raw, rest)) = after.split_once([':', ')', '-', '—'])
        {
            let id = id_raw.trim().trim_matches('*');
            if !id.is_empty() && id.len() <= 3 {
                let key = format!("{}{id}", word.trim());
                let body = rest.trim().trim_start_matches("**").trim();
                if !body.is_empty() {
                    let (label, detail) = split_label_detail(&key, body);
                    return Some(SuggestionOption {
                        key: key.clone(),
                        label,
                        detail,
                        reply_text: format!("Go with {key}"),
                    });
                }
            }
        }
    }

    // Pattern 3: Numbered choices `1. ...` or `1) ...` (only 1..=6)
    let bytes = clean.as_bytes();
    if bytes.len() >= 3
        && (b'1'..=b'6').contains(&bytes[0])
        && (bytes[1] == b'.' || bytes[1] == b')')
        && bytes[2] == b' '
    {
        let num = (bytes[0] as char).to_string();
        let body = clean[3..].trim();
        if !body.is_empty() {
            let (label, detail) = split_label_detail(&format!("{num}."), body);
            let is_korean = body.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
            let reply_text = if is_korean {
                format!("{num}번으로 진행해줘")
            } else {
                format!("Option {num}")
            };
            return Some(SuggestionOption {
                key: num,
                label,
                detail,
                reply_text,
            });
        }
    }

    None
}

fn strip_leading_bold(s: &str) -> &str {
    s.strip_prefix("**").unwrap_or(s)
}

fn split_label_detail(key: &str, body: &str) -> (String, String) {
    let clean_body = body.replace("**", "").replace('`', "");
    if let Some((head, tail)) = clean_body.split_once(": ") {
        (format!("{key} {}", head.trim()), tail.trim().to_string())
    } else if let Some((head, tail)) = clean_body.split_once(" — ") {
        (format!("{key} {}", head.trim()), tail.trim().to_string())
    } else if let Some((head, tail)) = clean_body.split_once(" - ") {
        (format!("{key} {}", head.trim()), tail.trim().to_string())
    } else {
        (key.to_string(), clean_body.trim().to_string())
    }
}

fn parse_confirmation_options(text: &str) -> Option<Vec<SuggestionOption>> {
    let last_lines: String = text
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" ");

    let ko_confirm = last_lines.contains("진행할까요")
        || last_lines.contains("적용할까요")
        || last_lines.contains("커밋해")
        || last_lines.contains("수정할까요")
        || last_lines.contains("붙여볼까요")
        || last_lines.contains("해 드릴까요");
    if ko_confirm {
        return Some(vec![
            SuggestionOption {
                key: "yes".into(),
                label: "진행해줘".into(),
                detail: "제안한 대로 바로 적용".into(),
                reply_text: "응, 진행해줘".into(),
            },
            SuggestionOption {
                key: "no".into(),
                label: "잠깐, 수정할게".into(),
                detail: "취소하고 다른 조건 지정".into(),
                reply_text: "아니, 잠깐 다른 방향으로 수정할게".into(),
            },
        ]);
    }

    let lower = last_lines.to_ascii_lowercase();
    let en_confirm = lower.contains("should i proceed")
        || lower.contains("would you like me to")
        || lower.contains("shall i apply")
        || lower.contains("want me to commit");
    if en_confirm {
        return Some(vec![
            SuggestionOption {
                key: "yes".into(),
                label: "Yes, proceed".into(),
                detail: "Apply the proposed change".into(),
                reply_text: "Yes, go ahead.".into(),
            },
            SuggestionOption {
                key: "no".into(),
                label: "No, adjust plan".into(),
                detail: "Hold off and refine".into(),
                reply_text: "No, let's adjust the approach first.".into(),
            },
        ]);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_korean_numbered_proposals_only_when_question_present() {
        let proposal = "어느 조합으로 적용할까요?\n\
            - **1안 (추천):** 대화 가독성 R1–R5 + 제로-토큰 제안창\n\
            - **2안:** 대화 가독성 + ask_user 도구 포함\n\
            - **3안:** 대화 가독성만 먼저 적용";
        let picker = extract_suggestions(proposal).unwrap();
        assert_eq!(picker.options.len(), 3);
        assert_eq!(picker.options[0].key, "1안");
        assert_eq!(picker.options[0].reply_text, "1안으로 진행해줘");

        // Plain informational list without question cue should NOT trigger picker
        let info_only = "완료된 항목:\n1. 파일 A 수정\n2. 테스트 통과";
        assert!(extract_suggestions(info_only).is_none());
    }

    #[test]
    fn extracts_quick_confirm_for_yes_no_prompt() {
        let msg = "모든 테스트를 통과했습니다. 이번 변경분을 바로 커밋해 드릴까요?";
        let picker = extract_suggestions(msg).unwrap();
        assert_eq!(picker.options.len(), 2);
        assert_eq!(picker.options[0].key, "yes");
    }
}
