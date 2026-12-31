use anyhow::Result;
use baekji_protocol::ApprovalMode;
use baekji_tools::SandboxBackend;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowAlways,
    Deny,
}

#[derive(Debug)]
pub struct ApprovalRequest {
    pub tool_name: String,
    pub summary: String,
    pub reason: Option<String>,
    pub suggested_prefix: Option<String>,
    pub respond: oneshot::Sender<ApprovalDecision>,
}

/// Declarative prefix/glob permission rules loaded from `~/.config/baekji/permissions.yaml`
/// and optional workspace `.baekji/permissions.yaml`.
/// Evaluated per command segment (`deny` > `ask` > `allow`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRules {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub ask: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleMatch {
    None,
    Allow,
    Ask,
    Deny,
}

impl PermissionRules {
    pub fn default_user_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("baekji")
            .join("permissions.yaml")
    }

    pub fn repo_path(cwd: &Path) -> PathBuf {
        cwd.join(".baekji").join("permissions.yaml")
    }

    pub fn load_file(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)?;
        let parsed: Self = serde_yaml::from_str(&raw)?;
        Ok(parsed)
    }

    pub fn load_for_workspace(cwd: &Path) -> Self {
        let mut combined = Self::default();
        let user_path = Self::default_user_path();
        if user_path.is_file()
            && let Ok(u) = Self::load_file(&user_path)
        {
            combined.merge(u);
        }
        let repo_path = cwd.join(".baekji").join("permissions.yaml");
        if repo_path.is_file()
            && let Ok(r) = Self::load_file(&repo_path)
        {
            combined.merge(r);
        }
        combined
    }

    pub fn merge(&mut self, other: Self) {
        for p in other.allow {
            if !self.allow.contains(&p) {
                self.allow.push(p);
            }
        }
        for p in other.ask {
            if !self.ask.contains(&p) {
                self.ask.push(p);
            }
        }
        for p in other.deny {
            if !self.deny.contains(&p) {
                self.deny.push(p);
            }
        }
    }

    pub fn add_rule(&mut self, kind: &str, pattern: String) -> Result<bool> {
        let trimmed = pattern.trim().to_string();
        if trimmed.is_empty() {
            anyhow::bail!("permission pattern cannot be empty");
        }
        let target = match kind {
            "allow" => &mut self.allow,
            "ask" => &mut self.ask,
            "deny" => &mut self.deny,
            other => anyhow::bail!("unknown rule kind '{other}' (expected allow, ask, or deny)"),
        };
        if target.contains(&trimmed) {
            return Ok(false);
        }
        target.push(trimmed);
        Ok(true)
    }

    pub fn remove_rule(&mut self, pattern: &str) -> bool {
        let needle = pattern.trim();
        let before = self.allow.len() + self.ask.len() + self.deny.len();
        self.allow.retain(|p| p != needle);
        self.ask.retain(|p| p != needle);
        self.deny.retain(|p| p != needle);
        (self.allow.len() + self.ask.len() + self.deny.len()) < before
    }

    pub fn add_allow_pattern(&mut self, pattern: String) -> bool {
        self.add_rule("allow", pattern).unwrap_or(false)
    }

    pub fn persist_rule(path: &Path, kind: &str, pattern: &str) -> Result<bool> {
        let mut current = if path.is_file() {
            Self::load_file(path).unwrap_or_default()
        } else {
            Self::default()
        };
        let added = current.add_rule(kind, pattern.to_string())?;
        if !added {
            return Ok(false);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_yaml::to_string(&current)?)?;
        Ok(true)
    }

    pub fn persist_remove_rule(path: &Path, pattern: &str) -> Result<bool> {
        if !path.is_file() {
            return Ok(false);
        }
        let mut current = Self::load_file(path).unwrap_or_default();
        if !current.remove_rule(pattern) {
            return Ok(false);
        }
        fs::write(path, serde_yaml::to_string(&current)?)?;
        Ok(true)
    }

    pub fn persist_reset(path: &Path) -> Result<()> {
        if path.is_file() {
            fs::write(path, serde_yaml::to_string(&Self::default())?)?;
        }
        Ok(())
    }

    pub fn persist_allow_pattern(path: &Path, pattern: &str) -> Result<()> {
        let _ = Self::persist_rule(path, "allow", pattern)?;
        Ok(())
    }

    /// Evaluates a shell command against declarative `deny` / `ask` / `allow` rules.
    /// Compound commands are split into segments; `deny` wins on any segment,
    /// `ask` wins over `allow`, and `allow` requires every segment to match.
    pub fn evaluate_command(&self, raw_command: &str) -> RuleMatch {
        if self.allow.is_empty() && self.ask.is_empty() && self.deny.is_empty() {
            return RuleMatch::None;
        }
        let segments = split_command_segments_loose(raw_command);
        if segments.is_empty() {
            return RuleMatch::None;
        }
        for seg in &segments {
            if self.deny.iter().any(|p| glob_pattern_matches(p, seg)) {
                return RuleMatch::Deny;
            }
        }
        for seg in &segments {
            if self.ask.iter().any(|p| glob_pattern_matches(p, seg)) {
                return RuleMatch::Ask;
            }
        }
        if !self.allow.is_empty()
            && segments
                .iter()
                .all(|seg| self.allow.iter().any(|p| glob_pattern_matches(p, seg)))
        {
            return RuleMatch::Allow;
        }
        RuleMatch::None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BashExecPlan {
    /// Execute directly without OS sandbox and without prompting.
    RunUnsandboxed,
    /// Execute inside OS workspace-write sandbox with zero interactive prompt.
    RunSandboxed,
    /// Prompt the user BEFORE executing (high-impact / secret / Suggest-mode non-readonly).
    AskBeforeRun {
        reason: String,
        suggested_prefix: Option<String>,
    },
    /// Hard-denied by `permissions.yaml` `deny` rule.
    Deny(String),
}

#[derive(Debug, Default)]
pub struct ApprovalGate {
    mode: ApprovalMode,
    always_allowed_tools: HashSet<String>,
    rules: PermissionRules,
    persist_path: Option<PathBuf>,
    tx: Option<mpsc::UnboundedSender<ApprovalRequest>>,
}

impl ApprovalGate {
    pub fn new(mode: ApprovalMode) -> Self {
        Self {
            mode,
            always_allowed_tools: HashSet::new(),
            rules: PermissionRules::default(),
            persist_path: None,
            tx: None,
        }
    }

    pub fn with_workspace_rules(mut self, cwd: &Path) -> Self {
        self.rules = PermissionRules::load_for_workspace(cwd);
        self.persist_path = Some(PermissionRules::default_user_path());
        self
    }

    pub fn with_rules(mut self, rules: PermissionRules, persist_path: Option<PathBuf>) -> Self {
        self.rules = rules;
        self.persist_path = persist_path;
        self
    }

    pub fn mode(&self) -> ApprovalMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: ApprovalMode) {
        self.mode = mode;
        self.always_allowed_tools.clear();
    }

    /// Clears session-scoped temporary tool approvals ("allowed for session") while preserving
    /// the active approval mode and persisted `permissions.yaml` rules.
    pub fn clear_session_approvals(&mut self) {
        self.always_allowed_tools.clear();
    }

    pub fn rules(&self) -> &PermissionRules {
        &self.rules
    }

    pub fn add_rule(
        &mut self,
        cwd: &Path,
        kind: &str,
        pattern: &str,
        local: bool,
    ) -> Result<(bool, PathBuf)> {
        let path = if local {
            PermissionRules::repo_path(cwd)
        } else {
            self.persist_path
                .clone()
                .unwrap_or_else(PermissionRules::default_user_path)
        };
        let added = PermissionRules::persist_rule(&path, kind, pattern)?;
        let _ = self.rules.add_rule(kind, pattern.to_string())?;
        Ok((added, path))
    }

    fn reload_rules(&mut self, cwd: &Path) {
        let mut combined = PermissionRules::default();
        let user_path = self
            .persist_path
            .clone()
            .unwrap_or_else(PermissionRules::default_user_path);
        if user_path.is_file()
            && let Ok(u) = PermissionRules::load_file(&user_path)
        {
            combined.merge(u);
        }
        let repo_path = PermissionRules::repo_path(cwd);
        if repo_path.is_file()
            && let Ok(r) = PermissionRules::load_file(&repo_path)
        {
            combined.merge(r);
        }
        self.rules = combined;
    }

    pub fn remove_rule(
        &mut self,
        cwd: &Path,
        pattern: &str,
        local: bool,
    ) -> Result<(bool, PathBuf)> {
        let path = if local {
            PermissionRules::repo_path(cwd)
        } else {
            self.persist_path
                .clone()
                .unwrap_or_else(PermissionRules::default_user_path)
        };
        let removed_disk = PermissionRules::persist_remove_rule(&path, pattern)?;
        self.reload_rules(cwd);
        Ok((removed_disk, path))
    }

    pub fn reset_rules(&mut self, cwd: &Path, local: bool) -> Result<PathBuf> {
        let path = if local {
            PermissionRules::repo_path(cwd)
        } else {
            self.persist_path
                .clone()
                .unwrap_or_else(PermissionRules::default_user_path)
        };
        PermissionRules::persist_reset(&path)?;
        self.reload_rules(cwd);
        Ok(path)
    }

    pub fn set_sender(&mut self, tx: Option<mpsc::UnboundedSender<ApprovalRequest>>) {
        self.tx = tx;
    }

    pub fn has_interactive_sender(&self) -> bool {
        self.tx.is_some()
    }

    /// Evaluates non-bash tools (`apply_patch`, `read`, `grep`).
    pub fn needs_non_bash_approval(&self, tool_name: &str) -> bool {
        if self.always_allowed_tools.contains(tool_name) {
            return false;
        }
        matches!(
            (self.mode, tool_name),
            (ApprovalMode::Suggest, "apply_patch")
        )
    }

    /// Codex-style bash execution planner:
    /// - `AutoEdit` with an active OS sandbox runs almost everything inside the sandbox with
    ///   ZERO prompts, pre-prompting only high-impact/external/secret commands and escalating
    ///   only when the kernel actually blocks an operation.
    /// - Declarative `permissions.yaml` (`deny` > `ask` > `allow`) overrides defaults cleanly.
    pub fn plan_bash(&self, raw_command: &str, backend: SandboxBackend) -> BashExecPlan {
        let rule_match = self.rules.evaluate_command(raw_command);
        if rule_match == RuleMatch::Deny {
            return BashExecPlan::Deny("Blocked by `permissions.yaml` deny rule.".to_string());
        }

        if self.mode == ApprovalMode::FullAuto {
            return BashExecPlan::RunUnsandboxed;
        }

        if rule_match == RuleMatch::Ask {
            return BashExecPlan::AskBeforeRun {
                reason: "matched `permissions.yaml` ask rule".to_string(),
                suggested_prefix: suggest_command_prefix(raw_command),
            };
        }

        if mentions_secret_path(raw_command) {
            return BashExecPlan::AskBeforeRun {
                reason: "references protected secret/auth path".to_string(),
                suggested_prefix: None,
            };
        }

        if rule_match == RuleMatch::Allow {
            return BashExecPlan::RunUnsandboxed;
        }

        match self.mode {
            ApprovalMode::FullAuto => BashExecPlan::RunUnsandboxed,
            ApprovalMode::AutoEdit => {
                if let Some(reason) = pre_escalation_reason(raw_command, backend) {
                    return BashExecPlan::AskBeforeRun {
                        reason: reason.to_string(),
                        suggested_prefix: suggest_command_prefix(raw_command),
                    };
                }
                if backend.is_available() {
                    BashExecPlan::RunSandboxed
                } else if is_safe_local_verify_bash(raw_command) {
                    BashExecPlan::RunUnsandboxed
                } else {
                    BashExecPlan::AskBeforeRun {
                        reason: "OS sandbox unavailable on this host".to_string(),
                        suggested_prefix: suggest_command_prefix(raw_command),
                    }
                }
            }
            ApprovalMode::Suggest => {
                if is_safe_readonly_bash(raw_command) {
                    BashExecPlan::RunUnsandboxed
                } else {
                    BashExecPlan::AskBeforeRun {
                        reason: "suggest mode requires approval".to_string(),
                        suggested_prefix: suggest_command_prefix(raw_command),
                    }
                }
            }
        }
    }

    /// Requests interactive approval. If user chooses `AllowAlways`:
    /// - For `bash` with a `suggested_prefix`, persists `<prefix>` into `permissions.yaml`.
    /// - For non-bash tools (e.g. `apply_patch`), allows that tool for the rest of the session.
    pub async fn request_approval(
        &mut self,
        tool_name: &str,
        display_summary: &str,
        reason: Option<String>,
        suggested_prefix: Option<String>,
        cancel: CancellationToken,
    ) -> bool {
        let Some(tx) = &self.tx else {
            return true;
        };
        let (rtx, rrx) = oneshot::channel();
        if tx
            .send(ApprovalRequest {
                tool_name: tool_name.to_string(),
                summary: display_summary.to_string(),
                reason,
                suggested_prefix: suggested_prefix.clone(),
                respond: rtx,
            })
            .is_err()
        {
            return false;
        }
        let decision = tokio::select! {
            _ = cancel.cancelled() => ApprovalDecision::Deny,
            res = rrx => res.unwrap_or(ApprovalDecision::Deny),
        };
        match decision {
            ApprovalDecision::AllowOnce => true,
            ApprovalDecision::AllowAlways => {
                if tool_name == "bash" {
                    if let Some(prefix) = suggested_prefix {
                        self.rules.add_allow_pattern(prefix.clone());
                        if let Some(path) = &self.persist_path {
                            let _ = PermissionRules::persist_allow_pattern(path, &prefix);
                        }
                    }
                } else {
                    self.always_allowed_tools.insert(tool_name.to_string());
                }
                true
            }
            ApprovalDecision::Deny => false,
        }
    }
}

