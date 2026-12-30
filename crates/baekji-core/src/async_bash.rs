use baekji_tools::bash::{
    BashOptions, BashResult, finalize_bash_output, terminate_foreground_only,
};
use baekji_tools::guard::check_destructive_command;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct CompletedBgJob {
    pub bg_id: u64,
    pub short_cmd: String,
    pub edit_seq: u64,
    pub elapsed_sec: f64,
    pub result: BashResult,
}

impl CompletedBgJob {
    pub fn format_push_message(&self) -> String {
        let header = format!(
            "[bg-{} exit={}{} ({:.1}s)] $ {}",
            self.bg_id,
            self.result.exit_code,
            if self.result.timed_out {
                " timeout"
            } else {
                ""
            },
            self.elapsed_sec,
            self.short_cmd
        );
        if self.result.output.is_empty() {
            format!("{header}\n(no output)")
        } else {
            format!("{header}\n{}", self.result.output)
        }
    }
}

pub enum RunOrDetachOutcome {
    Finished(BashResult),
    Backgrounded {
        bg_id: u64,
        elapsed_sec: f64,
        short_cmd: String,
        preview: String,
    },
}

struct ActiveJobHandle {
    cancel: CancellationToken,
    join_rx: oneshot::Receiver<CompletedBgJob>,
}

/// Kernel-owned Zero-Poll Event-Driven Async Bash Manager.
///
/// Key differences vs Pi extension prototype (`exp17b`):
/// - `yield_ms` and `poll` are NEVER exposed in tool schema; floor (`detach_floor_ms`) is harness-owned.
/// - Completed jobs flow directly into a kernel `mpsc` channel drained before the next turn.
/// - End-of-turn barrier lives INSIDE the Rust `tokio` kernel loop (`join_all_pending`), completely
///   eliminating external `agent_end` hook races and zombie pipe hangs.
pub struct AsyncBashManager {
    detach_floor_ms: u64,
    next_id: AtomicU64,
    completed_tx: mpsc::UnboundedSender<CompletedBgJob>,
    completed_rx: Mutex<mpsc::UnboundedReceiver<CompletedBgJob>>,
    active: Arc<Mutex<HashMap<u64, ActiveJobHandle>>>,
}

impl AsyncBashManager {
    pub fn new(detach_floor_ms: u64) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            detach_floor_ms: detach_floor_ms.max(100),
            next_id: AtomicU64::new(1),
            completed_tx: tx,
            completed_rx: Mutex::new(rx),
            active: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn active_count(&self) -> usize {
        self.active.lock().await.len()
    }

    pub async fn drain_completed(&self) -> Vec<CompletedBgJob> {
        let mut rx = self.completed_rx.lock().await;
        let mut drained = Vec::new();
        while let Ok(job) = rx.try_recv() {
            drained.push(job);
        }
        drained
    }

    pub async fn run_or_detach(
        &self,
        command: &str,
        opts: BashOptions,
        edit_seq: u64,
        fg_cancel: CancellationToken,
    ) -> RunOrDetachOutcome {
        if let Some(reason) = check_destructive_command(command) {
            return RunOrDetachOutcome::Finished(BashResult::blocked(reason));
        }

        let started = Instant::now();
        let short_cmd = summarize_cmd(command, 140);
        let mut child = match Command::new("bash")
            .args(["-c", command])
            .current_dir(&opts.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return RunOrDetachOutcome::Finished(BashResult {
                    exit_code: 1,
                    timed_out: false,
                    aborted: false,
                    blocked: false,
                    output: format!("Failed to spawn bash: {e}"),
                    truncated: false,
                    log_path: None,
                });
            }
        };
        drop(child.stdin.take());

