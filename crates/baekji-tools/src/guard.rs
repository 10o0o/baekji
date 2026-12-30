use anyhow::{Result, bail};
use regex::Regex;
use std::path::Path;
use std::sync::OnceLock;

const PROTECTED_HOME_SEGMENTS: &[&str] = &[
    "/.ssh/",
    "/.gnupg/",
    "/.aws/",
    "/.kube/",
    "/.pi/agent/auth.json",
    "/.codex/auth.json",
    "/.claude/.credentials",
    "/.config/baekji/auth.json",
    "/.config/agent-harness/auth.json",
    "/.secrets/",
];

const DOC_ONLY_EXTS: &[&str] = &["md", "txt", "rst", "adoc"];

pub fn is_protected_secret_path(full_path: &Path, allow_templates: &[String]) -> bool {
    let normalized = full_path.to_string_lossy().replace('\\', "/");
    if let Some(base) = full_path.file_name().and_then(|s| s.to_str()) {
        let is_env = base == ".env" || base.starts_with(".env.");
        if is_env && !allow_templates.iter().any(|t| t == base) {
            return true;
        }
    }
    for seg in PROTECTED_HOME_SEGMENTS {
        if normalized.contains(seg) || normalized.ends_with(seg.trim_end_matches('/')) {
            return true;
        }
    }
    false
}

pub fn assert_readable_target(
    raw_path: &str,
    full_path: &Path,
    allow_templates: &[String],
) -> Result<()> {
    if is_protected_secret_path(full_path, allow_templates) {
        bail!(
            "Blocked read of protected secret/auth path '{raw_path}'. Inspect .env.example or ask the user to manage credentials directly."
        );
    }
    Ok(())
}

pub fn assert_writable_target(
    raw_path: &str,
    full_path: &Path,
    allow_templates: &[String],
) -> Result<()> {
    if is_protected_secret_path(full_path, allow_templates) {
        bail!("Blocked write to protected secret/auth path '{raw_path}'.");
    }
    let normalized = full_path.to_string_lossy().replace('\\', "/");
    if normalized.contains("/.git/") || normalized.ends_with("/.git") {
        bail!("Blocked write to protected git metadata path '{raw_path}'.");
    }
    if normalized.contains("/node_modules/") {
        bail!("Blocked write inside 'node_modules/' ('{raw_path}').");
    }
    Ok(())
}

pub fn is_verifiable_code_path(raw_path: &str) -> bool {
    let p = Path::new(raw_path.trim());
    if raw_path.trim().is_empty() {
        return false;
    }
    match p.extension().and_then(|e| e.to_str()) {
        Some(ext) => !DOC_ONLY_EXTS.contains(&ext.to_ascii_lowercase().as_str()),
        None => true,
    }
}

/// 0ms destructive command guard matching `pi-lean v1.5` invariants.
pub fn check_destructive_command(command: &str) -> Option<&'static str> {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let list = PATTERNS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?i)\brm\s+-[a-z]*r[a-z]*f[a-z]*\s+/(?:\s|$|\*)").unwrap(),
                "Blocked destructive recursive root deletion (`rm -rf /`).",
            ),
            (
                Regex::new(r"(?i)\brm\s+-[a-z]*f[a-z]*r[a-z]*\s+/(?:\s|$|\*)").unwrap(),
                "Blocked destructive recursive root deletion (`rm -fr /`).",
            ),
            (
                Regex::new(r"(?i)\bgit\s+reset\s+--hard\b").unwrap(),
                "Blocked destructive `git reset --hard` (risk of irreversible worktree loss).",
            ),
            (
                Regex::new(r"(?i)\bgit\s+push\b[^\n]*\s(?:--force|-f)\b").unwrap(),
                "Blocked destructive force push (`git push --force`).",
            ),
            (
                Regex::new(r"(?i)\bdocker\s+system\s+prune\b[^\n]*(?:-a|--all)\b").unwrap(),
                "Blocked global `docker system prune -a` (protects host containers/images).",
            ),
            (
                Regex::new(r"(?i)\b(?:mkfs(?:\.[a-z0-9]+)?|shutdown|reboot|poweroff)\b").unwrap(),
                "Blocked destructive system/filesystem command.",
            ),
            (
                Regex::new(r"(?i)\bdd\s+if=[^\n]*\bof=/dev/").unwrap(),
                "Blocked raw block-device write (`dd of=/dev/...`).",
            ),
            (
                Regex::new(r":\(\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;\s*:").unwrap(),
                "Blocked shell fork bomb.",
            ),
        ]
    });
    for (re, msg) in list {
        if re.is_match(command) {
            return Some(msg);
        }
    }
    None
}