/// Extracts a safe, granular prefix pattern (e.g. `"git commit *"`, `"cargo add *"`, `"curl *"`)
/// for `[a] Always allow '<prefix>'`. Returns `None` for inherently dangerous wrappers (`rm`, `sudo`, `dd`, `sh`).
pub fn suggest_command_prefix(raw_command: &str) -> Option<String> {
    let segments = split_command_segments_loose(raw_command);
    // Pick the first non-trivial segment (skip leading `cd <dir>`).
    let target = segments
        .iter()
        .find(|s| {
            let toks = split_tokens(s);
            toks.first()
                .map(|t| t.rsplit('/').next().unwrap_or(t) != "cd")
                .unwrap_or(false)
        })
        .or_else(|| segments.first())?;

    let toks = split_tokens(target);
    let head = toks.first()?;
    let bin = head.rsplit('/').next().unwrap_or(head);
    if bin.is_empty()
        || matches!(
            bin,
            "rm" | "sudo"
                | "su"
                | "dd"
                | "mkfs"
                | "sh"
                | "bash"
                | "zsh"
                | "eval"
                | "exec"
                | "chmod"
                | "chown"
        )
    {
        return None;
    }

    const SUBCOMMAND_BINS: &[&str] = &[
        "git",
        "cargo",
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "docker",
        "kubectl",
        "gh",
        "uv",
        "pip",
        "pip3",
        "brew",
        "rustup",
        "go",
        "apt",
        "apt-get",
        "systemctl",
    ];
    if SUBCOMMAND_BINS.contains(&bin) {
        // Find first non-flag subcommand token (skip `-C <dir>` style pairs for git).
        let mut i = 1usize;
        while i < toks.len() {
            let t = toks[i];
            if bin == "git" && matches!(t, "-C" | "-c" | "--git-dir" | "--work-tree") {
                i += 2;
                continue;
            }
            if t.starts_with('-') {
                i += 1;
                continue;
            }
            // Do not suggest permanent always-allow for destructive git subcommands.
            if bin == "git" && matches!(t, "push" | "reset" | "clean" | "rebase") {
                return None;
            }
            return Some(format!("{bin} {t} *"));
        }
    }
    Some(format!("{bin} *"))
}