        let shared_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let mut out_tasks = Vec::new();
        if let Some(mut stdout) = child.stdout.take() {
            let b = Arc::clone(&shared_buf);
            out_tasks.push(tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = stdout.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    b.lock().await.extend_from_slice(&chunk[..n]);
                }
            }));
        }
        if let Some(mut stderr) = child.stderr.take() {
            let b = Arc::clone(&shared_buf);
            out_tasks.push(tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    b.lock().await.extend_from_slice(&chunk[..n]);
                }
            }));
        }

        let floor_dur = Duration::from_millis(self.detach_floor_ms);
        let timeout_dur = Duration::from_secs(opts.timeout_sec.max(1));
        let can_detach = floor_dur < timeout_dur;
        let pid = child.id();

        if can_detach {
            let wait_res = tokio::select! {
                status = child.wait() => Some(Ok(status)),
                _ = tokio::time::sleep(floor_dur) => None,
                _ = fg_cancel.cancelled() => Some(Err(())),
            };

            match wait_res {
                Some(Ok(status)) => {
                    drain_readers(&mut out_tasks).await;
                    let raw = shared_buf.lock().await.clone();
                    let exit_code = status.ok().and_then(|s| s.code()).unwrap_or(1);
                    return RunOrDetachOutcome::Finished(finalize_bash_output(
                        command, &raw, exit_code, false, false, &opts,
                    ));
                }
                Some(Err(())) => {
                    if let Some(p) = pid {
                        terminate_foreground_only(p).await;
                    }
                    let _ = child.kill().await;
                    drain_readers(&mut out_tasks).await;
                    let raw = shared_buf.lock().await.clone();
                    return RunOrDetachOutcome::Finished(finalize_bash_output(
                        command, &raw, 130, false, true, &opts,
                    ));
                }
                None => {
                    // Exceeded detach floor -> promote to kernel-managed background job.
                    let bg_id = self.next_id.fetch_add(1, Ordering::Relaxed);
                    let elapsed_sec = started.elapsed().as_secs_f64();
                    let preview = {
                        let raw = shared_buf.lock().await;
                        tail_preview(&raw, 12, 1200)
                    };
                    let job_cancel = CancellationToken::new();
                    let job_cancel_clone = job_cancel.clone();
                    let (join_tx, join_rx) = oneshot::channel();
                    let active_ref = Arc::clone(&self.active);
                    let completed_tx = self.completed_tx.clone();
                    let cmd_owned = command.to_string();
                    let short_owned = short_cmd.clone();
                    let remaining_timeout = timeout_dur.saturating_sub(started.elapsed());

                    self.active.lock().await.insert(
                        bg_id,
                        ActiveJobHandle {
                            cancel: job_cancel,
                            join_rx,
                        },
                    );

                    tokio::spawn(async move {
                        let mut timed_out = false;
                        let mut aborted = false;
                        let exit_code = tokio::select! {
                            status = child.wait() => status.ok().and_then(|s| s.code()).unwrap_or(1),
                            _ = tokio::time::sleep(remaining_timeout) => {
                                timed_out = true;
                                if let Some(p) = pid {
                                    terminate_foreground_only(p).await;
                                }
                                let _ = child.kill().await;
                                124
                            }
                            _ = job_cancel_clone.cancelled() => {
                                aborted = true;
                                if let Some(p) = pid {
                                    terminate_foreground_only(p).await;
                                }
                                let _ = child.kill().await;
                                130
                            }
                        };
                        drain_readers(&mut out_tasks).await;
                        let raw = shared_buf.lock().await.clone();
                        let result = finalize_bash_output(
                            &cmd_owned, &raw, exit_code, timed_out, aborted, &opts,
                        );
                        let completed = CompletedBgJob {
                            bg_id,
                            short_cmd: short_owned,
                            edit_seq,
                            elapsed_sec: started.elapsed().as_secs_f64(),
                            result,
                        };
                        active_ref.lock().await.remove(&bg_id);
                        // If caller is already awaiting join_all_pending, deliver via oneshot;
                        // otherwise push into kernel completion channel for auto-injection on next turn.
                        if let Err(unclaimed) = join_tx.send(completed) {
                            let _ = completed_tx.send(unclaimed);
                        }
                    });

                    return RunOrDetachOutcome::Backgrounded {
                        bg_id,
                        elapsed_sec,
                        short_cmd,
                        preview,
                    };
                }
            }
        }

        // Fallback when timeout_sec <= detach_floor_ms: pure foreground wait.
        let mut timed_out = false;
        let mut aborted = false;
        let exit_code = tokio::select! {
            status = child.wait() => status.ok().and_then(|s| s.code()).unwrap_or(1),
            _ = tokio::time::sleep(timeout_dur) => {
                timed_out = true;
                if let Some(p) = pid {
                    terminate_foreground_only(p).await;
                }
                let _ = child.kill().await;
                124
            }
            _ = fg_cancel.cancelled() => {
                aborted = true;
                if let Some(p) = pid {
                    terminate_foreground_only(p).await;
                }
                let _ = child.kill().await;
                130
            }
        };
        drain_readers(&mut out_tasks).await;
        let raw = shared_buf.lock().await.clone();
        RunOrDetachOutcome::Finished(finalize_bash_output(
            command, &raw, exit_code, timed_out, aborted, &opts,
        ))
    }

    /// Blocks cleanly inside the kernel loop until every active background job settles.
    pub async fn join_all_pending(&self) -> Vec<CompletedBgJob> {
        let handles: Vec<ActiveJobHandle> = {
            let mut guard = self.active.lock().await;
            guard.drain().map(|(_, h)| h).collect()
        };
        let mut results = self.drain_completed().await;
        for h in handles {
            if let Ok(job) = h.join_rx.await {
                results.push(job);
            }
        }
        // Drain any item that raced into completed_rx right before drain().
        results.extend(self.drain_completed().await);
        results
    }

    pub async fn kill_all(&self) {
        let handles: Vec<ActiveJobHandle> = {
            let mut guard = self.active.lock().await;
            guard.drain().map(|(_, h)| h).collect()
        };
        for h in handles {
            h.cancel.cancel();
        }
    }
}

