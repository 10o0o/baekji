use crate::bash::BashResult;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackend {
    /// Linux Bubblewrap (`bwrap`) mount + network namespace isolation.
    Bwrap,
    /// Linux Landlock LSM applied inside spawned `bash` child via `pre_exec`.
    Landlock,
    /// macOS Seatbelt (`/usr/bin/sandbox-exec`).
    Seatbelt,
    /// OS sandbox unavailable (falls back to software policy).
    None,
}

impl SandboxBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Bwrap => "bwrap",
            Self::Landlock => "landlock",
            Self::Seatbelt => "seatbelt",
            Self::None => "none",
        }
    }

    pub fn is_available(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// Returns true if the kernel sandbox itself blocks writes into `<cwd>/.git`.
    pub fn protects_dot_git_in_kernel(&self) -> bool {
        matches!(self, Self::Bwrap | Self::Seatbelt)
    }

    /// Returns true if the kernel sandbox blocks outbound network by default.
    pub fn blocks_network_in_kernel(&self) -> bool {
        matches!(self, Self::Bwrap | Self::Seatbelt)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BashSandboxMode {
    #[default]
    Off,
    WorkspaceWrite,
}

/// Probes and caches the strongest working OS sandbox backend for spawned `bash` children.
/// Safe to call inside nested containers / cleanrooms: if `bwrap` cannot create namespaces,
/// automatically falls back to Linux `Landlock` or `None`.
pub fn detect_sandbox_backend() -> SandboxBackend {
    static DETECTED: OnceLock<SandboxBackend> = OnceLock::new();
    *DETECTED.get_or_init(probe_sandbox_backend)
}

fn probe_sandbox_backend() -> SandboxBackend {
    #[cfg(target_os = "linux")]
    {
        if probe_bwrap() {
            return SandboxBackend::Bwrap;
        }
        if probe_landlock() {
            return SandboxBackend::Landlock;
        }
        SandboxBackend::None
    }
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/sandbox-exec").is_file() {
            SandboxBackend::Seatbelt
        } else {
            SandboxBackend::None
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        SandboxBackend::None
    }
}

#[cfg(target_os = "linux")]
fn probe_bwrap() -> bool {
    std::process::Command::new("bwrap")
        .args([
            "--die-with-parent",
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--",
            "true",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn probe_landlock() -> bool {
    use landlock::{ABI, Access, AccessFs, Ruleset, RulesetAttr};
    Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V1))
        .and_then(|r| r.create())
        .is_ok()
}

/// Constructs a `tokio::process::Command` for executing `command` under the requested sandbox mode.
/// Only the spawned child process is restricted — the parent `baekji` process keeps full access
/// to `~/.config/baekji/`, `~/.local/state/baekji/`, and provider HTTP sockets.
pub fn build_bash_command(command: &str, cwd: &Path, mode: BashSandboxMode) -> Command {
    if mode == BashSandboxMode::Off {
        return plain_bash_command(command, cwd);
    }

    let backend = detect_sandbox_backend();
    match backend {
        SandboxBackend::Bwrap => build_bwrap_command(command, cwd),
        SandboxBackend::Landlock => build_landlock_child_command(command, cwd),
        SandboxBackend::Seatbelt => build_seatbelt_command(command, cwd),
        SandboxBackend::None => plain_bash_command(command, cwd),
    }
}

fn plain_bash_command(command: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new("bash");
    cmd.args(["-c", command]).current_dir(cwd);
    cmd
}

#[cfg(target_os = "linux")]
fn build_bwrap_command(command: &str, cwd: &Path) -> Command {
    let canon_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut cmd = Command::new("bwrap");
    cmd.args(["--die-with-parent", "--unshare-net"])
        .args(["--setenv", "GIT_OPTIONAL_LOCKS", "0"])
        .args(["--ro-bind", "/", "/"])
        .args(["--dev", "/dev"])
        .args(["--proc", "/proc"])
        .args(["--tmpfs", "/tmp"])
        .arg("--bind")
        .arg(&canon_cwd)
        .arg(&canon_cwd);

    // Allow writes to standard local developer tool caches (cargo/uv/npm/go) so builds & tests
    // never false-escalate on read-only cache locks, while keeping `$HOME` itself read-only.
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel_cache in [
            ".cargo",
            ".cache",
            ".npm",
            ".pnpm-store",
            "go/pkg",
            ".local/share/uv",
            ".local/share/pnpm",
        ] {
            let p = home.join(rel_cache);
            if p.is_dir() {
                cmd.arg("--bind").arg(&p).arg(&p);
            }
        }
    }

    // Protect workspace `.git` as read-only (Codex-style: `git status/diff/log` work with
    // `GIT_OPTIONAL_LOCKS=0`, while `git commit/checkout/hooks` require explicit escalation).
    let dot_git = canon_cwd.join(".git");
    if dot_git.exists() {
        cmd.arg("--ro-bind").arg(&dot_git).arg(&dot_git);
    }

    // Hide host secret directories and credential files inside the sandbox.
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel_dir in [".ssh", ".aws", ".gnupg", ".kube", ".secrets"] {
            let p = home.join(rel_dir);
            if p.is_dir() {
                cmd.arg("--tmpfs").arg(&p);
            }
        }
        for rel_file in [
            ".config/baekji/auth.json",
            ".config/agent-harness/auth.json",
            ".codex/auth.json",
            ".claude/.credentials.json",
            ".claude/.credentials",
            ".pi/agent/auth.json",
        ] {
            let p = home.join(rel_file);
            if p.is_file() {
                cmd.arg("--ro-bind").arg("/dev/null").arg(&p);
            }
        }
    }

    // Hide workspace `.env*` secret files (keeping `.env.example`/`.sample`/`.template` readable).
    if let Ok(rd) = std::fs::read_dir(&canon_cwd) {
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let is_env = name == ".env" || name.starts_with(".env.");
            let is_template = matches!(name, ".env.example" | ".env.sample" | ".env.template");
            if is_env && !is_template {
                cmd.arg("--ro-bind").arg("/dev/null").arg(&path);
            }
        }
    }

    cmd.arg("--chdir")
        .arg(&canon_cwd)
        .args(["--", "bash", "-c", command])
        .current_dir(&canon_cwd);
    cmd
}

