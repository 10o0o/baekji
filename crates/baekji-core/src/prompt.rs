use crate::skills::SkillIndex;
use baekji_protocol::{ContextConfig, HarnessConfig, ModelRef};
use baekji_tools::RepoMapCache;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SKILL_INDEX_MAX_BYTES: usize = 1536;
pub const USER_INSTRUCTIONS_MAX_BYTES: usize = 4_096;
pub const PROJECT_INSTRUCTIONS_MAX_BYTES: usize = 8_192;
pub const LOCAL_INSTRUCTIONS_MAX_BYTES: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstructionLayer {
    User,
    Project,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedInstruction {
    pub layer: InstructionLayer,
    pub display_path: String,
    pub path: PathBuf,
    pub body: String,
    pub raw_bytes: usize,
    pub included_bytes: usize,
    pub truncated: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InstructionReport {
    pub user: Option<LoadedInstruction>,
    pub project: Vec<LoadedInstruction>,
    pub local: Option<LoadedInstruction>,
}

impl InstructionReport {
    pub fn is_empty(&self) -> bool {
        self.user.is_none() && self.project.is_empty() && self.local.is_none()
    }

    pub fn project_total_bytes(&self) -> usize {
        self.project.iter().map(|i| i.included_bytes).sum()
    }

    pub fn any_project_truncated(&self) -> bool {
        self.project.iter().any(|i| i.truncated)
    }

    pub fn total_included_bytes(&self) -> usize {
        self.user.as_ref().map_or(0, |i| i.included_bytes)
            + self.project_total_bytes()
            + self.local.as_ref().map_or(0, |i| i.included_bytes)
    }
}

/// Ordered candidate paths for Layer 1 (User Global instructions):
/// `~/.config/baekji/AGENTS.md` first, falling back to `~/.agents/AGENTS.md`.
/// Never reads third-party tool directories (`~/.claude/`, `~/.codex/`).
pub fn default_user_instruction_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(cfg_dir) = dirs::config_dir() {
        out.push(cfg_dir.join("baekji").join("AGENTS.md"));
    }
    if let Some(home) = dirs::home_dir() {
        let fallback = home.join(".agents").join("AGENTS.md");
        if !out.contains(&fallback) {
            out.push(fallback);
        }
    }
    out
}

/// Collects the 3-layer instruction hierarchy with independent per-layer byte budgets
/// (anti-starvation) and canonical-path deduplication:
/// 1. User Global (`~/.config/baekji/AGENTS.md` -> `~/.agents/AGENTS.md`, max 4 KiB)
/// 2. Project Shared (Git root -> `cwd` chain of `AGENTS.md` / fallback `CLAUDE.md`, max 8 KiB)
/// 3. Project Local (`<cwd>/AGENTS.local.md`, max 4 KiB)
pub fn collect_instructions(
    cwd: &Path,
    cfg: &ContextConfig,
    user_candidates: &[PathBuf],
) -> InstructionReport {
    let mut report = InstructionReport::default();
    let mut seen_canonical: HashSet<PathBuf> = HashSet::new();

    // Layer 1: User Global (first non-empty file wins)
    if cfg.inject_user_instructions {
        for cand in user_candidates {
            if let Some((raw, canonical)) = read_non_empty_unique(cand, &mut seen_canonical) {
                let display = shorten_home_path(cand);
                report.user = Some(build_loaded_instruction(
                    InstructionLayer::User,
                    display,
                    cand.clone(),
                    &raw,
                    USER_INSTRUCTIONS_MAX_BYTES,
                ));
                let _ = canonical;
                break;
            }
        }
    }

    // Layer 2: Project Shared (Git root -> cwd, at most one file per directory)
    if cfg.inject_project_instructions {
        let chain_dirs = project_ancestor_chain(cwd);
        let root_ref = chain_dirs.first().map(PathBuf::as_path).unwrap_or(cwd);
        let mut raw_entries: Vec<(String, PathBuf, String)> = Vec::new();
        for dir in &chain_dirs {
            for name in ["AGENTS.md", "CLAUDE.md"] {
                let cand = dir.join(name);
                if let Some((raw, _)) = read_non_empty_unique(&cand, &mut seen_canonical) {
                    let display = cand
                        .strip_prefix(root_ref)
                        .ok()
                        .map(|p| p.to_string_lossy().replace('\\', "/"))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| name.to_string());
                    raw_entries.push((display, cand, raw));
                    break;
                }
            }
        }

        if !raw_entries.is_empty() {
            let budgets = allocate_fair_budgets(
                &raw_entries
                    .iter()
                    .map(|(_, _, r)| r.len())
                    .collect::<Vec<_>>(),
                PROJECT_INSTRUCTIONS_MAX_BYTES,
            );
            for ((display, path, raw), budget) in raw_entries.into_iter().zip(budgets) {
                report.project.push(build_loaded_instruction(
                    InstructionLayer::Project,
                    display,
                    path,
                    &raw,
                    budget,
                ));
            }
        }

        // Layer 3: Project Local override (`<cwd>/AGENTS.local.md`)
        let local_cand = cwd.join("AGENTS.local.md");
        if let Some((raw, _)) = read_non_empty_unique(&local_cand, &mut seen_canonical) {
            report.local = Some(build_loaded_instruction(
                InstructionLayer::Local,
                "AGENTS.local.md".to_string(),
                local_cand,
                &raw,
                LOCAL_INSTRUCTIONS_MAX_BYTES,
            ));
        }
    }

    report
}