/// Checks whether a command is obviously high-impact or external so `AutoEdit` asks upfront
/// rather than wasting a sandboxed run that will fail or modify git history unexpectedly.
fn pre_escalation_reason(cmd: &str, backend: SandboxBackend) -> Option<&'static str> {
    let segments = split_command_segments_loose(cmd);
    for seg in &segments {
        let toks = split_tokens(seg);
        let Some(&head) = toks.first() else {
            continue;
        };
        let bin = head.rsplit('/').next().unwrap_or(head);
        let args = &toks[1..];
        match bin {
            "sudo" | "su" => return Some("privileged command"),
            "rm" if args
                .iter()
                .any(|a| a.starts_with('-') && (a.contains('r') || a.contains('R'))) =>
            {
                return Some("recursive deletion");
            }
            "git" => {
                if let Some(sub) = first_git_subcommand(args) {
                    if matches!(sub, "push" | "reset" | "clean" | "rebase") {
                        return Some("high-impact git history/remote operation");
                    }
                    if !backend.protects_dot_git_in_kernel() && !is_readonly_git(args) {
                        return Some("mutates .git repository state");
                    }
                }
            }
            "curl" | "wget" if !backend.blocks_network_in_kernel() => {
                return Some("outbound network request");
            }
            _ => {}
        }
    }
    None
}

