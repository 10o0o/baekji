use crate::guard::{check_destructive_command, is_test_or_verify_command};
use crate::sandbox::{BashSandboxMode, build_bash_command};
use crate::slicer::slice_command_output;
use baekji_protocol::OutputSlicerConfig;
#[cfg(target_os = "linux")]
use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(any(target_os = "linux", test))]
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct BashOptions {
    pub cwd: PathBuf,
    pub timeout_sec: u64,
    pub slicer: OutputSlicerConfig,
    pub log_dir: Option<PathBuf>,
    pub sandbox: BashSandboxMode,
}

impl Default for BashOptions {
    fn default() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            timeout_sec: 120,
            slicer: OutputSlicerConfig::default(),
            log_dir: None,
            sandbox: BashSandboxMode::Off,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BashResult {
    pub exit_code: i32,
    pub timed_out: bool,
    pub aborted: bool,
    pub blocked: bool,
    pub output: String,
    pub truncated: bool,
    pub log_path: Option<PathBuf>,
}

impl BashResult {
    pub fn blocked(reason: &str) -> Self {
        Self {
            exit_code: 126,
            timed_out: false,
            aborted: false,
            blocked: true,
            output: format!("[baekji safety guard] {reason}"),
            truncated: false,
            log_path: None,
        }
    }

    pub fn format_tool_output(&self) -> String {
        let header = format!(
            "[exit={}{}]",
            self.exit_code,
            if self.timed_out { " timeout" } else { "" }
        );
        if self.output.is_empty() {
            header
        } else {
            format!("{header}\n{}", self.output)
        }
    }
}

/// Kills only the foreground subtree of `bash_pid`, preserving asynchronous background jobs
/// (`cmd &`, `nohup cmd &`, `setsid cmd &`) whose `fd/0` points to `/dev/null` or whose `pgid` differs.
pub async fn terminate_foreground_only(bash_pid: u32) {
    #[cfg(target_os = "linux")]
    {
        let procs = read_proc_snapshot();
        let bash_info = procs.get(&bash_pid);
        let bash_fd0 = bash_info.map(|i| i.fd0.as_str()).unwrap_or("");
        let bash_pgid = bash_info.map(|i| i.pgid).unwrap_or(bash_pid);

        let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
        for info in procs.values() {
            children_map.entry(info.ppid).or_default().push(info.pid);
        }

        let mut protected_roots: HashSet<u32> = HashSet::new();
        if let Some(kids) = children_map.get(&bash_pid) {
            for &kid in kids {
                if let Some(info) = procs.get(&kid) {
                    let is_async_null_stdin = info.fd0 == "/dev/null" && bash_fd0 != "/dev/null";
                    let is_detached_group = info.pgid != bash_pgid;
                    if is_async_null_stdin || is_detached_group {
                        protected_roots.insert(kid);
                    }
                }
            }
        }

        let mut to_kill = Vec::new();
        let mut queue = VecDeque::from([bash_pid]);
        while let Some(cur) = queue.pop_front() {
            if protected_roots.contains(&cur) {
                continue;
            }
            to_kill.push(cur);
            if let Some(kids) = children_map.get(&cur) {
                for &next in kids {
                    if !protected_roots.contains(&next) {
                        queue.push_back(next);
                    }
                }
            }
        }

        for &pid in to_kill.iter().rev() {
            send_signal(pid, "-TERM");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        for &pid in to_kill.iter().rev() {
            send_signal(pid, "-KILL");
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        send_signal(bash_pid, "-KILL");
    }
}

fn send_signal(pid: u32, sig: &str) {
    let _ = std::process::Command::new("kill")
        .args([sig, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(target_os = "linux")]
struct ProcInfo {
    pid: u32,
    ppid: u32,
    pgid: u32,
    fd0: String,
}

#[cfg(target_os = "linux")]
fn read_proc_snapshot() -> HashMap<u32, ProcInfo> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return map;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close_idx) = stat.rfind(')') else {
            continue;
        };
        let fields: Vec<&str> = stat[close_idx + 2..].split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let Ok(ppid) = fields[1].parse::<u32>() else {
            continue;
        };
        let Ok(pgid) = fields[2].parse::<u32>() else {
            continue;
        };
        let fd0 = fs::read_link(format!("/proc/{pid}/fd/0"))
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        map.insert(
            pid,
            ProcInfo {
                pid,
                ppid,
                pgid,
                fd0,
            },
        );
    }
    map
}

pub fn finalize_bash_output(
    command: &str,
    raw_bytes: &[u8],
    exit_code: i32,
    timed_out: bool,
    aborted: bool,
    opts: &BashOptions,
) -> BashResult {
    let raw_text = String::from_utf8_lossy(raw_bytes);
    let pass_quiet = exit_code == 0 && !timed_out && !aborted && is_test_or_verify_command(command);
    let sliced = slice_command_output(&raw_text, &opts.slicer, pass_quiet, opts.log_dir.as_deref());
    let mut prefix = String::new();
    if timed_out {
        prefix = format!(
            "[baekji timeout] Foreground command exceeded {}s and was terminated (background '&' services were preserved).\n",
            opts.timeout_sec
        );
    } else if aborted {
        prefix = "[baekji aborted] Foreground command was cancelled by signal.\n".to_string();
    }
    let output = format!("{prefix}{}", sliced.text).trim_end().to_string();
    BashResult {
        exit_code,
        timed_out,
        aborted,
        blocked: false,
        output,
        truncated: sliced.truncated,
        log_path: sliced.log_path,
    }
}

/// Runs a stateless bash command with:
/// - 0ms destructive guard
/// - immediate `stdin` EOF (no 120s hang on stdin readers, while keeping fd/0 pipe for `&` daemon detection)
/// - foreground-only timeout killing (preserving `&` daemons)
/// - 80ms post-exit pipe drain fallback so lingering daemon stdout fds never hang
/// - Pass-Quiet exit=0 test slicing & 1/3+2/3 error slicing
pub async fn run_lean_bash(
    command: &str,
    opts: &BashOptions,
    cancel: CancellationToken,
) -> BashResult {
    if let Some(reason) = check_destructive_command(command) {
        return BashResult::blocked(reason);
    }

    let mut child = match build_bash_command(command, &opts.cwd, opts.sandbox)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return BashResult {
                exit_code: 1,
                timed_out: false,
                aborted: false,
                blocked: false,
                output: format!("Failed to spawn bash: {e}"),
                truncated: false,
                log_path: None,
            };
        }
    };

