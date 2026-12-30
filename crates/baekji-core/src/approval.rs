use baekji_protocol::ApprovalMode;
use std::collections::HashSet;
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
    pub respond: oneshot::Sender<ApprovalDecision>,
}

#[derive(Debug, Default)]
pub struct ApprovalGate {
    mode: ApprovalMode,
    always_allowed: HashSet<String>,
    tx: Option<mpsc::UnboundedSender<ApprovalRequest>>,
}

impl ApprovalGate {
    pub fn new(mode: ApprovalMode) -> Self {
        Self {
            mode,
            always_allowed: HashSet::new(),
            tx: None,
        }
    }

    pub fn mode(&self) -> ApprovalMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: ApprovalMode) {
        self.mode = mode;
        self.always_allowed.clear();
    }

    pub fn set_sender(&mut self, tx: Option<mpsc::UnboundedSender<ApprovalRequest>>) {
        self.tx = tx;
    }

    /// Evaluates whether a tool call requires interactive user approval under the active mode.
    /// `raw_command` MUST be the full untruncated bash command when `tool_name == "bash"`.
    pub fn needs_approval(&self, tool_name: &str, raw_command: &str) -> bool {
        if self.always_allowed.contains(tool_name) {
            return false;
        }
        match self.mode {
            ApprovalMode::FullAuto => false,
            ApprovalMode::AutoEdit => {
                tool_name == "bash" && !is_safe_local_verify_bash(raw_command)
            }
            ApprovalMode::Suggest => match tool_name {
                "apply_patch" => true,
                "bash" => !is_safe_readonly_bash(raw_command),
                _ => false,
            },
        }
    }

    /// Requests interactive approval if required by the active `ApprovalMode`.
    /// Returns `true` if approved, `false` if denied or cancelled.
    pub async fn check(
        &mut self,
        tool_name: &str,
        raw_command: &str,
        display_summary: &str,
        cancel: CancellationToken,
    ) -> bool {
        if !self.needs_approval(tool_name, raw_command) {
            return true;
        }
        let Some(tx) = &self.tx else {
            return true;
        };
        let (rtx, rrx) = oneshot::channel();
        if tx
            .send(ApprovalRequest {
                tool_name: tool_name.to_string(),
                summary: display_summary.to_string(),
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
                self.always_allowed.insert(tool_name.to_string());
                true
            }
            ApprovalDecision::Deny => false,
        }
    }
}

/// Returns true iff every segment of `cmd` is strictly read-only inspection (no redirections,
/// command substitutions, secret file paths, or mutating flags).
pub fn is_safe_readonly_bash(cmd: &str) -> bool {
    let Some(segments) = split_safe_shell_segments(cmd) else {
        return false;
    };
    !segments.is_empty() && segments.iter().all(|seg| is_readonly_segment(seg))
}

/// Returns true iff every segment of `cmd` is either read-only inspection or a standard
/// local test/lint/typecheck/build verification command (Codex-style workspace-local safety).
pub fn is_safe_local_verify_bash(cmd: &str) -> bool {
    let Some(segments) = split_safe_shell_segments(cmd) else {
        return false;
    };
    !segments.is_empty()
        && segments
            .iter()
            .all(|seg| is_readonly_segment(seg) || is_local_verify_segment(seg))
}

/// Splits a shell command by `&&` and `|` only when no dangerous shell constructs exist
/// (blocks redirections `>`/`>>`, command substitution `$(...)`/backticks, `;`, newlines, `&`,
/// and secret file mentions). Allows benign `2>&1` and `2>/dev/null`.
fn split_safe_shell_segments(cmd: &str) -> Option<Vec<String>> {
    let trimmed = cmd.trim();
    if trimmed.is_empty()
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || trimmed.contains("$(")
        || trimmed.contains('`')
        || trimmed.contains("; ")
        || trimmed.contains(';')
        || trimmed.contains("<(")
        || trimmed.contains(">(")
    {
        return None;
    }

    // Never auto-approve commands referencing secret files.
    let lower = trimmed.to_ascii_lowercase();
    for bad in [
        "/.ssh",
        "/.aws",
        "/.gnupg",
        "auth.json",
        ".credentials",
        "id_rsa",
        "id_ed25519",
    ] {
        if lower.contains(bad) {
            return None;
        }
    }
    for tok in lower.split_whitespace() {
        let base = tok
            .trim_matches(['"', '\'', '(', ')'])
            .rsplit('/')
            .next()
            .unwrap_or("");
        if (base == ".env" || base.starts_with(".env."))
            && !matches!(base, ".env.example" | ".env.sample" | ".env.template")
        {
            return None;
        }
    }

    // Strip benign stderr-only redirects before checking for any remaining `>` / `&`.
    let cleaned = trimmed
        .replace("2>&1", " ")
        .replace("2>/dev/null", " ")
        .replace("2> /dev/null", " ");
    if cleaned.contains('>') {
        return None;
    }

    // Split on `&&` and `|`, rejecting standalone `&` (background) or `||`.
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
                if i + 1 < chars.len() && chars[i + 1] == '|' {
                    return None;
                }
                let s = cur.trim().to_string();
                if s.is_empty() {
                    return None;
                }
                segments.push(s);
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
    if last.is_empty() {
        return None;
    }
    segments.push(last);
    Some(segments)
}