fn first_git_subcommand<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i];
        if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(a);
    }
    None
}

fn mentions_secret_path(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    for bad in [
        "/.ssh",
        "/.aws",
        "/.gnupg",
        "/.kube",
        "auth.json",
        ".credentials",
        "id_rsa",
        "id_ed25519",
    ] {
        if lower.contains(bad) {
            return true;
        }
    }
    for tok in lower.split_whitespace() {
        let base = tok
            .trim_matches(['"', '\'', '(', ')', ';', ','])
            .rsplit('/')
            .next()
            .unwrap_or("");
        if (base == ".env" || base.starts_with(".env."))
            && !matches!(base, ".env.example" | ".env.sample" | ".env.template")
        {
            return true;
        }
    }
    false
}

/// Simple wildcard matcher (`*` matches 0+ chars). Trailing `" *"` matches both
/// `"git commit"` and `"git commit -m foo"` (OpenCode/Claude Code convention).
pub fn glob_pattern_matches(pattern: &str, text: &str) -> bool {
    let pat = pattern.trim();
    let txt = text.trim();
    if pat.is_empty() {
        return false;
    }
    if let Some(stem) = pat.strip_suffix(" *") {
        if txt == stem {
            return true;
        }
        if let Some(rest) = txt.strip_prefix(stem)
            && rest.starts_with(char::is_whitespace)
        {
            return true;
        }
    }
    wildcard_match(pat.as_bytes(), txt.as_bytes())
}

