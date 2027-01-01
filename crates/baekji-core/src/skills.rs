use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Scans `SKILL.md` frontmatter lazily without injecting a +2.5k token tax into Turn 1.
/// Full skill bodies are loaded only when explicitly invoked via `/skill:<name>`.
#[derive(Debug, Default, Clone)]
pub struct SkillIndex {
    skills: BTreeMap<String, SkillMeta>,
}

impl SkillIndex {
    pub fn discover(cwd: &Path) -> Self {
        let mut roots = Vec::new();
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".agents").join("skills"));
        }
        roots.push(cwd.join(".agents").join("skills"));
        Self::discover_in_roots(&roots)
    }

    pub fn discover_in_roots(roots: &[PathBuf]) -> Self {
        let mut idx = Self::default();
        for root in roots {
            idx.scan_dir(root);
        }
        idx
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    fn scan_dir(&mut self, dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let skill_md = entry.path().join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            if let Ok(meta) = parse_skill_frontmatter(&skill_md) {
                self.skills.insert(meta.name.clone(), meta);
            }
        }
    }

    pub fn list(&self) -> Vec<&SkillMeta> {
        self.skills.values().collect()
    }

    pub fn load_body(&self, name: &str) -> Result<String> {
        let meta = self
            .skills
            .get(name)
            .with_context(|| format!("unknown skill '{name}'"))?;
        fs::read_to_string(&meta.path)
            .with_context(|| format!("failed to read skill {}", meta.path.display()))
    }

    /// Formats a compact `<available_skills>` discovery index strictly capped to `max_bytes`
    /// (UTF-8 char-boundary safe). Returns an empty string when no skills exist or `max_bytes == 0`
    /// so cleanroom/benchmark environments pay zero extra prompt tokens.
    pub fn format_prompt_index(&self, max_bytes: usize) -> String {
        if self.skills.is_empty() || max_bytes == 0 {
            return String::new();
        }
        let header = "<available_skills>\nLoad a skill ONLY when relevant by calling `read` on its SKILL.md path:";
        let footer = "\n</available_skills>";
        if header.len() + footer.len() > max_bytes {
            return truncate_utf8(header, max_bytes).to_string();
        }

        let mut out = String::from(header);
        let mut added = 0usize;
        for meta in self.skills.values() {
            let summary: String = meta
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let line = if summary.is_empty() {
                format!("\n- {} ({})", meta.name, meta.path.display())
            } else {
                format!("\n- {}: {} ({})", meta.name, summary, meta.path.display())
            };

            if out.len() + line.len() + footer.len() <= max_bytes {
                out.push_str(&line);
                added += 1;
            } else {
                if added == 0 {
                    let avail = max_bytes.saturating_sub(out.len() + footer.len());
                    if avail > 3 {
                        let clipped = truncate_utf8(&line, avail - 3);
                        out.push_str(clipped);
                        out.push_str("...");
                    }
                }
                break;
            }
        }
        out.push_str(footer);
        debug_assert!(out.len() <= max_bytes);
        out
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

fn parse_skill_frontmatter(path: &Path) -> Result<SkillMeta> {
    let raw = fs::read_to_string(path)?;
    let fallback_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("skill")
        .to_string();
    let mut name = fallback_name;
    let mut description = String::new();

    if let Some(rest) = raw.strip_prefix("---")
        && let Some((fm, _)) = rest.split_once("\n---")
    {
        for line in fm.lines() {
            if let Some(v) = line.strip_prefix("name:") {
                let s = v.trim().trim_matches('"').trim_matches('\'');
                if !s.is_empty() {
                    name = s.to_string();
                }
            } else if let Some(v) = line.strip_prefix("description:") {
                description = v.trim().trim_matches('"').trim_matches('\'').to_string();
            }
        }
    }

    Ok(SkillMeta {
        name,
        description,
        path: path.to_path_buf(),
    })
}
