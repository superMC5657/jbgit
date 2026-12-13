//! Blocking libgit2 staging work may invoke filters. Keep these jobs out of
//! the interactive git2 pool and tie subprocess lifetime to the awaiting task.
use crate::error::EngineError;
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

tokio::task_local! {
    static CANCEL: watch::Receiver<()>;
}

pub(crate) async fn run<T, F>(job: F) -> Result<T, EngineError>
where
    F: FnOnce() -> Result<T, EngineError> + Send + 'static,
    T: Send + 'static,
{
    // Dropping the caller cannot abort spawn_blocking, but it closes this
    // channel and wakes any active process wait inside the blocking job.
    let (_lifetime, cancel) = watch::channel(());
    tokio::task::spawn_blocking(move || {
        if cancel.has_changed().is_err() {
            return Err(EngineError::Cancelled);
        }
        CANCEL.sync_scope(cancel, job)
    })
    .await
    .map_err(|e| EngineError::Other(e.to_string()))?
}

pub(crate) fn output(cmd: Command, input: Option<&[u8]>) -> Result<Output, EngineError> {
    let future = execute(cmd, input, COMMAND_TIMEOUT);
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle.block_on(future),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(future),
    }
}

/// Synchronous entry points are also used by callers already inside a
/// runtime. Only block_on its handle inside a known spawn_blocking scope.
pub(crate) fn probe(cmd: Command, limit: Duration) -> Result<Output, EngineError> {
    if CANCEL.try_with(|_| ()).is_ok() {
        return tokio::runtime::Handle::current().block_on(execute(cmd, None, limit));
    }
    let run = move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = rt.block_on(execute(cmd, None, limit));
        rt.shutdown_background();
        result
    };
    if tokio::runtime::Handle::try_current().is_err() {
        return run();
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("jbgit-git-probe".into())
        .spawn(move || {
            let _ = tx.send(run());
        })?;
    rx.recv_timeout(limit + Duration::from_secs(1))
        .map_err(|_| EngineError::Other("Git probe timed out".into()))?
}

async fn execute(
    cmd: Command,
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output, EngineError> {
    let mut cancel = CANCEL.try_with(Clone::clone).ok();
    if cancel.as_ref().is_some_and(|rx| rx.has_changed().is_err()) {
        return Err(EngineError::Cancelled);
    }
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, mut tree) = crate::cli::spawn_contained(&mut cmd)?;
    let stdin = child.stdin.take();
    let write = async move {
        if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
            pipe.write_all(bytes).await?;
            // Windows pipes can complete the final buffered write only at flush.
            pipe.flush().await?;
        }
        Ok::<_, std::io::Error>(())
    };
    let wait = async move {
        // Drain both pipes while writing; no detached writer or blocking join.
        let (out, written) = tokio::join!(child.wait_with_output(), write);
        let out = out?;
        if out.status.success() {
            written?;
        }
        Ok::<_, EngineError>(out)
    };
    tokio::pin!(wait);
    let result = tokio::select! {
        result = &mut wait => {
            if result.is_ok() { tree.completed(); }
            return result;
        },
        _ = tokio::time::sleep(timeout) => EngineError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut, format!("Git staging command timed out after {timeout:?}"))),
        _ = async {
            if let Some(rx) = &mut cancel { let _ = rx.changed().await; }
            else { std::future::pending::<()>().await; }
        } => EngineError::Cancelled,
    };
    tree.terminate()?;
    // Reap the direct child and finish the writer. A process that left the
    // Unix group may still hold a pipe, so never wait indefinitely for EOF.
    let _ = tokio::time::timeout(Duration::from_secs(3), wait).await;
    Err(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn successful_exit_cannot_hide_a_rejected_stdin_write() {
        let result = run(|| {
            let git = crate::cli::require_git_executable()?;
            let mut cmd = crate::cli::non_interactive_std_write_command(&git, None);
            cmd.arg("--version");
            output(cmd, Some(&vec![b'x'; 2_000_000]))
        })
        .await;
        assert!(
            matches!(result,Err(EngineError::Io(ref err)) if err.kind()==std::io::ErrorKind::BrokenPipe),
            "{result:?}"
        );
    }

    fn fixture_command(dir: &std::path::Path, role: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.current_dir(dir)
            .env("JBGIT_TEST_PIPE_ROLE", role)
            .args([
                "--exact",
                "stage_process::tests::timeout_interrupts_a_blocked_stdin_and_child",
            ]);
        cmd
    }

    // Each process holds its own OS lock until exit. The descendant also
    // inherits the pipes so a surviving process would keep the writer blocked.
    fn hold_lock(role: &str) {
        let file = std::fs::File::create(format!("{role}.lock")).unwrap();
        file.lock().unwrap();
        std::fs::write(format!("{role}.pid"), std::process::id().to_string()).unwrap();
        if role == "parent" {
            let mut child = fixture_command(std::path::Path::new("."), "descendant")
                .spawn()
                .unwrap();
            child.wait().unwrap();
        } else {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    async fn interrupt_tree(cancel: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let cmd = fixture_command(tmp.path(), "parent");
        let (done, rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(run(move || {
            let result = output(cmd, Some(&vec![1; 4_000_000]));
            let _ = done.send(result);
            Ok(())
        }));
        tokio::time::timeout(Duration::from_secs(10), async {
            while !tmp.path().join("descendant.pid").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fixture did not start");
        let mut locks = Vec::new();
        for role in ["parent", "descendant"] {
            let lock = std::fs::File::options()
                .read(true)
                .write(true)
                .open(tmp.path().join(format!("{role}.lock")))
                .unwrap();
            assert!(matches!(
                lock.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
            locks.push((role, lock));
        }
        if cancel {
            task.abort();
        } else {
            tokio::time::pause();
            tokio::time::advance(COMMAND_TIMEOUT + Duration::from_secs(1)).await;
            tokio::time::resume();
        }
        let result = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .unwrap()
            .unwrap();
        if cancel {
            assert!(matches!(result, Err(EngineError::Cancelled)), "{result:?}");
        } else {
            assert!(
                matches!(result,Err(EngineError::Io(ref e)) if e.kind()==std::io::ErrorKind::TimedOut),
                "{result:?}"
            );
        }
        for (role, lock) in locks {
            let pid = std::fs::read_to_string(tmp.path().join(format!("{role}.pid"))).unwrap();
            lock.try_lock()
                .unwrap_or_else(|e| panic!("{role} pid={pid} still owns lock: {e}"));
        }
        tmp.close().unwrap();
    }

    #[tokio::test]
    async fn timeout_interrupts_a_blocked_stdin_and_child() {
        if let Ok(role) = std::env::var("JBGIT_TEST_PIPE_ROLE") {
            hold_lock(&role);
            return;
        }
        interrupt_tree(false).await;
    }

    #[tokio::test]
    async fn dropping_stage_task_interrupts_a_running_command() {
        interrupt_tree(true).await;
    }
}
