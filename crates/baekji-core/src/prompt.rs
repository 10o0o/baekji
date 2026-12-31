use baekji_protocol::{HarnessConfig, ModelRef};
use baekji_tools::RepoMapCache;
use std::path::Path;

/// Builds a frozen, ultra-lean (<1k tok) system prompt proven by `pi-lean v1.5` (1,118 trials)
/// to cut Turn-1 input tokens by 76% while preserving 93%+ KV-Cache hit rate across turns.
pub fn build_system_prompt(
    cwd: &Path,
    model: &ModelRef,
    cfg: &HarnessConfig,
    repo_map_cache: &mut RepoMapCache,
) -> String {
    let is_codex = model.is_codex_grammar_model();
    let bash_line = if cfg.async_bash.enabled {
        format!(
            "- Long failing `bash` outputs are sliced to 1/3 head + 2/3 tail (passing `exit=0` test logs keep the final {} summary lines) with full log paths. Commands running >{}s continue in background and auto-push completion output into context — continue independent work without polling, or pass `wait: true` for sequential builds/installs/training that must finish first (never run `sleep` polling loops).",
            cfg.output_slicer.pass_quiet_tail_lines,
            cfg.async_bash.detach_floor_ms / 1000
        )
    } else {
        format!(
            "- Long failing `bash` outputs are sliced to 1/3 head + 2/3 tail (and passing `exit=0` test logs to the final {} summary lines) with the full log path attached.",
            cfg.output_slicer.pass_quiet_tail_lines
        )
    };

    let verify_line = if is_codex {
        "- During iteration run narrow targeted tests for speed, then BEFORE finishing run the full affected test file(s)/module suite (not just a single `-k` filter) via `bash` and confirm exit code 0 with zero sibling regressions; do not install unrelated optional backends/dependencies just to run unrelated suites in a giant monolithic test file (run the full test class/module covering your changes instead)."
    } else {
        "- Run targeted test files/cases first rather than full test suites repeatedly; before finishing any code or environment/config change, verify all requested behaviors end-to-end (tests, builds, or runtime checks) via `bash` and confirm exit code 0."
    };

    let mut prompt = format!(
        "You are a concise, surgical coding agent operating in workspace `{}`.\n\
         Available tools: `read`, `grep`, `bash`, `apply_patch`.\n\n\
         <ah_rules>\n\
         - Work directly in a single session to preserve prompt cache: batch parallel `read`/`grep` calls in one turn (or use a single concise `bash` pipeline for compound read-only inspection), and batch related edits into multi-file `apply_patch`.\n\
         - Keep edits minimal and surgical: preserve existing public/package types, function signatures, and codebase call conventions unless the task explicitly asks to change them.\n\
         - `apply_patch` atomically updates/creates/deletes multiple files in one call and immediately reports `[fatal-syntax]` errors if any — avoid redundant re-reads after patching.\n\
         {bash_line}\n\
         {verify_line}\n\
         </ah_rules>",
        cwd.display()
    );

    if cfg.context.inject_project_instructions
        && let Some((fname, body)) = load_project_instructions(cwd, 4096)
    {
        prompt.push_str(&format!(
            "\n\n<project_instructions file=\"{fname}\">\n{body}\n</project_instructions>"
        ));
    }

    if cfg.context.inject_cold_repo_map {
        let map = repo_map_cache.get_or_build(cwd, cfg.context.repo_map_max_entries);
        if !map.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&map);
        }
    }
    prompt
}

/// Loads `AGENTS.md` (fallback `CLAUDE.md`) from the workspace root, strictly capped to
/// `max_bytes` so prompt caching and lean Turn-1 token budgets stay intact.
fn load_project_instructions(cwd: &Path, max_bytes: usize) -> Option<(&'static str, String)> {
    for name in ["AGENTS.md", "CLAUDE.md"] {
        let path = cwd.join(name);
        if path.is_file()
            && let Ok(raw) = std::fs::read_to_string(&path)
        {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.len() <= max_bytes {
                return Some((name, trimmed.to_string()));
            }
            let mut cut = max_bytes;
            while cut > 0 && !trimmed.is_char_boundary(cut) {
                cut -= 1;
            }
            return Some((
                name,
                format!(
                    "{}\n[... truncated at {max_bytes} bytes; use `read` on {name} for full text]",
                    &trimmed[..cut]
                ),
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_agents_md_capped_at_4kb() {
        let tmp = tempfile::tempdir().unwrap();
        let big = "rule-line\n".repeat(700); // ~7,000 bytes
        std::fs::write(tmp.path().join("AGENTS.md"), &big).unwrap();
        let model = ModelRef::parse("openai-codex/gpt-6.2-sol#medium").unwrap();
        let cfg = HarnessConfig::default();
        let mut cache = RepoMapCache::default();

        let prompt = build_system_prompt(tmp.path(), &model, &cfg, &mut cache);
        assert!(prompt.contains("<project_instructions file=\"AGENTS.md\">"));
        assert!(prompt.contains("truncated at 4096 bytes"));
        assert!(prompt.len() < 7000);
    }
}