#[cfg(not(target_os = "linux"))]
fn build_bwrap_command(command: &str, cwd: &Path) -> Command {
    plain_bash_command(command, cwd)
}

#[cfg(target_os = "linux")]
fn build_landlock_child_command(command: &str, cwd: &Path) -> Command {
    use landlock::{
        ABI, Access, AccessFs, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    };

    let canon_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut cmd = plain_bash_command(command, &canon_cwd);
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    // Safety: applies Landlock only to the newly forked child right before execve.
    unsafe {
        cmd.pre_exec(move || {
            let abi = ABI::V3;
            let read_all = AccessFs::from_read(abi);
            let full_rw = AccessFs::from_all(abi);
            let Ok(mut ruleset) = Ruleset::default()
                .handle_access(full_rw)
                .and_then(|r| r.create())
            else {
                return Ok(());
            };
            if let Ok(fd) = PathFd::new("/") {
                match ruleset.add_rule(PathBeneath::new(fd, read_all)) {
                    Ok(r) => ruleset = r,
                    Err(_) => return Ok(()),
                }
            }
            for rw_dir in [canon_cwd.as_path(), Path::new("/tmp")] {
                if let Ok(fd) = PathFd::new(rw_dir) {
                    match ruleset.add_rule(PathBeneath::new(fd, full_rw)) {
                        Ok(r) => ruleset = r,
                        Err(_) => return Ok(()),
                    }
                }
            }
            let _ = ruleset.restrict_self();
            Ok(())
        });
    }
    cmd
}

#[cfg(not(target_os = "linux"))]
fn build_landlock_child_command(command: &str, cwd: &Path) -> Command {
    plain_bash_command(command, cwd)
}

#[cfg(target_os = "macos")]
fn build_seatbelt_command(command: &str, cwd: &Path) -> Command {
    let canon_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let esc = |p: &Path| {
        p.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    let cwd_s = esc(&canon_cwd);
    let git_s = esc(&canon_cwd.join(".git"));
    let mut profile = format!(
        "(version 1)\n\
         (allow default)\n\
         (deny network*)\n\
         (deny file-write*)\n\
         (allow file-write* (subpath \"{cwd_s}\") (subpath \"/tmp\") (subpath \"/private/tmp\"))\n\
         (deny file-write* (subpath \"{git_s}\"))\n"
    );
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel_cache in [
            ".cargo",
            ".cache",
            ".npm",
            ".pnpm-store",
            "go/pkg",
            ".local/share/uv",
            ".local/share/pnpm",
        ] {
            let p = home.join(rel_cache);
            if p.is_dir() {
                profile.push_str(&format!("(allow file-write* (subpath \"{}\"))\n", esc(&p)));
            }
        }
        for rel in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".kube",
            ".config/baekji/auth.json",
            ".config/agent-harness/auth.json",
            ".codex/auth.json",
            ".claude/.credentials.json",
            ".pi/agent/auth.json",
        ] {
            let p = home.join(rel);
            profile.push_str(&format!("(deny file-read* (subpath \"{}\"))\n", esc(&p)));
        }
    }
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-p", &profile, "bash", "-c", command])
        .current_dir(&canon_cwd);
    cmd
}

