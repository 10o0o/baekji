use crate::tui::render::{
    MarkdownStreamRenderer, format_user_message_lines, indent_assistant_lines,
};
use crate::tui::viewport::theme;
use baekji_protocol::{ContentBlock, Role, SessionEntry, SessionEntryKind};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub path: PathBuf,
    pub short_id: String,
    pub model: String,
    pub created_label: String,
    pub cwd: String,
    pub message_count: usize,
    pub preview: String,
    pub modified: SystemTime,
}

pub fn sessions_root_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("baekji")
        .join("sessions")
}

/// Allocates a fresh timestamp-ordered UUID v7 `.jsonl` path under `sessions_root_dir()`.
pub fn new_session_path(cwd: &Path) -> PathBuf {
    let tag = cwd
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("workspace");
    sessions_root_dir().join(format!("{tag}-{}.jsonl", uuid::Uuid::now_v7().simple()))
}

fn legacy_sessions_root_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("agent-harness")
        .join("sessions")
}

pub fn history_file_path() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("baekji")
        .join("history.txt")
}

/// Discovers recent non-empty `.jsonl` sessions, prioritizing sessions matching `cwd`.
pub fn discover_recent_sessions(dir: &Path, cwd: &Path, limit: usize) -> Vec<SessionSummary> {
    let mut dirs_to_scan = vec![dir.to_path_buf()];
    if dir == sessions_root_dir() {
        let legacy = legacy_sessions_root_dir();
        if legacy.is_dir() && legacy != dir {
            dirs_to_scan.push(legacy);
        }
    }
    let cwd_str = cwd.to_string_lossy().to_string();
    let mut matched = Vec::new();
    let mut others = Vec::new();

    for scan_dir in dirs_to_scan {
        let Ok(rd) = fs::read_dir(&scan_dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if let Some(summary) = inspect_session_file(&path, modified) {
                if summary.cwd == cwd_str {
                    matched.push(summary);
                } else {
                    others.push(summary);
                }
            }
        }
    }

    matched.sort_by_key(|a| std::cmp::Reverse(a.modified));
    others.sort_by_key(|a| std::cmp::Reverse(a.modified));

    let mut out = matched;
    if out.len() < limit {
        out.extend(others.into_iter().take(limit - out.len()));
    } else {
        out.truncate(limit);
    }
    out
}

/// Finds the latest non-empty session for `cwd` (used by `baekji -c` / `--continue`).
pub fn find_latest_session_for_cwd(dir: &Path, cwd: &Path) -> Option<PathBuf> {
    let cwd_str = cwd.to_string_lossy().to_string();
    discover_recent_sessions(dir, cwd, 12)
        .into_iter()
        .find(|s| s.cwd == cwd_str)
        .map(|s| s.path)
}

fn inspect_session_file(path: &Path, modified: SystemTime) -> Option<SessionSummary> {
    let raw = fs::read_to_string(path).ok()?;
    let mut short_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session")
        .to_string();
    let mut created_label = String::new();
    let mut cwd = String::new();
    let mut model = String::new();
    let mut message_count = 0usize;
    let mut preview = String::new();

    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<SessionEntry>(s) else {
            continue;
        };
        match entry.kind {
            SessionEntryKind::Header(h) => {
                short_id = h.session_id.chars().take(8).collect();
                cwd = h.cwd;
                if !h.model.trim().is_empty() {
                    model = h.model.trim().to_string();
                }
                created_label = h
                    .created_at
                    .get(..16)
                    .unwrap_or(&h.created_at)
                    .replace('T', " ");
            }
            SessionEntryKind::ModelChange { model: m } => {
                if !m.trim().is_empty() {
                    model = m.trim().to_string();
                }
            }
            SessionEntryKind::Message { message } => {
                if matches!(message.role, Role::User | Role::Assistant) {
                    message_count += 1;
                }
                if preview.is_empty() && message.role == Role::User {
                    let first = message
                        .plain_text()
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let mut chars = first.chars();
                    let cut: String = chars.by_ref().take(52).collect();
                    preview = if chars.next().is_some() {
                        format!("{cut}…")
                    } else {
                        cut
                    };
                }
            }
            _ => {}
        }
    }

    if message_count == 0 {
        return None;
    }
    if preview.is_empty() {
        preview = "(no user text)".to_string();
    }
    Some(SessionSummary {
        path: path.to_path_buf(),
        short_id,
        model,
        created_label,
        cwd,
        message_count,
        preview,
        modified,
    })
}

