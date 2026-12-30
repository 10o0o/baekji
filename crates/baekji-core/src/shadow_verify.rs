use baekji_tools::bash::{BashOptions, BashResult, run_lean_bash};
use baekji_tools::guard::is_readonly_shadow_test_command;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

struct InFlightShadow {
    command: String,
    edit_seq: u64,
    cancel: CancellationToken,
    fut: Shared<BoxFuture<'static, BashResult>>,
}

/// Speculative Out-of-Band Read-Only Test Prefetcher (`Shadow Verification`).
///
/// Invariants:
/// 1. Never guesses test commands; only replays the exact read-only test command last executed
///    by the agent in this session (`is_readonly_shadow_test_command`).
/// 2. Starts immediately when `apply_patch` succeeds, overlapping the 8–14s LLM think window
///    with test execution at `$0` extra token cost and zero schema changes.
/// 3. If the agent next invokes the exact same test command at the same `edit_seq`, `try_coalesce`
///    attaches directly to the already-running future (saving the elapsed LLM think time).
/// 4. If the agent invokes ANY other shell command or edits another file, the shadow process is
///    cancelled immediately (`0ms` `CancellationToken` -> `SIGKILL`) so zero file races occur.
pub struct ShadowVerifier {
    enabled: bool,
    last_readonly_test_cmd: Mutex<Option<String>>,
    in_flight: Mutex<Option<InFlightShadow>>,
    coalesce_hits: Arc<std::sync::atomic::AtomicUsize>,
    launches: Arc<std::sync::atomic::AtomicUsize>,
}

impl ShadowVerifier {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            last_readonly_test_cmd: Mutex::new(None),
            in_flight: Mutex::new(None),
            coalesce_hits: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            launches: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub fn stats(&self) -> (usize, usize) {
        (
            self.launches.load(std::sync::atomic::Ordering::Relaxed),
            self.coalesce_hits
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub async fn observe_bash_command(&self, command: &str) {
        if !self.enabled {
            return;
        }
        if is_readonly_shadow_test_command(command) {
            *self.last_readonly_test_cmd.lock().await = Some(command.trim().to_string());
        }
    }

    pub async fn on_code_edit(&self, edit_seq: u64, opts: BashOptions) {
        if !self.enabled {
            return;
        }
        self.cancel_current().await;
        let Some(cmd) = self.last_readonly_test_cmd.lock().await.clone() else {
            return;
        };
        let cancel = CancellationToken::new();
        let cancel_child = cancel.clone();
        let cmd_owned = cmd.clone();
        let fut = async move { run_lean_bash(&cmd_owned, &opts, cancel_child).await }
            .boxed()
            .shared();

        // Kick off execution immediately on a background task so it progresses during LLM think time.
        let eager = fut.clone();
        tokio::spawn(async move {
            let _ = eager.await;
        });

        self.launches
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.in_flight.lock().await = Some(InFlightShadow {
            command: cmd,
            edit_seq,
            cancel,
            fut,
        });
    }

    /// Attaches to an already-running (or finished) shadow test if command & `edit_seq` match.
    /// Otherwise cancels any active shadow run before foreground `bash` begins.
    pub async fn try_coalesce(&self, command: &str, current_edit_seq: u64) -> Option<BashResult> {
        if !self.enabled {
            return None;
        }
        let matching = {
            let mut guard = self.in_flight.lock().await;
            match guard.take() {
                Some(job)
                    if job.edit_seq == current_edit_seq && job.command.trim() == command.trim() =>
                {
                    Some(job.fut)
                }
                Some(other) => {
                    other.cancel.cancel();
                    None
                }
                None => None,
            }
        };
        if let Some(fut) = matching {
            self.coalesce_hits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Some(fut.await);
        }
        None
    }

    pub async fn cancel_current(&self) {
        if let Some(job) = self.in_flight.lock().await.take() {
            job.cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn prefetches_after_edit_and_coalesces_matching_test_command() {
        let sv = ShadowVerifier::new(true);
        let cmd = "pytest --version >/dev/null 2>&1 || true; sleep 0.35; echo SHADOW_OK";
        sv.observe_bash_command(cmd).await;

        let opts = BashOptions {
            timeout_sec: 5,
            ..Default::default()
        };
        sv.on_code_edit(1, opts).await;
        // Simulate 250ms of LLM think time while shadow test runs concurrently.
        tokio::time::sleep(Duration::from_millis(250)).await;

        let t0 = Instant::now();
        let coalesced = sv.try_coalesce(cmd, 1).await;
        let wait_ms = t0.elapsed().as_millis();
        let res = coalesced.expect("shadow job must coalesce on exact match");
        assert!(res.output.contains("SHADOW_OK"));
        assert!(
            wait_ms < 250,
            "coalesced await should only pay remaining tail, took {wait_ms}ms"
        );
        assert_eq!(sv.stats(), (1, 1));
    }

    #[tokio::test]
    async fn cancels_shadow_immediately_on_divergent_command() {
        let sv = ShadowVerifier::new(true);
        let cmd = "pytest --version >/dev/null 2>&1 || true; sleep 5";
        sv.observe_bash_command(cmd).await;
        sv.on_code_edit(
            1,
            BashOptions {
                timeout_sec: 10,
                ..Default::default()
            },
        )
        .await;

        let res = sv.try_coalesce("git status", 1).await;
        assert!(res.is_none());
        assert_eq!(sv.stats(), (1, 0));
    }
}
