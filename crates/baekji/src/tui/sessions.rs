use crate::tui::render::{
    MarkdownStreamRenderer, format_user_message_lines, indent_assistant_lines,
};
use baekji_protocol::{Message, Role, SessionEntry, SessionEntryKind};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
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

/// Renders restored session messages into styled transcript lines (capped to recent turns).
pub fn render_restored_messages(messages: &[Message]) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut md = MarkdownStreamRenderer::default();
    let recent: Vec<&Message> = messages
        .iter()
        .filter(|m| matches!(m.role, Role::User | Role::Assistant))
        .collect();
    let skipped = recent.len().saturating_sub(24);
    if skipped > 0 {
        out.push(Line::from(Span::styled(
            format!("  … ({skipped} earlier messages restored in context)"),
            Style::default().fg(Color::DarkGray),
        )));
    }
    for msg in recent.into_iter().skip(skipped) {
        let text = msg.plain_text();
        if text.trim().is_empty() {
            continue;
        }
        match msg.role {
            Role::User => {
                let preview_block: String = text.lines().take(6).collect::<Vec<_>>().join("\n");
                out.extend(format_user_message_lines(&preview_block));
            }
            Role::Assistant => {
                md.reset();
                let mut started = false;
                out.extend(indent_assistant_lines(md.push_delta(&text), &mut started));
                out.extend(indent_assistant_lines(md.flush(), &mut started));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use baekji_protocol::SessionTree;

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
}