pub fn is_test_or_verify_command(command: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:pytest|py\.test|unittest|cargo\s+(?:test|check|clippy)|go\s+(?:test|vet|build)|npm\s+test|pnpm\s+test|yarn\s+test|vitest|jest|node\s+--test|ruff\s+check|mypy|tsc\b|live-test-exec|tbench-exec)\b",
        )
        .unwrap()
    });
    re.is_match(command)
}

/// Strict allowlist for Shadow Verification speculative prefetch:
/// permits ONLY read-only test/lint/typecheck runners and explicitly excludes
/// workspace-mutating build/install commands (`pip install`, `setup.py`, `cargo build`, etc.).
pub fn is_readonly_shadow_test_command(command: &str) -> bool {
    static ALLOW: OnceLock<Regex> = OnceLock::new();
    static DENY: OnceLock<Regex> = OnceLock::new();
    let allow = ALLOW.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:pytest|py\.test|python3?\s+-m\s+unittest|vitest|jest|pnpm\s+(?:--filter\s+\S+\s+)?test|npm\s+test|cargo\s+(?:test|check|clippy)|go\s+test|node\s+--test|tsc\s+--noEmit|ruff\s+check)\b",
        )
        .unwrap()
    });
    let deny = DENY.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\bpip\s+install\b|\bsetup\.py\b|\buv\s+(?:pip|sync)\b|\bnpm\s+install\b|\bpnpm\s+install\b|\bgit\s+(?:add|commit|checkout|reset|clean)\b|\brm\s+|\bmv\s+|\bcp\s+|>>|>\s*[^&/]|-u\b|--update-snapshots\b)",
        )
        .unwrap()
    });
    allow.is_match(command) && !deny.is_match(command)
}

/// Applies Linux Landlock filesystem confinement when explicitly opted in via `sandbox.enable_landlock`.
pub fn apply_landlock_if_enabled(enabled: bool, workspace_root: &Path) -> Result<String> {
    if !enabled {
        return Ok("landlock: disabled".to_string());
    }
    #[cfg(target_os = "linux")]
    {
        use landlock::{
            ABI, Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
            RulesetStatus,
        };
        let abi = ABI::V3;
        let read_all = AccessFs::from_read(abi);
        let full_rw = AccessFs::from_all(abi);
        let mut ruleset = Ruleset::default().handle_access(full_rw)?.create()?;
        for ro_dir in ["/usr", "/bin", "/lib", "/lib64", "/etc", "/proc"] {
            if let Ok(fd) = PathFd::new(ro_dir) {
                ruleset = ruleset.add_rule(PathBeneath::new(fd, read_all))?;
            }
        }
        for rw_dir in [workspace_root, Path::new("/tmp")] {
            if let Ok(fd) = PathFd::new(rw_dir) {
                ruleset = ruleset.add_rule(PathBeneath::new(fd, full_rw))?;
            }
        }
        let status = ruleset.restrict_self()?;
        let label = match status.ruleset {
            RulesetStatus::FullyEnforced => "fully_enforced",
            RulesetStatus::PartiallyEnforced => "partially_enforced",
            RulesetStatus::NotEnforced => "not_enforced_by_kernel",
        };
        Ok(format!("landlock: {label}"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = workspace_root;
        Ok("landlock: unsupported_os".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_secrets_and_allows_templates() {
        let templates = vec![".env.example".to_string()];
        assert!(assert_readable_target(".env", Path::new("/repo/.env"), &templates).is_err());
        assert!(
            assert_readable_target(".env.local", Path::new("/repo/.env.local"), &templates)
                .is_err()
        );
        assert!(
            assert_readable_target(
                "~/.pi/agent/auth.json",
                Path::new("/home/u/.pi/agent/auth.json"),
                &templates
            )
            .is_err()
        );
        assert!(
            assert_readable_target(".env.example", Path::new("/repo/.env.example"), &templates)
                .is_ok()
        );
    }

    #[test]
    fn blocks_destructive_commands_and_filters_shadow_tests() {
        assert!(check_destructive_command("rm -rf /").is_some());
        assert!(check_destructive_command("git reset --hard HEAD~1").is_some());
        assert!(check_destructive_command("docker system prune -a").is_some());
        assert!(check_destructive_command("pytest -q tests/").is_none());

        assert!(is_readonly_shadow_test_command(
            "pytest -q tests/test_core.py"
        ));
        assert!(is_readonly_shadow_test_command(
            "python3 -m unittest discover -s .tests"
        ));
        assert!(!is_readonly_shadow_test_command(
            "python -m pip install --no-build-isolation . && pytest"
        ));
        assert!(!is_readonly_shadow_test_command("vitest -u"));
    }
}
