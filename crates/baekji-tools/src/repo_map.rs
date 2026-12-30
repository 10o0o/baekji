use ignore::WalkBuilder;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;

const ENTRYPOINT_NAMES: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "Makefile",
    "tsconfig.json",
    "README.md",
    "AGENTS.md",
];

#[derive(Debug, Default)]
pub struct RepoMapCache {
    by_key: HashMap<(PathBuf, usize), String>,
}

impl RepoMapCache {
    /// Generates a `$0`, deterministic cold-start repository map cached per `(cwd, max_entries)`
    /// so Turn 1..N `system_prompt` stays byte-for-byte identical (preserving >93% KV-Cache hit rate).
    pub fn get_or_build(&mut self, cwd: &Path, max_entries: usize) -> String {
        let canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let key = (canonical.clone(), max_entries);
        if let Some(cached) = self.by_key.get(&key) {
            return cached.clone();
        }
        let rendered = build_cold_repo_map(&canonical, max_entries);
        self.by_key.insert(key, rendered.clone());
        rendered
    }
}

fn list_files(cwd: &Path) -> Vec<String> {
    if let Ok(out) = Command::new("git")
        .args(["-C", &cwd.to_string_lossy(), "ls-files"])
        .output()
        && out.status.success()
    {
        let files: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_env_file(s))
            .map(String::from)
            .collect();
        if !files.is_empty() {
            return files;
        }
    }

    let mut collected = Vec::new();
    let walk = WalkBuilder::new(cwd)
        .max_depth(Some(3))
        .git_ignore(true)
        .build();
    for entry in walk.flatten() {
        if collected.len() >= 2000 {
            break;
        }
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(cwd) {
            let s = rel.to_string_lossy().replace('\\', "/");
            if !is_env_file(&s) && !s.starts_with(".git/") {
                collected.push(s);
            }
        }
    }
    collected.sort();
    collected
}

fn is_env_file(rel: &str) -> bool {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    (base == ".env" || base.starts_with(".env.")) && base != ".env.example"
}

fn build_cold_repo_map(cwd: &Path, max_entries: usize) -> String {
    let files = list_files(cwd);
    if files.is_empty() {
        return String::new();
    }

    let mut root_entrypoints = Vec::new();
    let mut buckets: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();

    for f in &files {
        let parts: Vec<&str> = f.split('/').collect();
        if parts.len() == 1 {
            if ENTRYPOINT_NAMES.contains(&parts[0]) || root_entrypoints.len() < 8 {
                root_entrypoints.push(f.clone());
            }
            continue;
        }
        let bucket_key = if parts.len() >= 3 {
            format!("{}/{}", parts[0], parts[1])
        } else {
            parts[0].to_string()
        };
        let depth = bucket_key.split('/').count();
        let entry = buckets.entry(bucket_key).or_insert_with(|| (0, Vec::new()));
        entry.0 += 1;
        if entry.1.len() < 2 {
            entry.1.push(parts[depth..].join("/"));
        }
    }

    let mut sorted: Vec<(String, usize, Vec<String>)> =
        buckets.into_iter().map(|(k, (c, s))| (k, c, s)).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let cap = max_entries.saturating_sub(2).max(1);
    let shown = sorted.len().min(cap);

    let mut lines = vec![format!("<repo_map total_files=\"{}\">", files.len())];
    if !root_entrypoints.is_empty() {
        lines.push(format!("root: {}", root_entrypoints.join(", ")));
    }
    for (dir, count, samples) in &sorted[..shown] {
        let suffix = if samples.is_empty() {
            String::new()
        } else {
            format!(" (e.g. {})", samples.join(", "))
        };
        lines.push(format!("{dir}/ [{count} files]{suffix}"));
    }
    if sorted.len() > shown {
        lines.push(format!(
            "... +{} more directories (use grep/bash if needed)",
            sorted.len() - shown
        ));
    }
    lines.push("</repo_map>".to_string());
    lines.join("\n")
}
