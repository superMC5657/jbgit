use jbgit_core::{FileStatusKind, StageNodeKind, StageTarget};
use jbgit_engine::{EngineBackend, EngineEvent, EngineSupervisor, RepoLocation, TaskRequest};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
enum Selection {
    Directory,
    Alternating,
    Deleted,
}

fn target(path: String) -> StageTarget {
    StageTarget {
        path,
        old_path: None,
        group_kind: StageNodeKind::Staged,
        status_kind: FileStatusKind::Added,
        is_submodule: false,
    }
}

async fn median_unstage(count: usize, selection: Selection) -> Duration {
    let tmp = tempfile::tempdir().unwrap();
    let repo = git2::Repository::init(tmp.path()).unwrap();
    let loc = RepoLocation::discover(tmp.path()).unwrap();
    let file = loc.git_dir.join("index");
    let mut index = git2::Index::open(&file).unwrap();
    let mut entry = git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: git2::IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: 0o100755,
        uid: 0,
        gid: 0,
        file_size: 0,
        flags: 0,
        flags_extended: 0,
        id: repo.blob(b"original").unwrap(),
        path: vec![],
    };
    let mut targets = Vec::new();
    for i in 0..count {
        let path = format!("batch/{i:06}");
        entry.path = path.as_bytes().to_vec();
        index.add(&entry).unwrap();
        if matches!(selection, Selection::Alternating) && i % 2 == 0 {
            targets.push(target(path));
        }
    }
    if targets.is_empty() {
        targets.push(target("batch/".to_owned()));
    }
    let expected = match selection {
        Selection::Deleted => {
            let tree = repo.find_tree(index.write_tree_to(&repo).unwrap()).unwrap();
            let sig = git2::Signature::now("Test", "test@example.com").unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
                .unwrap();
            index.clear().unwrap();
            count
        }
        Selection::Alternating => count / 2,
        Selection::Directory => 0,
    };
    entry.path = b"unselected".to_vec();
    entry.id = repo.blob(b"partial").unwrap();
    index.add(&entry).unwrap();
    index.write().unwrap();
    let original = std::fs::read(&file).unwrap();
    let (handle, mut rx) = EngineSupervisor::start(loc, false).unwrap();
    let mut times = Vec::new();
    for _ in 0..3 {
        std::fs::write(&file, &original).unwrap();
        let req = TaskRequest::UnstageTargets {
            targets: targets.clone(),
        };
        let start = Instant::now();
        let _ = handle.dispatch(req);
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match rx.recv().await.unwrap() {
                    EngineEvent::ExternalFsChanged(s) if s.needs_stage_refresh() => break,
                    EngineEvent::Error(e) => panic!("{e}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        times.push(start.elapsed());
        let result = git2::Index::open(&file).unwrap();
        assert_eq!(result.len(), expected + 1);
        assert_eq!(result.get(expected).unwrap().id, entry.id);
        if expected > 0 {
            let first = result.get(0).unwrap();
            assert_eq!(first.mode, 0o100755);
            assert_eq!(
                first.path,
                if matches!(selection, Selection::Deleted) {
                    b"batch/000000"
                } else {
                    b"batch/000001"
                }
            );
        }
    }
    times.sort();
    times[1]
}

// Run separately on an idle host so unrelated parallel tests do not dominate timing.
#[tokio::test]
#[ignore = "scaling benchmark, run with --ignored --nocapture"]
async fn bulk_unstage_growth() {
    for case in [
        Selection::Directory,
        Selection::Alternating,
        Selection::Deleted,
    ] {
        let small = median_unstage(20_000, case).await;
        let large = median_unstage(160_000, case).await;
        eprintln!("{case:?} 20k={small:?}, 160k={large:?}");
        // Allow twice the linear per-entry cost at 8x the input (quadratic would be 64x).
        assert!(
            large < small * 16,
            "{case:?} grew more than 16x for 8x input"
        );
    }
}
