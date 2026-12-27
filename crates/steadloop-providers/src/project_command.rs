//! Runs a project's own setup and check commands, which the user configured.

use crate::{terminate_child, wait_for_cancel};
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use steadloop_core::{BillingPolicy, Result, SteadloopError};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

/// Test totals come at the end, so only the end of a long output is kept.
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;

pub struct ProjectCommand<'a> {
    pub command: &'a str,
    pub worktree: &'a Path,
    pub timeout: Duration,
    pub cancel_grace: Duration,
    pub billing: &'a BillingPolicy,
    pub log_path: &'a Path,
}

#[derive(Debug)]
pub struct CommandEnd {
    /// `None` if a signal or the time limit ended the command.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Standard output and standard error, in the order they were written.
    pub output: String,
    pub duration: Duration,
}

impl ProjectCommand<'_> {
    /// Runs the command in a shell. Returns `None` if it was cancelled.
    pub async fn run(&self, mut cancel_rx: watch::Receiver<bool>) -> Result<Option<CommandEnd>> {
        let started = Instant::now();
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(format!("exec 2>&1\n{}", self.command))
            .current_dir(self.worktree)
            // Keeps test runners from waiting for file changes or writing new snapshots.
            .env("CI", "true")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::remove_paid_api_keys(&mut cmd, self.billing);
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd
            .spawn()
            .map_err(|e| SteadloopError::Provider(e.to_string()))?;
        let group = child.id();
        let output = Arc::new(Mutex::new(Vec::new()));
        let reader = tokio::spawn(collect_output(
            child.stdout.take(),
            output.clone(),
            self.log_path.to_path_buf(),
        ));

        let (exit_code, timed_out, cancelled) = tokio::select! {
            res = tokio::time::timeout(self.timeout, child.wait()) => match res {
                Ok(status) => {
                    let status = status.map_err(|e| SteadloopError::Provider(e.to_string()))?;
                    (status.code(), false, false)
                }
                Err(_) => {
                    terminate_child(&mut child, self.cancel_grace).await;
                    (None, true, false)
                }
            },
            true = wait_for_cancel(&mut cancel_rx) => {
                terminate_child(&mut child, self.cancel_grace).await;
                (None, false, true)
            }
        };
        // A server that the command left in the background would hold the output open.
        kill_group(group);
        let reader_stop = reader.abort_handle();
        if tokio::time::timeout(Duration::from_secs(2), reader)
            .await
            .is_err()
        {
            reader_stop.abort();
        }

        let output = String::from_utf8_lossy(&output.lock().expect("output poisoned")).into_owned();
        Ok((!cancelled).then(|| CommandEnd {
            exit_code,
            timed_out,
            output,
            duration: started.elapsed(),
        }))
    }
}

async fn collect_output(
    pipe: Option<tokio::process::ChildStdout>,
    output: Arc<Mutex<Vec<u8>>>,
    log_path: std::path::PathBuf,
) {
    let Some(mut pipe) = pipe else { return };
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .ok();
    let mut chunk = [0u8; 8192];
    while let Ok(n @ 1..) = pipe.read(&mut chunk).await {
        if let Some(log) = log.as_mut() {
            let _ = log.write_all(&chunk[..n]);
        }
        let mut output = output.lock().expect("output poisoned");
        output.extend_from_slice(&chunk[..n]);
        if output.len() > 2 * MAX_OUTPUT_BYTES {
            let cut = output.len() - MAX_OUTPUT_BYTES;
            output.drain(..cut);
        }
    }
}

fn kill_group(group: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = group {
        // SAFETY: the negative id names the process group that was created for this command.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = group;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    async fn run(command: &str, timeout_ms: u64, cancel: bool) -> Option<CommandEnd> {
        let (tx, rx) = watch::channel(false);
        if cancel {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let _ = tx.send(true);
                tx.closed().await;
            });
        }
        ProjectCommand {
            command,
            worktree: Path::new("/tmp"),
            timeout: Duration::from_millis(timeout_ms),
            cancel_grace: Duration::from_millis(200),
            billing: &BillingPolicy::default(),
            log_path: Path::new("/dev/null"),
        }
        .run(rx)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn keeps_both_streams_in_order_and_the_exit_status() {
        let end = run(
            "echo one; echo two >&2; printf '\\377three $CI'; exit 3",
            5000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(end.exit_code, Some(3));
        assert_eq!(end.output, "one\ntwo\n\u{fffd}three $CI");
        let end = run("echo $CI", 5000, false).await.unwrap();
        assert_eq!(end.output, "true\n");
    }

    #[tokio::test]
    async fn does_not_wait_for_processes_left_in_the_background() {
        let end = run("sleep 30 & echo ok", 20_000, false).await.unwrap();
        assert_eq!(end.exit_code, Some(0));
        assert_eq!(end.output, "ok\n");
        assert!(end.duration < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn stops_at_the_time_limit_and_when_cancelled() {
        let end = run("echo start; sleep 30", 200, false).await.unwrap();
        assert!(end.timed_out);
        assert_eq!(end.output, "start\n");
        assert!(run("sleep 30", 20_000, true).await.is_none());
    }

    #[tokio::test]
    async fn long_output_keeps_its_end() {
        let end = run("yes 1234567 | head -c 5000000; echo last", 20_000, false)
            .await
            .unwrap();
        assert!(end.output.len() <= 2 * MAX_OUTPUT_BYTES);
        assert!(end.output.ends_with("last\n"));
    }
}