fn wildcard_match(pat: &[u8], txt: &[u8]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

/// Splits a shell command on `&&`, `||`, `;`, `|`, and `\n` outside quotes for rule/prefix
/// inspection without failing on harmless compound syntax.
fn split_command_segments_loose(cmd: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && !in_single && i + 1 < chars.len() {
            cur.push(ch);
            cur.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            cur.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur.push(ch);
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            let is_sep = if ch == ';' || ch == '\n' || ch == '\r' {
                Some(1)
            } else if ch == '&' && i + 1 < chars.len() && chars[i + 1] == '&' {
                Some(2)
            } else if ch == '|' {
                if i + 1 < chars.len() && chars[i + 1] == '|' {
                    Some(2)
                } else {
                    Some(1)
                }
            } else {
                None
            };
            if let Some(step) = is_sep {
                let s = cur.trim().to_string();
                if !s.is_empty() && !s.starts_with('#') {
                    segments.push(s);
                }
                cur.clear();
                i += step;
                continue;
            }
        }
        cur.push(ch);
        i += 1;
    }
    let last = cur.trim().to_string();
    if !last.is_empty() && !last.starts_with('#') {
        segments.push(last);
    }
    segments
}

/// Strictly splits compound commands (`&&`, `||`, `;`, `|`, `\n`) for `Suggest` mode and
/// non-sandbox fallback, rejecting redirects (`>`/`>>`/`<<`), command substitutions (`$(...)`/backticks),
/// background `&`, and secret file paths.
fn split_safe_shell_segments(cmd: &str) -> Option<Vec<String>> {
    let trimmed = cmd.trim();
    if trimmed.is_empty()
        || trimmed.contains("$(")
        || trimmed.contains('`')
        || trimmed.contains("<(")
        || trimmed.contains(">(")
        || trimmed.contains("<<")
        || mentions_secret_path(trimmed)
    {
        return None;
    }

    let cleaned = trimmed
        .replace("2>&1", " ")
        .replace("2>/dev/null", " ")
        .replace("2> /dev/null", " ");
    if cleaned.contains('>') {
        return None;
    }

    let mut segments = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = cleaned.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' && !in_double {
            in_single = !in_single;
            cur.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur.push(ch);
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if ch == '&' {
                if i + 1 < chars.len() && chars[i + 1] == '&' {
                    let s = cur.trim().to_string();
                    if s.is_empty() {
                        return None;
                    }
                    segments.push(s);
                    cur.clear();
                    i += 2;
                    continue;
                }
                return None;
            }
            if ch == '|' {
                let step = if i + 1 < chars.len() && chars[i + 1] == '|' {
                    2
                } else {
                    1
                };
                let s = cur.trim().to_string();
                if s.is_empty() {
                    return None;
                }
                segments.push(s);
                cur.clear();
                i += step;
                continue;
            }
            if ch == ';' || ch == '\n' || ch == '\r' {
                let s = cur.trim().to_string();
                if !s.is_empty() && !s.starts_with('#') {
                    segments.push(s);
                }
                cur.clear();
                i += 1;
                continue;
            }
        }
        cur.push(ch);
        i += 1;
    }
    if in_single || in_double {
        return None;
    }
    let last = cur.trim().to_string();
    if !last.is_empty() && !last.starts_with('#') {
        segments.push(last);
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments)
    }
}