/// Builds a frozen, ultra-lean (<1k tok) system prompt proven by `pi-lean v1.5` (1,118 trials)
/// to cut Turn-1 input tokens by 76% while preserving 93%+ KV-Cache hit rate across turns.
///
/// Calls [`build_system_prompt_with_context`] with empty user instruction candidates and
/// `skills = None` so host `$HOME` never pollutes cleanroom/test callers.
pub fn build_system_prompt(
    cwd: &Path,
    model: &ModelRef,
    cfg: &HarnessConfig,
    repo_map_cache: &mut RepoMapCache,
) -> String {
    build_system_prompt_with_context(cwd, model, cfg, repo_map_cache, None, &[]).0
}

/// Compatibility helper preserving the cleanroom `skills`-only signature (no host `$HOME` user
/// instructions injected).
pub fn build_system_prompt_with_skills(
    cwd: &Path,
    model: &ModelRef,
    cfg: &HarnessConfig,
    repo_map_cache: &mut RepoMapCache,
    skills: Option<&SkillIndex>,
) -> String {
    build_system_prompt_with_context(cwd, model, cfg, repo_map_cache, skills, &[]).0
}

/// Builds the full frozen system prompt alongside a structured [`InstructionReport`] for
/// diagnostics (`baekji doctor` and TUI `/context`). When no instruction files or skills exist,
/// the output is 100% byte-identical to [`build_system_prompt`].
pub fn build_system_prompt_with_context(
    cwd: &Path,
    model: &ModelRef,
    cfg: &HarnessConfig,
    repo_map_cache: &mut RepoMapCache,
    skills: Option<&SkillIndex>,
    user_instruction_candidates: &[PathBuf],
) -> (String, InstructionReport) {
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

    let report = collect_instructions(cwd, &cfg.context, user_instruction_candidates);
    if let Some(ref user_inst) = report.user {
        prompt.push_str(&format!(
            "\n\n<user_instructions file=\"{}\">\n{}\n</user_instructions>",
            user_inst.display_path, user_inst.body
        ));
    }
    for proj_inst in &report.project {
        prompt.push_str(&format!(
            "\n\n<project_instructions file=\"{}\">\n{}\n</project_instructions>",
            proj_inst.display_path, proj_inst.body
        ));
    }
    if let Some(ref local_inst) = report.local {
        prompt.push_str(&format!(
            "\n\n<local_instructions file=\"{}\">\n{}\n</local_instructions>",
            local_inst.display_path, local_inst.body
        ));
    }

    if cfg.context.inject_cold_repo_map {
        let map = repo_map_cache.get_or_build(cwd, cfg.context.repo_map_max_entries);
        if !map.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&map);
        }
    }

    if cfg.context.inject_skill_index
        && let Some(skill_idx) = skills
        && !skill_idx.is_empty()
    {
        let rendered = skill_idx.format_prompt_index(DEFAULT_SKILL_INDEX_MAX_BYTES);
        if !rendered.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&rendered);
        }
    }
    (prompt, report)
}

