use baekji_protocol::{HookRule, HooksConfig};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default, Clone)]
pub struct HookRunner {
    config: HooksConfig,
}

impl HookRunner {
    pub fn new(config: HooksConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &HooksConfig {
        &self.config
    }

    /// Runs matching `pre_tool` hooks before executing a mutating/shell tool.
    /// Returns `Some(reason)` if a hook exits non-zero (blocking the tool call),
    /// or `None` if all matching hooks succeed (or none match).
    pub async fn run_pre_tool(
        &self,
        cwd: &Path,
        tool_name: &str,
        summary: &str,
        cancel: CancellationToken,
    ) -> Option<String> {
        if self.config.pre_tool.is_empty() {
            return None;
        }
        for rule in &self.config.pre_tool {
            if !tool_matches(rule.tool.as_deref(), tool_name) {
                continue;
            }
            let (code, output) = run_hook_command(
                cwd,
                rule,
                &[
                    ("BAEKJI_HOOK_EVENT", "pre_tool"),
                    ("BAEKJI_TOOL_NAME", tool_name),
                    ("BAEKJI_TOOL_SUMMARY", summary),
                    ("AH_HOOK_EVENT", "pre_tool"),
                    ("AH_TOOL_NAME", tool_name),
                    ("AH_TOOL_SUMMARY", summary),
                ],
                cancel.clone(),
            )
            .await;
            if code != 0 {
                let detail = summarize_hook_output(&output);
                return Some(format!(
                    "[hook:pre_tool blocked `{tool_name}` (exit={code})] {detail}"
                ));
            }
        }
        None
    }

    /// Runs matching `post_edit` hooks after a successful `apply_patch`.
    /// Returns concise status/warning lines to append to the tool result and a flag
    /// indicating whether at least one hook ran (so `ReadCache` can be invalidated).
    pub async fn run_post_edit(
        &self,
        cwd: &Path,
        changed_paths: &[String],
        cancel: CancellationToken,
    ) -> (Vec<String>, bool) {
        if self.config.post_edit.is_empty() || changed_paths.is_empty() {
            return (Vec::new(), false);
        }
        let joined_files = changed_paths.join("\n");
        let mut notes = Vec::new();
        let mut any_ran = false;

        for rule in &self.config.post_edit {
            if !tool_matches(rule.tool.as_deref(), "apply_patch") {
                continue;
            }
            let targets: Vec<Option<&str>> = match rule.path_glob.as_deref() {
                Some(pat) if !pat.trim().is_empty() => changed_paths
                    .iter()
                    .filter(|p| glob_matches(pat.trim(), p))
                    .map(|p| Some(p.as_str()))
                    .collect(),
                _ => vec![None],
            };
            for target in targets {
                any_ran = true;
                let mut envs = vec![
                    ("BAEKJI_HOOK_EVENT", "post_edit"),
                    ("BAEKJI_TOOL_NAME", "apply_patch"),
                    ("BAEKJI_CHANGED_FILES", joined_files.as_str()),
                    ("AH_HOOK_EVENT", "post_edit"),
                    ("AH_TOOL_NAME", "apply_patch"),
                    ("AH_CHANGED_FILES", joined_files.as_str()),
                ];
                if let Some(p) = target {
                    envs.push(("BAEKJI_TARGET_PATH", p));
                    envs.push(("AH_TARGET_PATH", p));
                }
                let (code, output) = run_hook_command(cwd, rule, &envs, cancel.clone()).await;
                let detail = summarize_hook_output(&output);
                if code != 0 {
                    let target_tag = target.map(|t| format!(" on `{t}`")).unwrap_or_default();
                    notes.push(format!(
                        "[hook:post_edit failed (exit={code}){target_tag}] {detail}"
                    ));
                } else if !detail.is_empty() {
                    notes.push(format!("[hook:post_edit ok] {detail}"));
                }
            }
        }
        (notes, any_ran)
    }
}

fn is_secret_env_var(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_TOKEN")
        || upper.ends_with("_ACCESS_TOKEN")
        || upper.ends_with("_AUTH_TOKEN")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.contains("SECRET")
        || upper.contains("CREDENTIAL")
        || matches!(
            upper.as_str(),
            "AWS_ACCESS_KEY_ID"
                | "AWS_SECRET_ACCESS_KEY"
                | "AWS_SESSION_TOKEN"
                | "GITHUB_TOKEN"
                | "GH_TOKEN"
                | "NPM_TOKEN"
                | "CARGO_REGISTRY_TOKEN"
        )
}

async fn run_hook_command(
    cwd: &Path,
    rule: &HookRule,
    envs: &[(&str, &str)],
    cancel: CancellationToken,
) -> (i32, String) {
    let timeout = Duration::from_secs(rule.timeout_sec.clamp(1, 120));
    let mut cmd = Command::new("bash");
    cmd.args(["-c", &rule.command])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, _) in std::env::vars() {
        if is_secret_env_var(&k) {
            cmd.env_remove(&k);
        }
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (127, format!("failed to spawn hook: {e}")),
    };