/// Strictly read-only inspection check (used in `Suggest` mode and non-sandbox fallback).
pub fn is_safe_readonly_bash(cmd: &str) -> bool {
    let Some(segments) = split_safe_shell_segments(cmd) else {
        return false;
    };
    !segments.is_empty() && segments.iter().all(|seg| is_readonly_segment(seg))
}

/// Read-only + standard local test/lint/build check (used only when OS sandbox is unavailable).
pub fn is_safe_local_verify_bash(cmd: &str) -> bool {
    let Some(segments) = split_safe_shell_segments(cmd) else {
        return false;
    };
    !segments.is_empty()
        && segments
            .iter()
            .all(|seg| is_readonly_segment(seg) || is_local_verify_segment(seg))
}

fn split_tokens(seg: &str) -> Vec<&str> {
    let mut toks: Vec<&str> = seg.split_whitespace().collect();
    while let Some(first) = toks.first() {
        if let Some((k, _)) = first.split_once('=')
            && !k.is_empty()
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            let upper = k.to_ascii_uppercase();
            if upper == "PATH"
                || upper.starts_with("LD_")
                || upper.starts_with("DYLD_")
                || upper == "PYTHONPATH"
            {
                return Vec::new();
            }
            toks.remove(0);
        } else {
            break;
        }
    }
    toks
}

fn is_readonly_segment(seg: &str) -> bool {
    let toks = split_tokens(seg);
    let Some(&head) = toks.first() else {
        return false;
    };
    let bin = head.rsplit('/').next().unwrap_or(head);

    if matches!(
        bin,
        "cd" | "ls"
            | "ll"
            | "la"
            | "pwd"
            | "wc"
            | "head"
            | "tail"
            | "cat"
            | "nl"
            | "tac"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "grep"
            | "egrep"
            | "fgrep"
            | "rg"
            | "fd"
            | "tree"
            | "stat"
            | "file"
            | "which"
            | "dirname"
            | "basename"
            | "realpath"
            | "readlink"
            | "du"
            | "df"
            | "uname"
            | "date"
            | "whoami"
            | "id"
            | "echo"
            | "printf"
            | "true"
            | "false"
            | "jq"
    ) {
        return true;
    }

    if bin == "find" {
        return !toks.iter().any(|&t| {
            matches!(
                t,
                "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir" | "-fprint" | "-fls"
            )
        });
    }

    if bin == "sed" {
        return !toks
            .iter()
            .any(|&t| t == "-i" || t.starts_with("-i") || t.starts_with("--in-place"));
    }

    if bin == "awk" {
        let joined = seg.to_ascii_lowercase();
        return !joined.contains("system(") && !joined.contains("getline");
    }

    if bin == "git" {
        return is_readonly_git(&toks[1..]);
    }

    false
}

fn is_readonly_git(args: &[&str]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i];
        if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        let sub = a;
        let rest = &args[i + 1..];
        return match sub {
            "status" | "diff" | "log" | "show" | "rev-parse" | "ls-files" | "ls-tree" | "blame"
            | "describe" | "shortlog" | "grep" | "cat-file" | "merge-base" => true,
            "branch" => !rest
                .iter()
                .any(|&f| matches!(f, "-d" | "-D" | "-m" | "-M" | "-f" | "-c" | "-C")),
            "tag" => {
                rest.is_empty()
                    || (rest
                        .iter()
                        .all(|&f| f == "-l" || f == "--list" || !f.starts_with('-'))
                        && rest.iter().any(|&f| f == "-l" || f == "--list"))
            }
            "remote" => rest.is_empty() || rest == ["-v"] || rest == ["--verbose"],
            _ => false,
        };
    }
    false
}