fn split_tokens(seg: &str) -> Vec<&str> {
    let mut toks: Vec<&str> = seg.split_whitespace().collect();
    // Skip benign leading `KEY=VALUE` env overrides (block PATH / LD_* tampering).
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
        "ls" | "ll"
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
                    || rest
                        .iter()
                        .all(|&f| f == "-l" || f == "--list" || !f.starts_with('-'))
                        && rest.iter().any(|&f| f == "-l" || f == "--list")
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
    async fn enforces_modes_and_caches_allow_always() {
        let mut gate = ApprovalGate::new(ApprovalMode::AutoEdit);
        assert!(!gate.needs_approval("read", ""));
        assert!(!gate.needs_approval("apply_patch", ""));
        // Read-only and local verify commands auto-pass in AutoEdit
        assert!(!gate.needs_approval("bash", "git status"));
        assert!(!gate.needs_approval("bash", "ls -la | head -n 20"));
        assert!(!gate.needs_approval("bash", "cargo test --workspace"));
        assert!(!gate.needs_approval("bash", "pytest -q && cargo clippy"));
        // Mutating / external / secret / chained-unsafe commands MUST require approval
        assert!(gate.needs_approval("bash", "rm -rf /tmp/x"));
        assert!(gate.needs_approval("bash", "git commit -m 'hi'"));
        assert!(gate.needs_approval("bash", "git push origin main"));
        assert!(gate.needs_approval("bash", "cargo test && rm -rf /tmp/x"));
        assert!(gate.needs_approval("bash", "ls > out.txt"));
        assert!(gate.needs_approval("bash", "echo $(whoami)"));
        assert!(gate.needs_approval("bash", "find . -delete"));
        assert!(gate.needs_approval("bash", "sed -i 's/a/b/' file.txt"));
        assert!(gate.needs_approval("bash", "cat .env"));
        assert!(gate.needs_approval("bash", "curl https://example.com"));

        let (tx, mut rx) = mpsc::unbounded_channel();
        gate.set_sender(Some(tx));

        // 1. Deny blocks execution
        let h = tokio::spawn(async move {
            let req = rx.recv().await.unwrap();
            assert_eq!(req.tool_name, "bash");
            let _ = req.respond.send(ApprovalDecision::Deny);
            rx
        });
        assert!(
            !gate
                .check(
                    "bash",
                    "rm -rf /tmp/x",
                    "rm -rf /tmp/x",
                    CancellationToken::new()
                )
                .await
        );
        let mut rx = h.await.unwrap();

        // 2. AllowAlways caches tool for rest of session
        let h2 = tokio::spawn(async move {
            let req = rx.recv().await.unwrap();
            let _ = req.respond.send(ApprovalDecision::AllowAlways);
        });
        assert!(
            gate.check(
                "bash",
                "npm install foo",
                "npm install foo",
                CancellationToken::new()
            )
            .await
        );
        h2.await.unwrap();
        assert!(!gate.needs_approval("bash", "npm install bar"));

        // 3. Switching to Suggest clears always_allowed: read-only passes, verify & patch ask
        gate.set_mode(ApprovalMode::Suggest);
        assert!(gate.needs_approval("apply_patch", ""));
        assert!(!gate.needs_approval("bash", "git -C . diff HEAD"));
        assert!(gate.needs_approval("bash", "cargo test --workspace"));
    }
}