/// Renders the full active branch timeline (pre- and post-compaction messages, compaction
/// dividers, and compact 1-line tool cards) without truncating user prompts or dropping history.
pub fn render_restored_session(
    entries: &[&SessionEntry],
    max_width: Option<usize>,
) -> Vec<Line<'static>> {
    let mut tool_errors: HashMap<&str, bool> = HashMap::new();
    for entry in entries {
        if let SessionEntryKind::Message { message } = &entry.kind
            && message.role == Role::ToolResult
            && let Some(tr) = &message.tool_result
        {
            tool_errors.insert(tr.tool_call_id.as_str(), tr.is_error);
        }
    }

    let mut out = Vec::new();
    let mut md = MarkdownStreamRenderer::default();
    if let Some(w) = max_width {
        md.set_max_width(w);
    }

    for entry in entries {
        match &entry.kind {
            SessionEntryKind::Compaction { dropped_count, .. } => {
                out.push(Line::from(""));
                out.push(Line::from(Span::styled(
                    format!("  ── compacted {dropped_count} earlier messages ──"),
                    Style::default().fg(theme::dim()),
                )));
                out.push(Line::from(""));
            }
            SessionEntryKind::Message { message } => match message.role {
                Role::User => {
                    let raw = message.plain_text();
                    let (clean_prompt, mut attachments) = split_user_prompt_and_attachments(&raw);
                    let img_count = message
                        .content
                        .iter()
                        .filter(|b| matches!(b, ContentBlock::Image { .. }))
                        .count();
                    for i in 0..img_count {
                        attachments.push(format!("image #{}", i + 1));
                    }
                    if !clean_prompt.is_empty() {
                        out.extend(format_user_message_lines(&clean_prompt));
                    } else if !attachments.is_empty() {
                        out.extend(format_user_message_lines("(attachment)"));
                    }
                    for att in attachments {
                        out.push(Line::from(Span::styled(
                            format!("  [attached: {att}]"),
                            Style::default().fg(theme::dim()),
                        )));
                    }
                }
                Role::Assistant => {
                    let mut text_buf = String::new();
                    let mut tool_lines: Vec<Line<'static>> = Vec::new();
                    for block in &message.content {
                        match block {
                            ContentBlock::Text { text } if !text.is_empty() => {
                                if !text_buf.is_empty() {
                                    text_buf.push('\n');
                                }
                                text_buf.push_str(text);
                            }
                            ContentBlock::ToolCall {
                                id,
                                name,
                                arguments,
                                raw_input,
                                ..
                            } => {
                                let is_err = tool_errors.get(id.as_str()).copied().unwrap_or(false);
                                tool_lines.push(format_restored_tool_line(
                                    name,
                                    arguments,
                                    raw_input.as_deref(),
                                    is_err,
                                ));
                            }
                            _ => {}
                        }
                    }
                    if !text_buf.trim().is_empty() {
                        md.reset();
                        let mut started = false;
                        out.extend(indent_assistant_lines(
                            md.push_delta(&text_buf),
                            &mut started,
                        ));
                        out.extend(indent_assistant_lines(md.flush(), &mut started));
                    }
                    out.extend(tool_lines);
                }
                Role::ToolResult | Role::Custom | Role::System => {}
            },
            SessionEntryKind::Header(_)
            | SessionEntryKind::Label { .. }
            | SessionEntryKind::ModelChange { .. } => {}
        }
    }
    out
}

