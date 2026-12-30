use anyhow::Result;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Per-turn file-level snapshot stack powering `/undo` without touching user's
/// unrelated uncommitted edits or requiring a Git repository.
#[derive(Debug, Clone)]
pub struct TurnCheckpoint {
    pub label: String,
    /// `Some(bytes)` = original contents prior to turn; `None` = file did not exist prior to turn.
    pub originals: BTreeMap<PathBuf, Option<Vec<u8>>>,
}

#[derive(Debug, Default)]
pub struct CheckpointStack {
    stack: Vec<TurnCheckpoint>,
    active: Option<TurnCheckpoint>,
}

impl CheckpointStack {
    const MAX_CHECKPOINTS: usize = 20;

    pub fn begin_turn(&mut self, prompt_preview: &str) {
        let label: String = prompt_preview
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .take(60)
            .collect();
        self.active = Some(TurnCheckpoint {
            label,
            originals: BTreeMap::new(),
        });
    }

    /// Captures the pre-edit bytes of `abs_path` once per turn (first capture wins so
    /// multiple edits to the same file in one turn still roll back to pre-turn state).
    pub fn snapshot_before_edit(&mut self, abs_path: &Path) {
        let Some(cur) = self.active.as_mut() else {
            return;
        };
        if cur.originals.contains_key(abs_path) {
            return;
        }
        let bytes = fs::read(abs_path).ok();
        cur.originals.insert(abs_path.to_path_buf(), bytes);
    }

    pub fn commit_turn(&mut self) {
        if let Some(cp) = self.active.take()
            && !cp.originals.is_empty()
        {
            self.stack.push(cp);
            if self.stack.len() > Self::MAX_CHECKPOINTS {
                self.stack.remove(0);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.stack.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Pops and restores the most recent file-mutating turn, returning `(label, restored_paths)`.
    pub fn undo_last(&mut self, cwd: &Path) -> Result<Option<(String, Vec<String>)>> {
        let Some(cp) = self.stack.pop() else {
            return Ok(None);
        };
        let mut restored = Vec::with_capacity(cp.originals.len());
        for (abs_path, orig) in cp.originals {
            match orig {
                Some(bytes) => {
                    if let Some(parent) = abs_path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&abs_path, bytes)?;
                }
                None => {
                    if abs_path.exists() {
                        let _ = fs::remove_file(&abs_path);
                    }
                }
            }
            let rel = abs_path
                .strip_prefix(cwd)
                .unwrap_or(&abs_path)
                .to_string_lossy()
                .to_string();
            restored.push(rel);
        }
        Ok(Some((cp.label, restored)))
    }
}

/// Extracts relative file paths referenced in an `apply_patch` payload before execution
/// so `CheckpointStack` can snapshot originals atomically.
pub fn extract_patch_target_paths(patch_text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in patch_text.lines() {
        let cand = line
            .strip_prefix("*** Update File: ")
            .or_else(|| line.strip_prefix("*** Add File: "))
            .or_else(|| line.strip_prefix("*** Delete File: "))
            .or_else(|| line.strip_prefix("*** Move to: "));
        if let Some(raw) = cand {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && !paths.iter().any(|p| p == trimmed) {
                paths.push(trimmed.to_string());
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_modified_and_removes_newly_created_files_on_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let existing = tmp.path().join("app.rs");
        let created = tmp.path().join("new_mod.rs");
        fs::write(&existing, "fn v1() {}\n").unwrap();

        let mut stack = CheckpointStack::default();
        stack.begin_turn("refactor app");
        stack.snapshot_before_edit(&existing);
        fs::write(&existing, "fn v2() {}\n").unwrap();
        // Second edit in same turn must NOT overwrite the original v1 snapshot
        stack.snapshot_before_edit(&existing);
        fs::write(&existing, "fn v3() {}\n").unwrap();

        stack.snapshot_before_edit(&created);
        fs::write(&created, "pub fn added() {}\n").unwrap();
        stack.commit_turn();

        assert_eq!(stack.len(), 1);
        let (label, files) = stack.undo_last(tmp.path()).unwrap().unwrap();
        assert_eq!(label, "refactor app");
        assert_eq!(files.len(), 2);
        assert_eq!(fs::read_to_string(&existing).unwrap(), "fn v1() {}\n");
        assert!(!created.exists());
        assert!(stack.is_empty());
    }
}