    // Drop stdin immediately -> signals EOF to foreground stdin readers while keeping bash's fd/0 as a pipe.
    drop(child.stdin.take());

    let pid = child.id();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout {
            let _ = r.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr {
            let _ = r.read_to_end(&mut buf).await;
        }
        buf
    });

    let mut timed_out = false;
    let mut aborted = false;
    let timeout_dur = Duration::from_secs(opts.timeout_sec.max(1));

    let exit_code = tokio::select! {
        status = child.wait() => {
            match status {
                Ok(s) => s.code().unwrap_or(1),
                Err(_) => 1,
            }
        }
        _ = tokio::time::sleep(timeout_dur) => {
            timed_out = true;
            if let Some(p) = pid {
                terminate_foreground_only(p).await;
            }
            let _ = child.kill().await;
            124
        }
        _ = cancel.cancelled() => {
            aborted = true;
            if let Some(p) = pid {
                terminate_foreground_only(p).await;
            }
            let _ = child.kill().await;
            130
        }
    };

    // Fast path resolves in 0ms; if a background '&' daemon kept stdout/stderr open, cap drain at 80ms.
    let mut combined = Vec::new();
    let mut out_handle = out_task;
    let mut err_handle = err_task;
    if let Ok(Ok(b)) = tokio::time::timeout(Duration::from_millis(80), &mut out_handle).await {
        combined.extend_from_slice(&b);
    } else {
        out_handle.abort();
    }
    if let Ok(Ok(b)) = tokio::time::timeout(Duration::from_millis(80), &mut err_handle).await {
        combined.extend_from_slice(&b);
    } else {
        err_handle.abort();
    }

    finalize_bash_output(command, &combined, exit_code, timed_out, aborted, opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closes_stdin_immediately_and_blocks_destructive_cmds() {
        let opts = BashOptions {
            timeout_sec: 5,
            ..Default::default()
        };
        let blocked = run_lean_bash("rm -rf /", &opts, CancellationToken::new()).await;
        assert!(blocked.blocked);
        assert_eq!(blocked.exit_code, 126);

        let t0 = std::time::Instant::now();
        let eof_res = run_lean_bash("cat; echo EOF_OK", &opts, CancellationToken::new()).await;
        assert_eq!(eof_res.exit_code, 0);
        assert!(eof_res.output.contains("EOF_OK"));
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn preserves_background_daemon_on_foreground_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("daemon.pid");
        let cmd = format!(
            "sleep 3 >/dev/null 2>&1 & echo $! > {}; sleep 10",
            pid_file.display()
        );
        let opts = BashOptions {
            cwd: tmp.path().to_path_buf(),
            timeout_sec: 1,
            ..Default::default()
        };
        let res = run_lean_bash(&cmd, &opts, CancellationToken::new()).await;
        assert!(res.timed_out);
        assert_eq!(res.exit_code, 124);
        let daemon_pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let alive = std::process::Command::new("kill")
            .args(["-0", &daemon_pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        send_signal(daemon_pid, "-KILL");
        assert!(
            alive,
            "background '&' daemon must survive foreground timeout"
        );
    }
}