#[cfg(not(target_os = "macos"))]
fn build_seatbelt_command(command: &str, cwd: &Path) -> Command {
    plain_bash_command(command, cwd)
}

/// Detects whether a failed sandboxed command was blocked by the OS sandbox
/// (read-only filesystem, permission denied, or blocked network/DNS) rather than
/// a normal test assertion or compile error.
pub fn looks_like_sandbox_denial(res: &BashResult) -> bool {
    if res.exit_code == 0 || res.timed_out || res.aborted || res.blocked {
        return false;
    }
    let lower = res.output.to_ascii_lowercase();
    const SIGNALS: &[&str] = &[
        "read-only file system",
        "permission denied",
        "operation not permitted",
        "erofs",
        "eacces",
        "eperm",
        "network is unreachable",
        "enetunreach",
        "temporary failure in name resolution",
        "could not resolve host",
        "could not resolve:",
        "name or service not known",
        "failed to lookup address information",
        "failed to connect to",
        "dns error",
        "unable to access 'http",
        "could not create file '.git",
        "unable to create '.git",
    ];
    SIGNALS.iter().any(|sig| lower.contains(sig))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bash::{BashOptions, run_lean_bash};
    use tokio_util::sync::CancellationToken;

    #[test]
    fn classifies_sandbox_denials_vs_normal_test_failures() {
        let ro = BashResult {
            exit_code: 128,
            timed_out: false,
            aborted: false,
            blocked: false,
            output: "fatal: Unable to create '.git/index.lock': Read-only file system".into(),
            truncated: false,
            log_path: None,
        };
        assert!(looks_like_sandbox_denial(&ro));

        let net = BashResult {
            exit_code: 6,
            timed_out: false,
            aborted: false,
            blocked: false,
            output: "curl: (6) Could not resolve host: example.com".into(),
            truncated: false,
            log_path: None,
        };
        assert!(looks_like_sandbox_denial(&net));

        let normal_fail = BashResult {
            exit_code: 1,
            timed_out: false,
            aborted: false,
            blocked: false,
            output: "AssertionError: expected 42, got 41".into(),
            truncated: false,
            log_path: None,
        };
        assert!(!looks_like_sandbox_denial(&normal_fail));
    }

    #[tokio::test]
    async fn workspace_write_sandbox_allows_cwd_and_blocks_dot_git_and_env() {
        let backend = detect_sandbox_backend();
        if !backend.protects_dot_git_in_kernel() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().to_path_buf();
        std::fs::create_dir_all(cwd.join(".git")).unwrap();
        std::fs::write(cwd.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(cwd.join("hello.txt"), "hello baekji\n").unwrap();
        std::fs::write(cwd.join(".env"), "SECRET=topsecret\n").unwrap();

        let opts = BashOptions {
            cwd: cwd.clone(),
            timeout_sec: 15,
            sandbox: BashSandboxMode::WorkspaceWrite,
            ..Default::default()
        };

        // 1. Arbitrary read + write inside workspace works without prompts
        let ok = run_lean_bash(
            "cat hello.txt; echo world > inside.txt && cat inside.txt",
            &opts,
            CancellationToken::new(),
        )
        .await;
        assert_eq!(ok.exit_code, 0, "unexpected output: {}", ok.output);
        assert!(ok.output.contains("hello baekji"));
        assert!(ok.output.contains("world"));

        // 2. Writing into .git is blocked by kernel and recognized as sandbox denial
        let git_write =
            run_lean_bash("echo hacked > .git/HEAD", &opts, CancellationToken::new()).await;
        assert_ne!(git_write.exit_code, 0);
        assert!(
            looks_like_sandbox_denial(&git_write),
            "expected sandbox denial, got: {}",
            git_write.output
        );

        // 3. Reading .env inside bwrap yields empty (/dev/null)
        if backend == SandboxBackend::Bwrap {
            let env_read = run_lean_bash("cat .env", &opts, CancellationToken::new()).await;
            assert!(!env_read.output.contains("topsecret"));

            // 4. Read-only `git status` works inside read-only `.git` thanks to GIT_OPTIONAL_LOCKS=0
            let git_tmp = tempfile::tempdir().unwrap();
            let init_ok = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(git_tmp.path())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if init_ok {
                let gopts = BashOptions {
                    cwd: git_tmp.path().to_path_buf(),
                    timeout_sec: 15,
                    sandbox: BashSandboxMode::WorkspaceWrite,
                    ..Default::default()
                };
                let st = run_lean_bash("git status -sb", &gopts, CancellationToken::new()).await;
                assert_eq!(st.exit_code, 0, "git status should pass: {}", st.output);
            }
        }
    }
}
