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
        let mut idx = Self::default();
        let mut roots = Vec::new();
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".agents").join("skills"));
        }
        roots.push(cwd.join(".agents").join("skills"));
        for root in roots {
            idx.scan_dir(&root);
        }
        idx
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