async fn drain_readers(tasks: &mut Vec<tokio::task::JoinHandle<()>>) {
    for task in tasks.drain(..) {
        let mut handle = task;
        if tokio::time::timeout(Duration::from_millis(80), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
        }
    }
}

fn summarize_cmd(command: &str, max_len: usize) -> String {
    let single = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.len() <= max_len {
        single
    } else {
        format!(
            "{}...",
            single
                .chars()
                .take(max_len.saturating_sub(3))
                .collect::<String>()
        )
    }
}

fn tail_preview(raw: &[u8], max_lines: usize, max_chars: usize) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let text = String::from_utf8_lossy(raw);
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let joined = lines[start..].join("\n");
    if joined.len() <= max_chars {
        joined
    } else {
        joined
            .chars()
            .rev()
            .take(max_chars)
            .collect::<String>()
            .chars()
            .rev()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn detaches_slow_job_and_joins_cleanly_at_barrier() {
        let mgr = AsyncBashManager::new(120);
        let opts = BashOptions {
            timeout_sec: 10,
            ..Default::default()
        };
        // Fast command stays synchronous.
        match mgr
            .run_or_detach("echo fast", opts.clone(), 0, CancellationToken::new())
            .await
        {
            RunOrDetachOutcome::Finished(res) => {
                assert_eq!(res.exit_code, 0);
                assert!(res.output.contains("fast"));
            }
            RunOrDetachOutcome::Backgrounded { .. } => panic!("fast command should not detach"),
        }

        // Slow command (>120ms) detaches and completes cleanly via barrier.
        match mgr
            .run_or_detach(
                "sleep 0.35 && echo bg_done",
                opts,
                1,
                CancellationToken::new(),
            )
            .await
        {
            RunOrDetachOutcome::Backgrounded { bg_id, .. } => {
                assert_eq!(bg_id, 1);
            }
            RunOrDetachOutcome::Finished(_) => panic!("slow command should detach"),
        }
        assert_eq!(mgr.active_count().await, 1);
        let joined = mgr.join_all_pending().await;
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].result.exit_code, 0);
        assert!(joined[0].result.output.contains("bg_done"));
    }
}
