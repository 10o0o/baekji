use crate::messages::Message;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionHeader {
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEntryKind {
    Header(SessionHeader),
    Message {
        message: Message,
    },
    Compaction {
        summary: String,
        dropped_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        preserved_users: Vec<Message>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        kept_messages: Vec<Message>,
    },
    Label {
        name: String,
    },
    ModelChange {
        model: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEntry {
    pub id: String,
    pub parent_id: Option<String>,
    pub timestamp_ms: i64,
    #[serde(flatten)]
    pub kind: SessionEntryKind,
}

#[derive(Debug, Clone)]
pub struct SessionTree {
    path: PathBuf,
    entries: Vec<SessionEntry>,
    index: HashMap<String, usize>,
    leaf_id: Option<String>,
}

impl SessionTree {
    pub fn create(path: impl AsRef<Path>, cwd: &str, model: &str) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let session_id = Uuid::now_v7().to_string();
        let header = SessionHeader {
            session_id,
            cwd: cwd.to_string(),
            model: model.to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        let mut tree = Self {
            path,
            entries: Vec::new(),
            index: HashMap::new(),
            leaf_id: None,
        };
        tree.append(SessionEntryKind::Header(header))?;
        Ok(tree)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read session {}", path.display()))?;
        let mut entries = Vec::new();
        let mut index = HashMap::new();
        let mut leaf_id = None;
        for (i, line) in raw.lines().enumerate() {
            let s = line.trim();
            if s.is_empty() {
                continue;
            }
            let entry: SessionEntry = serde_json::from_str(s)
                .with_context(|| format!("corrupt session jsonl at line {}", i + 1))?;
            leaf_id = Some(entry.id.clone());
            index.insert(entry.id.clone(), entries.len());
            entries.push(entry);
        }
        Ok(Self {
            path,
            entries,
            index,
            leaf_id,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn leaf_id(&self) -> Option<&str> {
        self.leaf_id.as_deref()
    }

    pub fn session_id(&self) -> String {
        for e in &self.entries {
            if let SessionEntryKind::Header(h) = &e.kind {
                return h.session_id.clone();
            }
        }
        "session-unknown".to_string()
    }

    pub fn entries(&self) -> &[SessionEntry] {
        &self.entries
    }

    pub fn append(&mut self, kind: SessionEntryKind) -> Result<String> {
        let id = Uuid::now_v7().to_string();
        let entry = SessionEntry {
            id: id.clone(),
            parent_id: self.leaf_id.clone(),
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
            kind,
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("failed to append session {}", self.path.display()))?;
        let serialized = serde_json::to_string(&entry)?;
        writeln!(file, "{serialized}")?;
        self.index.insert(id.clone(), self.entries.len());
        self.entries.push(entry);
        self.leaf_id = Some(id.clone());
        Ok(id)
    }

    pub fn append_message(&mut self, message: Message) -> Result<String> {
        self.append(SessionEntryKind::Message { message })
    }

    /// Appends a `ModelChange` entry when `model` differs from the active branch's current model.
    pub fn append_model_change(&mut self, model: impl Into<String>) -> Result<Option<String>> {
        let model = model.into();
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if self.active_model_spec().as_deref() == Some(trimmed) {
            return Ok(None);
        }
        let id = self.append(SessionEntryKind::ModelChange {
            model: trimmed.to_string(),
        })?;
        Ok(Some(id))
    }

    /// Returns the most recent model spec (`<provider>/<model_id>[#<thinking>]`) on the active
    /// branch: latest `ModelChange` walking back from `leaf_id`, falling back to `Header.model`.
    pub fn active_model_spec(&self) -> Option<String> {
        let mut cursor = self.leaf_id.as_deref();
        while let Some(id) = cursor {
            let Some(&idx) = self.index.get(id) else {
                break;
            };
            let entry = &self.entries[idx];
            match &entry.kind {
                SessionEntryKind::ModelChange { model } if !model.trim().is_empty() => {
                    return Some(model.trim().to_string());
                }
                SessionEntryKind::Header(h) if !h.model.trim().is_empty() => {
                    return Some(h.model.trim().to_string());
                }
                _ => {}
            }
            cursor = entry.parent_id.as_deref();
        }
        for e in &self.entries {
            if let SessionEntryKind::Header(h) = &e.kind
                && !h.model.trim().is_empty()
            {
                return Some(h.model.trim().to_string());
            }
        }
        None
    }

    pub fn append_compaction(&mut self, summary: String, dropped_count: usize) -> Result<String> {
        self.append_compaction_with_kept(summary, dropped_count, Vec::new(), Vec::new())
    }

    pub fn append_compaction_with_kept(
        &mut self,
        summary: String,
        dropped_count: usize,
        preserved_users: Vec<Message>,
        kept_messages: Vec<Message>,
    ) -> Result<String> {
        self.append(SessionEntryKind::Compaction {
            summary,
            dropped_count,
            preserved_users,
            kept_messages,
        })
    }

    /// Switches active branch head to `target_id` (enabling `/fork` and `/tree` navigation).
    pub fn fork_to(&mut self, target_id: &str) -> Result<()> {
        if !self.index.contains_key(target_id) {
            bail!("unknown session entry id '{target_id}'");
        }
        self.leaf_id = Some(target_id.to_string());
        Ok(())
    }

    /// Rewinds the active branch to the entry immediately before the most recent `User` message,
    /// returning that user prompt text (stripped of auto-attached `<attached_file>` blocks).
    pub fn rewind_last_user_turn(&mut self) -> Option<String> {
        let mut cursor = self.leaf_id.as_deref();
        while let Some(id) = cursor {
            let &idx = self.index.get(id)?;
            let entry = &self.entries[idx];
            if let SessionEntryKind::Message { message } = &entry.kind
                && message.role == crate::messages::Role::User
            {
                let raw = message.plain_text();
                let clean = raw
                    .split("\n\n<attached_file ")
                    .next()
                    .unwrap_or(&raw)
                    .trim()
                    .to_string();
                self.leaf_id = entry.parent_id.clone();
                return Some(clean);
            }
            cursor = entry.parent_id.as_deref();
        }
        None
    }

    /// Returns every entry on the active branch from root to `leaf_id` in chronological order
    /// (including pre-compaction messages and `Compaction` dividers for full UI replay).
    pub fn active_branch_entries(&self) -> Vec<&SessionEntry> {
        let mut chain = Vec::new();
        let mut cursor = self.leaf_id.as_deref();
        while let Some(id) = cursor {
            if let Some(&idx) = self.index.get(id) {
                let entry = &self.entries[idx];
                chain.push(entry);
                cursor = entry.parent_id.as_deref();
            } else {
                break;
            }
        }
        chain.reverse();
        chain
    }

    /// Reconstructs the linear conversation history from root (or latest CompactionEntry) to current leaf.
    pub fn active_messages(&self) -> Vec<Message> {
        let chain = self.active_branch_entries();

        let start_idx = chain
            .iter()
            .rposition(|e| matches!(e.kind, SessionEntryKind::Compaction { .. }))
            .unwrap_or(0);

        let mut msgs = Vec::new();
        for entry in &chain[start_idx..] {
            match &entry.kind {
                SessionEntryKind::Message { message } => msgs.push(message.clone()),
                SessionEntryKind::Compaction {
                    summary,
                    preserved_users,
                    kept_messages,
                    ..
                } => {
                    msgs.extend(preserved_users.iter().cloned());
                    msgs.push(Message::custom(
                        "compaction_summary",
                        format!("<compacted_history>\n{summary}\n</compacted_history>"),
                    ));
                    msgs.extend(kept_messages.iter().cloned());
                }
                SessionEntryKind::Header(_)
                | SessionEntryKind::Label { .. }
                | SessionEntryKind::ModelChange { .. } => {}
            }
        }
        msgs
    }

    pub fn format_tree_summary(&self) -> String {
        let mut lines = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let active = if self.leaf_id.as_deref() == Some(e.id.as_str()) {
                "*"
            } else {
                " "
            };
            let short_id = &e.id[..e.id.len().min(8)];
            let parent = e
                .parent_id
                .as_deref()
                .map(|p| &p[..p.len().min(8)])
                .unwrap_or("root");
            let desc = match &e.kind {
                SessionEntryKind::Header(h) => format!("header model={}", h.model),
                SessionEntryKind::Message { message } => {
                    let preview: String = message.plain_text().chars().take(48).collect();
                    format!("{:?}: {}", message.role, preview.replace('\n', " "))
                }
                SessionEntryKind::Compaction { dropped_count, .. } => {
                    format!("compaction (dropped {dropped_count})")
                }
                SessionEntryKind::Label { name } => format!("label: {name}"),
                SessionEntryKind::ModelChange { model } => format!("model -> {model}"),
            };
            lines.push(format!("{active} #{i:02} {short_id} <- {parent} | {desc}"));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_branch_fork_and_compaction_replay() {
        let dir = std::env::temp_dir().join(format!("ah-sess-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        let mut tree = SessionTree::create(&path, "/tmp", "openai-codex/gpt-6.2-sol").unwrap();
        let m1 = tree.append_message(Message::user("first")).unwrap();
        let _m2 = tree.append_message(Message::user("branch-a")).unwrap();
        tree.fork_to(&m1).unwrap();
        tree.append_message(Message::user("branch-b")).unwrap();

        let reloaded = SessionTree::load(&path).unwrap();
        let msgs = reloaded.active_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].plain_text(), "first");
        assert_eq!(msgs[1].plain_text(), "branch-b");

        let mut tree2 = reloaded;
        tree2
            .append_compaction("summary of earlier turns".into(), 2)
            .unwrap();
        tree2
            .append_message(Message::user("after-compact"))
            .unwrap();
        let msgs2 = tree2.active_messages();
        assert_eq!(msgs2.len(), 2);
        assert!(msgs2[0].plain_text().contains("summary of earlier turns"));
        assert_eq!(msgs2[1].plain_text(), "after-compact");

        let rewound = tree2.rewind_last_user_turn().unwrap();
        assert_eq!(rewound, "after-compact");
        assert_eq!(tree2.active_messages().len(), 1);

        tree2
            .append_compaction_with_kept(
                "kept summary".into(),
                4,
                vec![Message::user("original full prompt")],
                vec![Message::user("recent turn")],
            )
            .unwrap();
        let reloaded2 = SessionTree::load(&path).unwrap();
        let msgs3 = reloaded2.active_messages();
        assert_eq!(msgs3.len(), 3);
        assert_eq!(msgs3[0].plain_text(), "original full prompt");
        assert!(msgs3[1].plain_text().contains("kept summary"));
        assert_eq!(msgs3[2].plain_text(), "recent turn");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn tracks_active_model_across_model_changes_and_branch_forks() {
        let dir = std::env::temp_dir().join(format!("ah-sess-model-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        let mut tree =
            SessionTree::create(&path, "/tmp", "openai-codex/gpt-6.2-sol#medium").unwrap();
        assert_eq!(
            tree.active_model_spec().as_deref(),
            Some("openai-codex/gpt-6.2-sol#medium")
        );
        // Deduplicates identical model spec
        assert!(
            tree.append_model_change("openai-codex/gpt-6.2-sol#medium")
                .unwrap()
                .is_none()
        );

        let m1 = tree.append_message(Message::user("hello")).unwrap();
        assert!(
            tree.append_model_change("coralbricks/deepseek-v4.1-flash-fast#high")
                .unwrap()
                .is_some()
        );
        assert_eq!(
            tree.active_model_spec().as_deref(),
            Some("coralbricks/deepseek-v4.1-flash-fast#high")
        );

        // Reloading preserves the latest ModelChange on active leaf
        let mut reloaded = SessionTree::load(&path).unwrap();
        assert_eq!(
            reloaded.active_model_spec().as_deref(),
            Some("coralbricks/deepseek-v4.1-flash-fast#high")
        );

        // Forking back before ModelChange restores the earlier branch's model
        reloaded.fork_to(&m1).unwrap();
        assert_eq!(
            reloaded.active_model_spec().as_deref(),
            Some("openai-codex/gpt-6.2-sol#medium")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn active_branch_entries_preserves_pre_compaction_history_for_ui_replay() {
        let dir = std::env::temp_dir().join(format!("ah-sess-branch-{}", Uuid::new_v4()));
        let path = dir.join("session.jsonl");
        let mut tree = SessionTree::create(&path, "/tmp", "openai/gpt-6.2-sol#medium").unwrap();
        tree.append_message(Message::user("early prompt 1"))
            .unwrap();
        tree.append_message(Message::user("early prompt 2"))
            .unwrap();
        tree.append_compaction("compacted summary".into(), 2)
            .unwrap();
        tree.append_message(Message::user("recent prompt")).unwrap();

        // LLM active_messages starts at Compaction
        assert_eq!(tree.active_messages().len(), 2);
        // Full UI branch timeline keeps Header + early messages + Compaction + recent prompt
        let entries = tree.active_branch_entries();
        assert_eq!(entries.len(), 5);
        assert!(matches!(entries[1].kind, SessionEntryKind::Message { .. }));
        assert!(matches!(
            entries[3].kind,
            SessionEntryKind::Compaction {
                dropped_count: 2,
                ..
            }
        ));
        let _ = fs::remove_dir_all(dir);
    }
}