/// Strips auto-injected `<attached_file path="...">...</attached_file>` blocks into compact
/// labels while keeping the user's full written prompt intact.
fn split_user_prompt_and_attachments(raw: &str) -> (String, Vec<String>) {
    let mut clean = String::with_capacity(raw.len());
    let mut attachments = Vec::new();
    let mut rest = raw;

    while let Some(start) = rest.find("<attached_file ") {
        clean.push_str(&rest[..start]);
        let after_start = &rest[start..];
        let Some(open_end) = after_start.find('>') else {
            clean.push_str(after_start);
            rest = "";
            break;
        };
        let open_tag = &after_start[..open_end];
        let path = extract_xml_attr(open_tag, "path").unwrap_or("file");
        let label = match extract_xml_attr(open_tag, "lines") {
            Some(lines) => format!("{path}:{lines}"),
            None => path.to_string(),
        };
        attachments.push(label);

        let body_start = open_end + 1;
        if let Some(close_rel) = after_start[body_start..].find("</attached_file>") {
            rest = &after_start[body_start + close_rel + "</attached_file>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    clean.push_str(rest);
    (clean.trim().to_string(), attachments)
}

fn extract_xml_attr<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let pos = tag.find(&needle)?;
    let val_start = pos + needle.len();
    let end = tag[val_start..].find('"')?;
    Some(&tag[val_start..val_start + end])
}

fn format_restored_tool_line(
    name: &str,
    arguments: &Value,
    raw_input: Option<&str>,
    is_err: bool,
) -> Line<'static> {
    let (glyph, glyph_color) = if is_err {
        ("✗", theme::red())
    } else {
        ("✓", theme::green())
    };
    let summary = summarize_tool_args(name, arguments, raw_input);
    let mut spans = vec![
        Span::styled(
            format!("  {glyph} "),
            Style::default()
                .fg(glyph_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            name.to_string(),
            Style::default()
                .fg(theme::accent())
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !summary.is_empty() {
        spans.push(Span::styled(
            format!(" {summary}"),
            Style::default().fg(theme::muted()),
        ));
    }
    Line::from(spans)
}

fn summarize_tool_args(name: &str, args: &Value, raw_input: Option<&str>) -> String {
    let raw = match name {
        "bash" => args.get("command").and_then(Value::as_str),
        "read" => args.get("path").and_then(Value::as_str),
        "apply_patch" => {
            let patch = args
                .get("patch")
                .and_then(Value::as_str)
                .or(raw_input)
                .unwrap_or("");
            for line in patch.lines() {
                for prefix in ["*** Update File: ", "*** Add File: ", "*** Delete File: "] {
                    if let Some(p) = line.strip_prefix(prefix) {
                        return truncate_inline(p.trim(), 72);
                    }
                }
            }
            None
        }
        _ => args
            .get("path")
            .or_else(|| args.get("pattern"))
            .or_else(|| args.get("query"))
            .or_else(|| args.get("command"))
            .and_then(Value::as_str)
            .or_else(|| {
                args.as_object()
                    .and_then(|obj| obj.values().find_map(Value::as_str))
            }),
    };
    raw.map(|s| truncate_inline(s, 72)).unwrap_or_default()
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
    let single: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::{Message, SessionTree};

    #[test]
    fn discovers_non_empty_sessions_and_finds_latest_for_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd_a = Path::new("/tmp/project-a");
        let cwd_b = Path::new("/tmp/project-b");

        // Empty session should be ignored
        let _empty =
            SessionTree::create(tmp.path().join("s0.jsonl"), "/tmp/project-a", "m").unwrap();

        let mut s1 =
            SessionTree::create(tmp.path().join("s1.jsonl"), "/tmp/project-a", "m").unwrap();
        s1.append_message(Message::user("fix login bug")).unwrap();

        let mut s2 =
            SessionTree::create(tmp.path().join("s2.jsonl"), "/tmp/project-b", "m").unwrap();
        s2.append_message(Message::user("other project")).unwrap();

        let list = discover_recent_sessions(tmp.path(), cwd_a, 10);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].preview, "fix login bug");
        assert_eq!(
            find_latest_session_for_cwd(tmp.path(), cwd_a).unwrap(),
            tmp.path().join("s1.jsonl")
        );
        assert_eq!(
            find_latest_session_for_cwd(tmp.path(), cwd_b).unwrap(),
            tmp.path().join("s2.jsonl")
        );
    }

    #[test]
    fn render_restored_session_preserves_full_history_tool_cards_attachments_and_compaction() {
        use baekji_protocol::ToolResultData;
        use serde_json::json;

        let tmp = tempfile::tempdir().unwrap();
        let mut tree = SessionTree::create(
            tmp.path().join("long.jsonl"),
            "/tmp/proj",
            "openai/gpt-6.2-sol",
        )
        .unwrap();

        // 15 user/assistant pairs (30 messages > old 24 cap) before compaction
        for i in 0..15 {
            tree.append_message(Message::user(format!("early prompt {i}")))
                .unwrap();
            tree.append_message(Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: format!("early answer {i}"),
                }],
                tool_result: None,
                custom_type: None,
                usage: None,
                stop_reason: None,
                response_id: None,
                timestamp_ms: 0,
            })
            .unwrap();
        }
        tree.append_compaction("summary".into(), 26).unwrap();

        // Multi-line user prompt (>6 lines) with auto-attached file block
        let long_prompt = (1..=10)
            .map(|n| format!("user line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let with_att = format!(
            "{long_prompt}\n\n<attached_file path=\"src/main.rs\" lines=\"1-5\">\nfn main() {{}}\n</attached_file>"
        );
        tree.append_message(Message::user(with_att)).unwrap();

        // Assistant turn with ok tool call + failed tool call
        tree.append_message(Message {
            role: Role::Assistant,
            content: vec![
                ContentBlock::ToolCall {
                    id: "tc_ok".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/main.rs" }),
                    raw_input: None,
                    is_custom_grammar: false,
                },
                ContentBlock::ToolCall {
                    id: "tc_err".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "cargo test --quiet" }),
                    raw_input: None,
                    is_custom_grammar: false,
                },
            ],
            tool_result: None,
            custom_type: None,
            usage: None,
            stop_reason: None,
            response_id: None,
            timestamp_ms: 0,
        })
        .unwrap();
        tree.append_message(Message::tool_result(ToolResultData {
            tool_call_id: "tc_ok".into(),
            tool_name: "read".into(),
            content: "huge raw stdout that should not bloat restored transcript".into(),
            is_error: false,
            is_custom_grammar: false,
            details: None,
        }))
        .unwrap();
        tree.append_message(Message::tool_result(ToolResultData {
            tool_call_id: "tc_err".into(),
            tool_name: "bash".into(),
            content: "exit code 1".into(),
            is_error: true,
            is_custom_grammar: false,
            details: None,
        }))
        .unwrap();

        let entries = tree.active_branch_entries();
        let rendered = render_restored_session(&entries, Some(80));
        let full_text: String = rendered
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");

        // Pre-compaction turn 0 is NOT truncated by old 24-message cap
        assert!(full_text.contains("early prompt 0"));
        assert!(full_text.contains("early answer 0"));
        // Compaction divider rendered cleanly
        assert!(full_text.contains("compacted 26 earlier messages"));
        // All 10 lines of user prompt preserved (no 6-line cut) & attachment folded into badge
        assert!(full_text.contains("user line 10"));
        assert!(full_text.contains("[attached: src/main.rs:1-5]"));
        assert!(!full_text.contains("fn main() {}"));
        // Compact 1-line tool cards with ok/err markers, without raw stdout dump
        assert!(full_text.contains("✓ read src/main.rs"));
        assert!(full_text.contains("✗ bash cargo test --quiet"));
        assert!(!full_text.contains("huge raw stdout"));
    }
}