fn is_local_verify_segment(seg: &str) -> bool {
    let toks = split_tokens(seg);
    let Some(&head) = toks.first() else {
        return false;
    };
    let bin = head.rsplit('/').next().unwrap_or(head);
    let args = &toks[1..];

    match bin {
        "cargo" => {
            matches!(
                args.first().copied(),
                Some("test" | "check" | "clippy" | "build" | "metadata" | "tree" | "--version")
            ) || (args.first().copied() == Some("fmt") && args.contains(&"--check"))
        }
        "rustc" => args.first().copied() == Some("--version"),
        "pytest" | "ruff" | "mypy" | "flake8" | "pyright" | "vitest" | "jest" | "tsc"
        | "eslint" => {
            if bin == "ruff" {
                matches!(args.first().copied(), Some("check" | "format"))
                    && (args.first().copied() == Some("check")
                        || args.iter().any(|&a| a == "--check" || a == "--diff"))
            } else {
                true
            }
        }
        "python" | "python3" => {
            args.len() >= 2
                && args[0] == "-m"
                && matches!(
                    args[1],
                    "pytest" | "unittest" | "py_compile" | "mypy" | "ruff" | "flake8"
                )
        }
        "uv" => {
            args.first().copied() == Some("run")
                && args.get(1).is_some_and(|&s| {
                    matches!(s, "pytest" | "ruff" | "mypy" | "python" | "python3")
                })
                && if matches!(args.get(1).copied(), Some("python" | "python3")) {
                    args.get(2).copied() == Some("-m")
                        && matches!(args.get(3).copied(), Some("pytest" | "unittest"))
                } else {
                    true
                }
        }
        "npm" | "pnpm" | "yarn" | "bun" => match args.first().copied() {
            Some("test") => true,
            Some("run") => matches!(
                args.get(1).copied(),
                Some("test" | "lint" | "typecheck" | "check" | "build" | "format:check")
            ),
            Some("lint" | "typecheck" | "check" | "build") if bin != "npm" => true,
            _ => false,
        },
        "go" => matches!(
            args.first().copied(),
            Some("test" | "vet" | "build" | "list" | "version")
        ),
        "make" => matches!(
            args.first().copied(),
            Some("test" | "check" | "lint" | "build")
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn codex_style_auto_edit_runs_workspace_commands_sandboxed_and_learns_prefixes() {
        let tmp = tempfile::tempdir().unwrap();
        let perm_file = tmp.path().join("permissions.yaml");
        let mut gate = ApprovalGate::new(ApprovalMode::AutoEdit)
            .with_rules(PermissionRules::default(), Some(perm_file.clone()));

        // Under OS sandbox (bwrap), arbitrary workspace commands run sandboxed with ZERO prompts!
        assert_eq!(
            gate.plan_bash(
                "cd src && cat a.rs; cat b.rs || true",
                SandboxBackend::Bwrap
            ),
            BashExecPlan::RunSandboxed
        );
        assert_eq!(
            gate.plan_bash("python3 -c 'print(1+1)'", SandboxBackend::Bwrap),
            BashExecPlan::RunSandboxed
        );
        assert_eq!(
            gate.plan_bash("cargo test --workspace", SandboxBackend::Bwrap),
            BashExecPlan::RunSandboxed
        );

        // High-impact external/secret commands still prompt upfront
        assert!(matches!(
            gate.plan_bash("git push origin main", SandboxBackend::Bwrap),
            BashExecPlan::AskBeforeRun {
                suggested_prefix: None,
                ..
            }
        ));
        assert!(matches!(
            gate.plan_bash("rm -rf /tmp/x", SandboxBackend::Bwrap),
            BashExecPlan::AskBeforeRun {
                suggested_prefix: None,
                ..
            }
        ));
        assert!(matches!(
            gate.plan_bash("cat .env", SandboxBackend::Bwrap),
            BashExecPlan::AskBeforeRun {
                suggested_prefix: None,
                ..
            }
        ));

        // Landlock fallback (no kernel .git hole) prompts on mutating git commit
        assert!(matches!(
            gate.plan_bash("git commit -m 'hi'", SandboxBackend::Landlock),
            BashExecPlan::AskBeforeRun {
                suggested_prefix: Some(ref p),
                ..
            } if p == "git commit *"
        ));

        // Approving with AllowAlways persists ONLY the granular prefix (`git commit *`)!
        let (tx, mut rx) = mpsc::unbounded_channel();
        gate.set_sender(Some(tx));
        let h = tokio::spawn(async move {
            let req = rx.recv().await.unwrap();
            assert_eq!(req.suggested_prefix.as_deref(), Some("git commit *"));
            let _ = req.respond.send(ApprovalDecision::AllowAlways);
        });
        assert!(
            gate.request_approval(
                "bash",
                "git commit -m 'hi'",
                Some("sandbox blocked".into()),
                suggest_command_prefix("git commit -m 'hi'"),
                CancellationToken::new(),
            )
            .await
        );
        h.await.unwrap();

        // Now `git commit ...` runs unsandboxed directly, while `npm install` does NOT!
        assert_eq!(
            gate.plan_bash("git commit -m 'second'", SandboxBackend::Landlock),
            BashExecPlan::RunUnsandboxed
        );
        assert!(perm_file.is_file());
        let reloaded = PermissionRules::load_file(&perm_file).unwrap();
        assert!(reloaded.allow.contains(&"git commit *".to_string()));
        assert_eq!(
            gate.plan_bash("npm install evil", SandboxBackend::None),
            BashExecPlan::AskBeforeRun {
                reason: "OS sandbox unavailable on this host".into(),
                suggested_prefix: Some("npm install *".into()),
            }
        );

        // Suggest mode allows compound read-only (`;`, `||`, `cd`, multi-line) without prompting
        gate.set_mode(ApprovalMode::Suggest);
        assert_eq!(
            gate.plan_bash(
                "cd src && cat a.rs; cat b.rs || true",
                SandboxBackend::Bwrap
            ),
            BashExecPlan::RunUnsandboxed
        );
        assert!(gate.needs_non_bash_approval("apply_patch"));
    }

    #[test]
    fn declarative_deny_and_ask_rules_take_precedence() {
        let rules = PermissionRules {
            allow: vec!["git *".into(), "cargo *".into()],
            ask: vec!["git commit *".into()],
            deny: vec!["git push *".into()],
        };
        assert_eq!(rules.evaluate_command("git status"), RuleMatch::Allow);
        assert_eq!(rules.evaluate_command("git commit -m ok"), RuleMatch::Ask);
        assert_eq!(
            rules.evaluate_command("git status && git push origin main"),
            RuleMatch::Deny
        );
    }

    #[test]
    fn permission_rules_crud_and_reset_persist_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let global_path = tmp.path().join("global-permissions.yaml");
        let repo_cwd = tmp.path().join("repo");
        std::fs::create_dir_all(&repo_cwd).unwrap();

        let mut gate = ApprovalGate::new(ApprovalMode::AutoEdit)
            .with_rules(PermissionRules::default(), Some(global_path.clone()));

        let (added, path) = gate
            .add_rule(&repo_cwd, "allow", "npm test *", false)
            .unwrap();
        assert!(added);
        assert_eq!(path, global_path);
        assert_eq!(
            gate.rules().evaluate_command("npm test --watch"),
            RuleMatch::Allow
        );

        let (added_local, local_path) = gate
            .add_rule(&repo_cwd, "deny", "git push *", true)
            .unwrap();
        assert!(added_local);
        assert_eq!(local_path, PermissionRules::repo_path(&repo_cwd));
        assert_eq!(
            gate.rules().evaluate_command("git push origin main"),
            RuleMatch::Deny
        );

        let (removed, _) = gate.remove_rule(&repo_cwd, "npm test *", false).unwrap();
        assert!(removed);
        assert_eq!(
            gate.rules().evaluate_command("npm test --watch"),
            RuleMatch::None
        );

        gate.reset_rules(&repo_cwd, true).unwrap();
        let cleared = PermissionRules::load_file(&local_path).unwrap();
        assert!(cleared.allow.is_empty() && cleared.ask.is_empty() && cleared.deny.is_empty());
        assert_eq!(
            gate.rules().evaluate_command("git push origin main"),
            RuleMatch::None
        );
    }
}
