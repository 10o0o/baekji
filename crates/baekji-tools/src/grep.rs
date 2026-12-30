use crate::guard::is_protected_secret_path;
use anyhow::{Context, Result};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct GrepParams {
    pub pattern: String,
    pub path: Option<String>,
    pub glob: Option<String>,
    pub ignore_case: bool,
    pub limit: usize,
}

/// Zero-spawn in-process `ripgrep` search using `ignore` + `grep-regex` + `grep-searcher`.
pub fn execute_grep(
    params: &GrepParams,
    cwd: &Path,
    allow_env_templates: &[String],
) -> Result<String> {
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(params.ignore_case)
        .build(&params.pattern)
        .with_context(|| format!("invalid grep regex '{}'", params.pattern))?;

    let search_root = match &params.path {
        Some(p) if !p.trim().is_empty() => {
            let pb = PathBuf::from(p);
            if pb.is_absolute() { pb } else { cwd.join(pb) }
        }
        _ => cwd.to_path_buf(),
    };
    if !search_root.exists() {
        anyhow::bail!("grep path not found: {}", search_root.display());
    }

    let mut walk_builder = WalkBuilder::new(&search_root);
    walk_builder
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true);

    let mut ov = OverrideBuilder::new(&search_root);
    ov.add("!.git/")?;
    ov.add("!node_modules/")?;
    ov.add("!target/")?;
    if let Some(glob) = &params.glob
        && !glob.trim().is_empty()
    {
        ov.add(glob.trim())?;
    }
    walk_builder.overrides(ov.build()?);

    let mut searcher = SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .line_number(true)
        .build();

    let limit = params.limit.clamp(1, 300);
    let mut matches: Vec<String> = Vec::new();
    let mut truncated = false;

    for entry in walk_builder.build().flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if is_protected_secret_path(path, allow_env_templates) {
            continue;
        }
        let rel = path
            .strip_prefix(cwd)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");

        let _ = searcher.search_path(
            &matcher,
            path,
            UTF8(|lnum, line| {
                if matches.len() >= limit {
                    truncated = true;
                    return Ok(false);
                }
                let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                let clipped = if trimmed.len() > 240 {
                    format!("{}...", trimmed.chars().take(237).collect::<String>())
                } else {
                    trimmed.to_string()
                };
                matches.push(format!("{rel}:{lnum}:{clipped}"));
                Ok(true)
            }),
        );
        if matches.len() >= limit {
            truncated = true;
            break;
        }
    }

    if matches.is_empty() {
        return Ok(format!(
            "No matches found for pattern '{}'.",
            params.pattern
        ));
    }
    let mut body = matches.join("\n");
    if truncated {
        body.push_str(&format!(
            "\n[... grep truncated at {limit} matches; narrow with path or glob ...]"
        ));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn finds_matches_in_process_and_skips_secret_env_files() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("app.rs"), "pub fn needle_fn() {}\n").unwrap();
        fs::write(tmp.path().join(".env"), "SECRET=needle_fn\n").unwrap();

        let out = execute_grep(
            &GrepParams {
                pattern: "needle_fn".into(),
                path: None,
                glob: None,
                ignore_case: false,
                limit: 50,
            },
            tmp.path(),
            &[".env.example".into()],
        )
        .unwrap();
        assert!(out.contains("app.rs:1:pub fn needle_fn() {}"));
        assert!(!out.contains(".env"));
    }
}