fn read_non_empty_unique(
    path: &Path,
    seen_canonical: &mut HashSet<PathBuf>,
) -> Option<(String, PathBuf)> {
    if !path.is_file() {
        return None;
    }
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !seen_canonical.insert(canonical.clone()) {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some((trimmed.to_string(), canonical))
}

fn build_loaded_instruction(
    layer: InstructionLayer,
    display_path: String,
    path: PathBuf,
    trimmed: &str,
    max_bytes: usize,
) -> LoadedInstruction {
    let raw_bytes = trimmed.len();
    if raw_bytes <= max_bytes {
        return LoadedInstruction {
            layer,
            display_path,
            path,
            body: trimmed.to_string(),
            raw_bytes,
            included_bytes: raw_bytes,
            truncated: false,
        };
    }
    let mut cut = max_bytes;
    while cut > 0 && !trimmed.is_char_boundary(cut) {
        cut -= 1;
    }
    let body = format!(
        "{}\n[... truncated at {max_bytes} bytes; use `read` on {display_path} for full text]",
        &trimmed[..cut]
    );
    LoadedInstruction {
        layer,
        display_path,
        path,
        body,
        raw_bytes,
        included_bytes: cut,
        truncated: true,
    }
}

/// Returns directories from the nearest Git root down to `cwd` (inclusive).
/// If `cwd` is outside a Git repository, returns `[cwd]`.
fn project_ancestor_chain(cwd: &Path) -> Vec<PathBuf> {
    let mut chain = Vec::new();
    let mut found_git = false;
    for dir in cwd.ancestors() {
        chain.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            found_git = true;
            break;
        }
    }
    if !found_git {
        return vec![cwd.to_path_buf()];
    }
    chain.reverse();
    chain
}

/// Water-filling fair budget allocator so a large root `AGENTS.md` can never starve nested
/// subdirectory `AGENTS.md` files under a shared layer cap.
fn allocate_fair_budgets(sizes: &[usize], total_cap: usize) -> Vec<usize> {
    let n = sizes.len();
    if n == 0 {
        return Vec::new();
    }
    let sum: usize = sizes.iter().sum();
    if sum <= total_cap {
        return sizes.to_vec();
    }
    let mut budgets = vec![0usize; n];
    let mut remaining_cap = total_cap;
    let mut active: Vec<usize> = (0..n).collect();

    while !active.is_empty() && remaining_cap > 0 {
        let share = (remaining_cap / active.len()).max(1);
        let mut next_active = Vec::new();
        let mut progressed = false;
        for &idx in &active {
            let need = sizes[idx].saturating_sub(budgets[idx]);
            if need <= share {
                budgets[idx] += need;
                remaining_cap = remaining_cap.saturating_sub(need);
                progressed = true;
            } else {
                next_active.push(idx);
            }
        }
        if !progressed {
            let base = remaining_cap / next_active.len();
            let extra = remaining_cap % next_active.len();
            for (pos, &idx) in next_active.iter().enumerate() {
                budgets[idx] += base + usize::from(pos < extra);
            }
            break;
        }
        active = next_active;
    }
    budgets
}

