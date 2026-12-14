//! Keep the per-process Git executable override isolated from other tests.
use jbgit_engine::{EngineBackend, EngineEvent, EngineSupervisor, RepoLocation, StatusScanConfig};
use std::{fs, time::Duration};

#[tokio::test]
async fn hanging_worktree_list_falls_back_without_blocking_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let repo = git2::Repository::init(root).unwrap();
    fs::create_dir_all(repo.path().join("worktrees/other")).unwrap();
    let wrapper = root.join(if cfg!(windows) { "git.cmd" } else { "git" });
    #[cfg(windows)]
    fs::write(&wrapper, "@echo off\r\nif \"%1\"==\"--version\" (echo git version 2.45.1& exit /b 0)\r\necho started >started\r\npowershell.exe -NoProfile -Command Start-Sleep 5\r\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(&wrapper, "#!/bin/sh\nif test \"$1\" = --version; then echo git version 2.45.1; exit; fi\necho started >started\nsleep 5\n").unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (handle, mut rx) = EngineSupervisor::start_with_options(
        RepoLocation::discover(root).unwrap(),
        false,
        StatusScanConfig::default(),
        None,
        Some(wrapper.to_str().unwrap().into()),
    )
    .unwrap();
    let wanted = handle.request_repo_snapshot_full();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !root.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("worktree command did not start");
    // The wrapper can write "started" before the worker registers its timeout.
    // Advance repeatedly, keeping a real-time bound shorter than the wrapper's sleep.
    let started = std::time::Instant::now();
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "worktree lookup blocked snapshot after its deadline"
        );
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
        match tokio::time::timeout(Duration::from_millis(20), rx.recv()).await {
            Ok(Some(EngineEvent::RepoSnapshotLoaded { epoch, snapshot })) => {
                assert_eq!(epoch, wanted);
                assert_eq!(snapshot.worktrees.len(), 1);
                return;
            }
            Ok(None) => panic!("no snapshot received"),
            _ => {}
        }
    }
}