    tokio::select! {
        _ = cancel.cancelled() => (130, "hook cancelled".to_string()),
        res = tokio::time::timeout(timeout, child.wait_with_output()) => match res {
            Ok(Ok(out)) => {
                let code = out.status.code().unwrap_or(1);
                let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
                let stderr = String::from_utf8_lossy(&out.stderr);
                if !stderr.trim().is_empty() {
                    if !combined.is_empty() && !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                    combined.push_str(&stderr);
                }
                (code, combined)
            }
            Ok(Err(e)) => (1, format!("hook I/O error: {e}")),
            Err(_) => (124, format!("hook timed out after {}s", timeout.as_secs())),
        }
    }
}

fn tool_matches(filter: Option<&str>, tool_name: &str) -> bool {
    match filter.map(str::trim) {
        None | Some("") | Some("*") => true,
        Some(f) => f.eq_ignore_ascii_case(tool_name),
    }
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn summarize_hook_output(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let clipped: String = trimmed.chars().take(400).collect();
    if trimmed.chars().count() > 400 {
        format!("{clipped}…")
    } else {
        clipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blocks_pre_tool_on_nonzero_and_runs_matching_post_edit_glob() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = HooksConfig {
            pre_tool: vec![HookRule {
                tool: Some("bash".into()),
                path_glob: None,
                command: "echo 'blocked by policy' >&2; exit 2".into(),
                timeout_sec: 10,
            }],
            post_edit: vec![HookRule {
                tool: None,
                path_glob: Some("*.rs".into()),
                command: "echo formatted:$AH_TARGET_PATH".into(),
                timeout_sec: 10,
            }],
        };
        let runner = HookRunner::new(cfg);

        // `apply_patch` is unaffected by `tool: bash` pre_tool rule
        assert!(
            runner
                .run_pre_tool(
                    tmp.path(),
                    "apply_patch",
                    "src/lib.rs",
                    CancellationToken::new()
                )
                .await
                .is_none()
        );
        // `bash` is blocked with stderr detail
        let blocked = runner
            .run_pre_tool(tmp.path(), "bash", "echo hi", CancellationToken::new())
            .await
            .expect("bash should be blocked");
        assert!(blocked.contains("exit=2"));
        assert!(blocked.contains("blocked by policy"));

        // `post_edit` matches only `*.rs`, skipping `README.md`
        let (notes, ran) = runner
            .run_post_edit(
                tmp.path(),
                &["src/main.rs".into(), "README.md".into()],
                CancellationToken::new(),
            )
            .await;
        assert!(ran);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("formatted:src/main.rs"));
    }

    #[test]
    fn identifies_secret_env_vars_for_hook_scrubbing() {
        assert!(is_secret_env_var("OPENAI_API_KEY"));
        assert!(is_secret_env_var("BAEKJI_HARBOR_API_KEY"));
        assert!(is_secret_env_var("ANTHROPIC_API_KEY"));
        assert!(is_secret_env_var("GH_TOKEN"));
        assert!(is_secret_env_var("AWS_SECRET_ACCESS_KEY"));
        assert!(!is_secret_env_var("PATH"));
        assert!(!is_secret_env_var("HOME"));
        assert!(!is_secret_env_var("BAEKJI_HOOK_EVENT"));
        assert!(!is_secret_env_var("BAEKJI_TARGET_PATH"));
    }
}