fn shorten_home_path(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        return format!("~/{}", rel.to_string_lossy().replace('\\', "/"));
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_agents_md_capped_at_project_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let big = "rule-line\n".repeat(1000); // ~10,000 bytes > 8,192 B project cap
        std::fs::write(tmp.path().join("AGENTS.md"), &big).unwrap();
        let model = ModelRef::parse("openai-codex/gpt-6.2-sol#medium").unwrap();
        let cfg = HarnessConfig::default();
        let mut cache = RepoMapCache::default();

        let (prompt, report) =
            build_system_prompt_with_context(tmp.path(), &model, &cfg, &mut cache, None, &[]);
        assert!(prompt.contains("<project_instructions file=\"AGENTS.md\">"));
        assert!(prompt.contains("truncated at 8192 bytes"));
        assert_eq!(report.project.len(), 1);
        assert!(report.project[0].truncated);
        assert_eq!(
            report.project[0].included_bytes,
            PROJECT_INSTRUCTIONS_MAX_BYTES
        );
    }

    #[test]
    fn three_layer_hierarchy_orders_user_project_chain_and_local_with_anti_starvation() {
        let home = tempfile::tempdir().unwrap();
        let user_primary = home.path().join("baekji-AGENTS.md");
        let user_fallback = home.path().join("agents-AGENTS.md");
        // Oversized user global file (6,000 B > 4,096 B cap) must NOT starve project or local layers
        std::fs::write(&user_primary, "U".repeat(6_000)).unwrap();
        std::fs::write(&user_fallback, "FALLBACK_SHOULD_NOT_LOAD").unwrap();

        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        // Huge root AGENTS.md (7,500 B) + nested crate AGENTS.md (2,000 B) -> fair share prevents starvation
        std::fs::write(
            repo.path().join("AGENTS.md"),
            format!("ROOT_RULE\n{}", "R".repeat(7_500)),
        )
        .unwrap();
        let nested = repo.path().join("crates").join("api");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            nested.join("AGENTS.md"),
            format!("NESTED_RULE\n{}", "N".repeat(1_900)),
        )
        .unwrap();
        std::fs::write(nested.join("AGENTS.local.md"), "LOCAL_OVERRIDE_RULE").unwrap();

        let model = ModelRef::parse("openai-codex/gpt-6.2-sol#medium").unwrap();
        let cfg = HarnessConfig::default();
        let mut cache = RepoMapCache::default();

        let (prompt, report) = build_system_prompt_with_context(
            &nested,
            &model,
            &cfg,
            &mut cache,
            None,
            &[user_primary.clone(), user_fallback],
        );

        // User layer capped at 4096 B; fallback skipped
        let user = report.user.as_ref().expect("user layer loaded");
        assert!(user.truncated);
        assert_eq!(user.included_bytes, USER_INSTRUCTIONS_MAX_BYTES);
        assert!(!prompt.contains("FALLBACK_SHOULD_NOT_LOAD"));

        // Project chain loaded root -> nested; nested 1.9 KiB kept intact via water-filling!
        assert_eq!(report.project.len(), 2);
        assert_eq!(report.project[0].display_path, "AGENTS.md");
        assert!(report.project[0].truncated);
        assert_eq!(report.project[1].display_path, "crates/api/AGENTS.md");
        assert!(!report.project[1].truncated);
        assert!(report.project_total_bytes() <= PROJECT_INSTRUCTIONS_MAX_BYTES);

        // Local layer loaded cleanly after project chain
        let local = report.local.as_ref().expect("local layer loaded");
        assert!(!local.truncated);
        assert!(prompt.contains("LOCAL_OVERRIDE_RULE"));

        // Strict ordering: <user_instructions> < root <project_instructions> < nested <project_instructions> < <local_instructions>
        let p_user = prompt.find("<user_instructions").unwrap();
        let p_root = prompt.find("ROOT_RULE").unwrap();
        let p_nested = prompt.find("NESTED_RULE").unwrap();
        let p_local = prompt.find("<local_instructions").unwrap();
        assert!(p_user < p_root && p_root < p_nested && p_nested < p_local);
    }

    #[test]
    fn cleanroom_zero_byte_overhead_when_instructions_and_skills_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_root = tempfile::tempdir().unwrap();
        let web_dir = skills_root.path().join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(
            web_dir.join("SKILL.md"),
            "---\nname: web\ndescription: Browser CDP debugging via bkj-web\n---\n# web\n",
        )
        .unwrap();

        let model = ModelRef::parse("openai-codex/gpt-6.2-sol#medium").unwrap();
        let cfg = HarnessConfig::default();

        let mut c0 = RepoMapCache::default();
        let base = build_system_prompt(tmp.path(), &model, &cfg, &mut c0);

        // 1. Missing user instruction candidates + empty SkillIndex must be 100% byte-identical.
        let empty_skills = SkillIndex::discover_in_roots(&[tmp.path().join("missing-skills")]);
        assert!(empty_skills.is_empty());
        assert_eq!(empty_skills.format_prompt_index(1536), "");
        let mut c1 = RepoMapCache::default();
        let (with_empty, rep_empty) = build_system_prompt_with_context(
            tmp.path(),
            &model,
            &cfg,
            &mut c1,
            Some(&empty_skills),
            &[tmp.path().join("missing-user-agents.md")],
        );
        assert!(rep_empty.is_empty());
        assert_eq!(with_empty.as_bytes(), base.as_bytes());

        // 2. Non-empty SkillIndex & user instructions with toggles disabled must be byte-identical.
        let user_dir = tempfile::tempdir().unwrap();
        let user_file = user_dir.path().join("user-agents.md");
        std::fs::write(&user_file, "always speak Korean").unwrap();
        let populated = SkillIndex::discover_in_roots(&[skills_root.path().to_path_buf()]);
        assert!(!populated.is_empty());
        let mut disabled_cfg = cfg.clone();
        disabled_cfg.context.inject_skill_index = false;
        disabled_cfg.context.inject_user_instructions = false;
        let mut c2 = RepoMapCache::default();
        let (with_disabled, rep_disabled) = build_system_prompt_with_context(
            tmp.path(),
            &model,
            &disabled_cfg,
            &mut c2,
            Some(&populated),
            &[user_file],
        );
        assert!(rep_disabled.user.is_none());
        assert_eq!(with_disabled.as_bytes(), base.as_bytes());
    }

    #[test]
    fn injects_skill_index_from_temp_root_and_enforces_max_bytes_cap() {
        let workspace = tempfile::tempdir().unwrap();
        let skills_root = tempfile::tempdir().unwrap();

        let web_dir = skills_root.path().join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        let web_skill_path = web_dir.join("SKILL.md");
        std::fs::write(
            &web_skill_path,
            "---\nname: web\ndescription: WSL Windows Chrome CDP 제어 및 성능 측정\n---\n# web\n",
        )
        .unwrap();

        let skills = SkillIndex::discover_in_roots(&[skills_root.path().to_path_buf()]);
        let model = ModelRef::parse("openai-codex/gpt-6.2-sol#medium").unwrap();
        let cfg = HarnessConfig::default();
        let mut cache = RepoMapCache::default();

        let prompt = build_system_prompt_with_skills(
            workspace.path(),
            &model,
            &cfg,
            &mut cache,
            Some(&skills),
        );
        assert!(prompt.contains("<available_skills>"));
        assert!(prompt.contains("Load a skill ONLY when relevant by calling `read`"));
        assert!(prompt.contains("- web: WSL Windows Chrome CDP 제어 및 성능 측정"));
        assert!(prompt.contains(&web_skill_path.display().to_string()));
        assert!(prompt.contains("</available_skills>"));

        // Many skills with multi-byte UTF-8 descriptions must strictly obey `max_bytes`.
        for i in 0..40 {
            let dir = skills_root.path().join(format!("skill-{i:02}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!(
                    "---\nname: skill-{i:02}\ndescription: 한글 설명이 포함된 테스트 스킬 번호 {i:02} 디버깅 및 검증\n---\n"
                ),
            )
            .unwrap();
        }
        let many = SkillIndex::discover_in_roots(&[skills_root.path().to_path_buf()]);
        assert_eq!(many.format_prompt_index(0), "");
        for cap in [256usize, 512, 1536] {
            let rendered = many.format_prompt_index(cap);
            assert!(
                rendered.len() <= cap,
                "rendered bytes {} exceeded cap {cap}",
                rendered.len()
            );
            assert!(rendered.starts_with("<available_skills>"));
            assert!(rendered.ends_with("</available_skills>"));
        }
    }
}
