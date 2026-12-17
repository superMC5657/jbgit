use std::sync::Arc;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use jbgit_core::{
    CommitSummary, FileStatusKind, GitOp, GitOpOutcome, OngoingKind, OngoingStep, RepositoryState,
    ResetMode, StageEntry, StageStatusSnapshot, TodoAction, WorkspaceTab,
};
use jbgit_engine::EngineEvent;
use ratatui::style::Modifier;

use crate::app::{Action, ContextMenuEntryKind, ModalLayer};
use crate::branches_popup::{PopupRow, build_popup_rows};
use crate::dialogs::Dialog;
use crate::hit_test::{HitTarget, OngoingButton};
use crate::views::overlays::context_menu_rect;

use super::{TestSession, find_item, local, oid, row_text, screen_text, snapshot, top_menu};

#[test]
fn narrow_workspace_keeps_tab_and_branch_actions_reachable() {
    let mut snap = snapshot();
    snap.repo_name = "项目工作目录".repeat(5);
    snap.head_branch = Some("feature/新功能和修复".repeat(4));
    snap.refs[0].name = snap.head_branch.clone().unwrap();
    snap.refs[0].ahead_behind = Some((1, 3));
    let mut ts = TestSession::with_snapshot(snap);
    ts.state_mut().i18n = Arc::new(crate::i18n::I18n::load("zh-CN", None));
    for width in [40, 50, 80, 140] {
        let buf = ts.render(width, 16);
        for target in [
            HitTarget::HeaderRepoName,
            HitTarget::BranchWidgetPill,
            HitTarget::HeaderBehindBadge,
            HitTarget::HeaderRefreshButton,
            HitTarget::HeaderHelpButton,
        ] {
            let rect = ts.region_of(|t| t == &target);
            assert!(rect.right() <= width);
        }
        for tab in WorkspaceTab::ALL {
            let rect = ts.region_of(|t| *t == HitTarget::ToolTab(tab));
            assert!(rect.right() <= width);
            assert!(
                (rect.x..rect.right())
                    .any(|x| { buf[(x, rect.y)].symbol() == tab.index().to_string() })
            );
        }
        let (x, y) = ts
            .hit_center_of(|t| *t == HitTarget::ToolTab(WorkspaceTab::Console))
            .unwrap();
        ts.send_mouse(MouseEventKind::Down(MouseButton::Left), x, y);
        assert_eq!(ts.state().active_tab, WorkspaceTab::Console);
    }
}

#[test]
fn narrow_ongoing_header_prioritizes_repo_and_branch_over_duplicate_banner() {
    for lang in ["zh-CN", "en-US"] {
        let i18n = Arc::new(crate::i18n::I18n::load(lang, None));
        let cases = [
            (
                RepositoryState::Merge,
                true,
                i18n.t("banner.header_merging").to_string(),
                Some(i18n.t("ongoing.state_merging").to_string()),
                true,
            ),
            (
                RepositoryState::RebaseInteractive {
                    progress: Some((1, 2)),
                    branch: Some("feature/rebase-me".into()),
                },
                false,
                "1/2".to_string(),
                None,
                true,
            ),
            (
                RepositoryState::Detached,
                false,
                i18n.t("ongoing.state_detached").to_string(),
                None,
                false,
            ),
            (
                RepositoryState::Bisect,
                false,
                i18n.t("ongoing.state_bisecting").to_string(),
                None,
                false,
            ),
        ];
        for (state, keep_branch, state_label, redundant_banner, has_pill_label) in cases {
            let mut snap = snapshot();
            snap.repo_name = "sandbox-repo".into();
            snap.refs[0].ahead_behind = None;
            if !keep_branch {
                snap.head_branch = None;
            }
            let expected = snap
                .head_branch
                .clone()
                .unwrap_or_else(|| snap.head_oid.unwrap().short());
            snap.state = state;
            let mut ts = TestSession::with_snapshot(snap);
            ts.state_mut().i18n = Arc::clone(&i18n);
            let compact_label = state_label.replace(' ', "");
            for active in [false, true] {
                ts.state_mut().loading_snapshot = active;
                for width in [40, 50, 80] {
                    let header = row_text(&ts.render(width, 16), 0).replace(' ', "");
                    let expected_repo = if width > 40 {
                        "sandbox-repo"
                    } else if !has_pill_label {
                        "sandbo"
                    } else if lang == "en-US" && !keep_branch {
                        "sandbox"
                    } else {
                        "sandbox-repo"
                    };
                    assert!(
                        header.contains(expected_repo) && header.contains(&expected),
                        "{lang} width={width} active={active}: {header}"
                    );
                    assert!(
                        header.contains(&compact_label),
                        "{lang} width={width} active={active}: {header}"
                    );
                    if width == 40
                        && let Some(banner) = &redundant_banner
                    {
                        let banner_compact = banner.replace(' ', "");
                        assert!(
                            header.matches(&banner_compact).count()
                                <= usize::from(compact_label.contains(&banner_compact)),
                            "{lang}: {header}"
                        );
                    }
                    if width == 80 {
                        assert!(header.contains('↻'), "{lang} active={active}: {header}");
                        assert!(
                            ts.region_of(|h| *h == HitTarget::HeaderHelpButton).right() <= width
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn branches_popup_empty_query_preserves_all_flat_cjk_branches() {
    let mut snap = snapshot();
    snap.recent_branches.clear();
    let prefix = "修复用户界面分支".repeat(6);
    snap.refs = (0..64)
        .map(|i| local(&format!("{prefix}-{i}"), 2))
        .collect();
    let ts = TestSession::with_snapshot(snap);
    let rows = crate::branches_popup::build_popup_rows(ts.state(), "");
    let branch_names: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            crate::branches_popup::PopupRow::Branch(b) => Some(b.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(branch_names.len(), 64);
    assert_eq!(branch_names[0], format!("{prefix}-0"));
    assert_eq!(branch_names[63], format!("{prefix}-63"));
}

#[test]
fn narrow_popup_spends_one_gap_column_when_upstream_just_fits() {
    let mut snap = snapshot();
    let mut branch = local("feature/very-long-client", 3);
    branch.upstream = Some("origin/dev".into());
    branch.ahead_behind = Some((0, 0));
    snap.refs.push(branch);
    let mut ts = TestSession::with_snapshot(snap);
    ts.dispatch(Action::OpenBranchesPopup {
        query: "client".into(),
    });
    for width in [49, 50, 51] {
        let text = screen_text(&ts.render(width, 16));
        let line = text
            .lines()
            .find(|s| s.contains("feature/very-long-client"))
            .unwrap();
        assert_eq!(line.contains("origin/dev"), width >= 50, "{line}");
        assert!(line.contains('▸'));
    }
}

#[test]
fn branch_filter_keeps_first_occurrence_across_selected_folders_and_leaves() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let pane = &mut ts.state_mut().log.branches;
    pane.select_key("local:feature");
    assert_eq!(
        pane.filter_ref_names(),
        ["feature/dag-layout", "feature/stage-tracker"]
    );
    pane.multi = vec![
        "refs/heads/feature/stage-tracker".into(),
        "local:feature".into(),
        "refs/heads/main".into(),
    ];
    assert_eq!(
        pane.filter_ref_names(),
        ["feature/stage-tracker", "feature/dag-layout", "main"]
    );
}

#[test]
fn popup_groups_remote_folders_once_and_preserves_natural_order() {
    let mut snap = snapshot();
    snap.refs.extend([
        super::remote("origin/topic10/next", 2),
        super::remote("other/topic2/three", 1),
        super::remote("origin/topic2/two", 2),
        super::remote("origin/topic2/one", 2),
    ]);
    let ts = TestSession::with_snapshot(snap);
    let rows = build_popup_rows(ts.state(), "");
    let topics: Vec<_> = rows
        .iter()
        .filter_map(|row| match row {
            PopupRow::Folder(name) if name.starts_with("topic") => Some(name.as_str()),
            PopupRow::Branch(b) if b.short.starts_with("topic") => Some(b.name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        topics,
        [
            "topic2",
            "origin/topic2/one",
            "origin/topic2/two",
            "other/topic2/three",
            "topic10",
            "origin/topic10/next",
        ]
    );
}

#[test]
fn branches_popup_prioritizes_local_name_and_counts_on_narrow_screens() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::OpenBranchesPopup {
        query: "dag".into(),
    });
    let buf = ts.render(50, 16);
    let local = (1..16)
        .map(|y| row_text(&buf, y))
        .find(|s| s.contains("↑1 "))
        .unwrap();
    assert!(local.contains("feature/dag-layout"), "{local}");
    let buf = ts.render(100, 24);
    assert!((0..24).map(|y| row_text(&buf, y)).any(|s| {
        s.contains("feature/dag-layout") && s.contains("origin/feature/") && s.contains("↑1")
    }));
    let layout = crate::branches_popup::popup_layout(buf.area, 65_535, 65_534);
    assert_eq!(layout.scroll + layout.list.height as usize, 65_535);
}

#[test]
fn branches_popup_fuzzy_search_highlights_and_opens_branch_actions() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Commit));
    // `B` opens the global Branches popup everywhere (`Ctrl+`` also works in JetBrains preset).
    ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::BranchesPopup { .. })
    ));
    ts.dispatch(Action::PopModal);
    ts.state_mut().config.keymap =
        crate::config::KeymapConfig::for_preset(crate::config::KeymapPreset::Jetbrains);
    ts.send_key(KeyCode::Char('`'), KeyModifiers::CONTROL);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::BranchesPopup { .. })
    ));
    ts.state_mut().config.keymap =
        crate::config::KeymapConfig::for_preset(crate::config::KeymapPreset::Default);

    // Grouped view: Recent → Local (folders) → Remote.
    let rows = build_popup_rows(ts.state(), "");
    let pos = |pred: &dyn Fn(&PopupRow) -> bool| rows.iter().position(pred).unwrap();
    let recent = pos(&|r| matches!(r, PopupRow::Header(h) if h == "Recent"));
    let locals = pos(&|r| matches!(r, PopupRow::Header(h) if h == "Local Branches"));
    let remotes = pos(&|r| matches!(r, PopupRow::Header(h) if h == "Remote Branches"));
    assert!(recent < locals && locals < remotes);
    assert!(matches!(&rows[recent + 1], PopupRow::Branch(b) if b.name == "feature/stage-tracker"));
    assert!(
        rows.iter()
            .any(|r| matches!(r, PopupRow::Folder(f) if f == "feature"))
    );

    // Typing filters instantly (no need to focus a search box).
    let started = std::time::Instant::now();
    ts.type_str("f/dl");
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    let (query, selected) = match ts.state().modal_stack.last() {
        Some(ModalLayer::BranchesPopup { query, selected }) => (query.clone(), *selected),
        other => panic!("{other:?}"),
    };
    assert_eq!(query, "f/dl");
    let rows = build_popup_rows(ts.state(), &query);
    let PopupRow::Branch(b) = &rows[selected] else {
        panic!("selection must be a branch row");
    };
    assert_eq!(b.name, "feature/dag-layout");
    let chars: Vec<char> = b.name.chars().collect();
    let hl: String = b.indices.iter().map(|&i| chars[i as usize]).collect();
    assert_eq!(hl, "f/dl");

    // Highlighted characters render bold in #548AF7.
    let buf = ts.render(120, 40);
    let text = screen_text(&buf);
    assert!(text.contains("Git Branches (jbgit)"), "{text}");
    let y = (0..40)
        .find(|&y| row_text(&buf, y).contains("feature/dag-layout"))
        .unwrap();
    let line = row_text(&buf, y);
    let x0 = line.find("feature/dag-layout").unwrap();
    let x0 = line[..x0].chars().count() as u16;
    let cell = &buf[(x0, y)];
    assert_eq!(cell.fg, ts.state().theme.fg_accent_link);
    assert!(cell.modifier.contains(Modifier::BOLD));
    let plain = &buf[(x0 + 1, y)]; // 'e' is not matched
    assert_ne!(plain.fg, ts.state().theme.fg_accent_link);

    // Up / Down skip header rows.
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    if let Some(ModalLayer::BranchesPopup { selected, query }) = ts.state().modal_stack.last() {
        let rows = build_popup_rows(ts.state(), query);
        assert!(rows[*selected].selectable());
    }
    ts.send_key(KeyCode::Up, KeyModifiers::NONE);

    // Enter opens the cascading action submenu beside the popup.
    let _ = ts.render(120, 40);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let (items, _, depth) = top_menu(ts.state());
    assert_eq!(depth, 0);
    for label in [
        "Checkout",
        "New Branch from",
        "Checkout and Rebase onto",
        "Show Diff with Working Tree",
        "Rebase 'main' onto",
        "Merge 'feature/dag-layout' into 'main'",
        "Update",
        "Push…",
        "Rename…",
        "Delete",
    ] {
        find_item(items, label);
    }
    let Some(ModalLayer::ContextMenu {
        parent: Some(p), ..
    }) = ts.state().modal_stack.last()
    else {
        panic!("submenu must hang off the popup");
    };
    let sub = context_menu_rect(ts.state().terminal_area, (0, 0), Some(*p), items);
    assert!(
        sub.x >= p.rect.right(),
        "submenu opens to the right of the popup"
    );

    // Running an action closes both the submenu and the popup.
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('c'), KeyModifiers::NONE);
    assert!(ts.state().modal_stack.is_empty());
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::Checkout {
            target: "feature/dag-layout".into(),
            detach: false,
        }]
    );
}

#[test]
fn remote_checkout_tracks_new_branch_or_asks_when_diverged() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let _ = ts.take_requests();
    ts.dispatch(Action::CheckoutRemoteBranch {
        remote_ref: "origin/feature-new".into(),
    });
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::CheckoutNewBranch {
            name: "feature-new".into(),
            start: "origin/feature-new".into(),
            track: true,
            force: false,
        }]
    );

    // Local `feature/dag-layout` (c5) has 1 commit not in origin (c4) → dialog.
    ts.dispatch(Action::CheckoutRemoteBranch {
        remote_ref: "origin/feature/dag-layout".into(),
    });
    assert!(ts.take_git_ops().is_empty());
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!("diverged checkout must ask");
    };
    let Dialog::Choice(c) = d.as_ref() else {
        panic!()
    };
    let labels: Vec<&str> = c.options.iter().map(|o| o.label.as_str()).collect();
    assert!(labels.iter().any(|l| l.starts_with("Checkout local")));
    assert!(
        labels
            .iter()
            .any(|l| l.starts_with("Reset 'feature/dag-layout'"))
    );
    assert!(labels.contains(&"New Branch…"));
}

#[test]
fn delete_branch_guard_and_restore_notification() {
    let mut ts = TestSession::with_snapshot(snapshot());
    // Use a branch with commits outside HEAD to exercise the unmerged delete guard.
    let mut snap = snapshot();
    std::sync::Arc::make_mut(&mut snap.commits).insert(
        0,
        CommitSummary {
            oid: oid(40),
            parents: vec![oid(3)],
            subject: "side work".into(),
            ..Default::default()
        },
    );
    snap.refs.push(local("topic", 40));
    ts.deliver_engine_event(EngineEvent::RepoSnapshotLoaded {
        snapshot: Arc::new(snap),
        epoch: 2,
    });
    let _ = ts.take_requests();

    // Merged branch: plain `-d` straight away.
    ts.dispatch(Action::PromptDeleteBranch {
        name: "bugfix/unmerged".into(),
    });
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::DeleteBranch {
            name: "bugfix/unmerged".into(),
            force: false,
            tip: oid(3),
        }]
    );

    // Unmerged: warning with commit count + Force Delete.
    ts.dispatch(Action::PromptDeleteBranch {
        name: "topic".into(),
    });
    assert!(ts.take_git_ops().is_empty());
    let buf = ts.render(120, 40);
    let text = screen_text(&buf);
    assert!(text.contains("Delete Unmerged Branch"), "{text}");
    assert!(text.contains("1 commit(s) not merged"), "{text}");
    assert!(text.contains("Force Delete (-D)"), "{text}");
    // Default focus is Cancel; Left moves to Force Delete.
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let op = GitOp::DeleteBranch {
        name: "topic".into(),
        force: true,
        tip: oid(40),
    };
    assert_eq!(ts.take_git_ops(), vec![op.clone()]);

    // Success → footer notification with [Restore Branch] → restores the tip.
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::ok(op)));
    let buf = ts.render(120, 40);
    let footer = row_text(&buf, 39);
    assert!(footer.contains("Deleted branch 'topic'"), "{footer}");
    assert!(footer.contains("[Restore Branch]"), "{footer}");
    let r = ts.region_of(|t| matches!(t, HitTarget::NotificationAction));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::RestoreBranch {
            name: "topic".into(),
            oid: oid(40),
        }]
    );
    assert!(ts.state().notification.is_none());
}

#[test]
fn new_branch_dialog_validates_name_inline_and_blocks_confirm() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::Dialog(_))
    ));
    // Auto-sanitize is ON by default: disable via Alt+S to exercise raw invalid inputs.
    ts.send_key(KeyCode::Char('s'), KeyModifiers::ALT);

    for (input, err) in [
        ("bad name", "cannot contain spaces"),
        ("a..b", "cannot contain '..'"),
        ("-x", "cannot start with '-'"),
        ("main", "Branch 'main' already exists"),
    ] {
        ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
        ts.type_str(input);
        let buf = ts.render(120, 40);
        let text = screen_text(&buf);
        assert!(text.contains(err), "{input:?}: {text}");
        ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(ts.take_git_ops().is_empty(), "{input:?} must not confirm");
        assert!(matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(_))
        ));
        // The OK button renders disabled (muted).
        let ok = ts.region_of(|t| {
            matches!(
                t,
                HitTarget::DialogButton(crate::hit_test::DialogButtonKind::Confirm)
            )
        });
        assert_eq!(buf[(ok.x + 1, ok.y)].fg, ts.state().theme.fg_muted);
    }
    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    ts.type_str("feature/ok");
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::CheckoutNewBranch {
            name: "feature/ok".into(),
            start: oid(12).to_string(),
            track: false,
            force: false,
        }]
    );
    assert!(ts.state().modal_stack.is_empty());
}

#[test]
fn branches_popup_search_excludes_ongoing_actions_until_cleared() {
    let mut snap = snapshot();
    snap.state = RepositoryState::RebaseMerge {
        progress: Some((2, 5)),
        branch: Some("feat/dag".into()),
    };
    let mut ts = TestSession::with_snapshot(snap);
    ts.send_key(KeyCode::Char('B'), KeyModifiers::SHIFT);
    ts.type_str("f/dl");
    let matches = build_popup_rows(ts.state(), "f/dl");
    assert!(matches.iter().any(|r| matches!(r, PopupRow::Branch(_))));
    assert!(!matches.iter().any(|r| matches!(r, PopupRow::Ongoing(_))));

    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    ts.type_str("zzzznever");
    let buf = ts.render(120, 40);
    let list = crate::branches_popup::popup_layout(ts.state().terminal_area, 0, 0).list;
    assert!(row_text(&buf, list.y).contains(ts.state().i18n.t("view.branches_popup.empty")));
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    ts.send_key(KeyCode::Right, KeyModifiers::NONE);
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), list.x + 1, list.y);
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::BranchesPopup { query, .. }) if query == "zzzznever"
    ));
    assert!(ts.take_git_ops().is_empty());

    ts.send_key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    let _ = ts.render(120, 40);
    let r = ts.region_of(|t| matches!(t, HitTarget::BranchPopupRow(0)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), r.x + 1, r.y);
    let (items, _, _) = top_menu(ts.state());
    find_item(items, ts.state().i18n.t("menu.branch.skip_commit"));
}

#[test]
fn ongoing_banner_shows_state_progress_and_buttons_run_steps() {
    let mut snap = snapshot();
    snap.state = RepositoryState::RebaseMerge {
        progress: Some((2, 5)),
        branch: Some("feat/dag".into()),
    };
    snap.ongoing_onto = Some("main".into());
    let mut ts = TestSession::with_snapshot(snap);
    ts.deliver_engine_event(EngineEvent::StageStatusLoaded {
        status: Arc::new(StageStatusSnapshot {
            conflicted: vec![StageEntry {
                path: "src/graph.rs".into(),
                old_path: None,
                kind: FileStatusKind::Conflicted,
            }],
            ..Default::default()
        }),
        epoch: 1,
    });
    let _ = ts.take_requests();

    for tab in [WorkspaceTab::Log, WorkspaceTab::Commit] {
        ts.dispatch(Action::SwitchTab(tab));
        let buf = ts.render(140, 40);
        let banner = row_text(&buf, 2);
        assert!(
            banner.contains("⚠ REBASING feat/dag onto main (Step 2/5) — 1 conflicted file"),
            "{banner}"
        );
        for b in ["[ Resolve ]", "[ Continue ]", "[ Skip ]", "[ Abort ]"] {
            assert!(banner.contains(b), "{b} missing: {banner}");
        }
        let header = row_text(&buf, 0);
        assert!(header.contains("Rebasing 2/5"), "{header}");
    }

    // Continue is refused while conflicts remain.
    let r = ts.region_of(|t| matches!(t, HitTarget::OngoingBanner(OngoingButton::Continue)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), r.x + 2, r.y);
    assert!(ts.take_git_ops().is_empty());
    assert!(
        ts.state()
            .status_notice
            .as_deref()
            .unwrap_or("")
            .contains("conflicted")
    );

    let r = ts.region_of(|t| matches!(t, HitTarget::OngoingBanner(OngoingButton::Abort)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), r.x + 2, r.y);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::Ongoing {
            kind: OngoingKind::Rebase,
            step: OngoingStep::Abort,
        }]
    );

    // Resolve jumps to the conflicted file in the Commit tab.
    ts.dispatch(Action::SwitchTab(WorkspaceTab::Log));
    let _ = ts.render(140, 40);
    let r = ts.region_of(|t| matches!(t, HitTarget::OngoingBanner(OngoingButton::Resolve)));
    ts.send_mouse(MouseEventKind::Down(MouseButton::Left), r.x + 2, r.y);
    assert_eq!(ts.state().active_tab, WorkspaceTab::Commit);
    let row = ts.state().stage_workbench.selected_row().unwrap();
    assert!(
        matches!(&row.kind, jbgit_core::StageTreeRowKind::File { path, .. } if path == "src/graph.rs")
    );
}

#[test]
fn smart_operation_dialog_offers_stash_and_force_checkout() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let op = GitOp::Checkout {
        target: "feature/dag-layout".into(),
        detach: false,
    };
    ts.state_mut().git_ops_running = 1;
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::failed(
        op.clone(),
        jbgit_core::GitFailure::LocalChangesOverwritten {
            files: vec!["src/app.rs".into()],
        },
    )));
    assert_eq!(ts.state().git_ops_running, 0);
    let buf = ts.render(120, 40);
    let text = screen_text(&buf);
    assert!(text.contains("Smart Checkout"), "{text}");
    assert!(text.contains("src/app.rs"), "{text}");
    assert!(text.contains("Force Checkout (Discard Local)"), "{text}");
    let _ = ts.take_requests();
    ts.send_key(KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(ts.take_git_ops(), vec![GitOp::Smart(Box::new(op))]);
    assert!(ts.state().modal_stack.is_empty());

    // Merge failures offer Smart Merge (no force option).
    ts.deliver_engine_event(EngineEvent::GitOpFinished(GitOpOutcome::failed(
        GitOp::Merge {
            rev: "feature/dag-layout".into(),
            options: Default::default(),
        },
        jbgit_core::GitFailure::LocalChangesOverwritten { files: vec![] },
    )));
    let Some(ModalLayer::Dialog(d)) = ts.state().modal_stack.last() else {
        panic!()
    };
    let Dialog::Choice(c) = d.as_ref() else {
        panic!()
    };
    let labels: Vec<&str> = c.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, vec!["Smart Merge", "Cancel"]);
    assert!(
        !c.body.iter().any(|l| l.is_empty()),
        "empty files fallback should not emit an orphan blank line: {:?}",
        c.body
    );
}

#[test]
fn smart_merge_success_with_stash_kept_offers_unstash_not_resolve_conflicts() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let mut outcome = GitOpOutcome::ok(GitOp::Smart(Box::new(GitOp::Merge {
        rev: "feature/dag-layout".into(),
        options: Default::default(),
    })));
    outcome.stash_kept = true;
    ts.deliver_engine_event(EngineEvent::GitOpFinished(outcome));
    let note = ts
        .state()
        .notification
        .clone()
        .expect("expected stash_kept notification");
    assert!(note.text.contains("stash@{0}"), "{}", note.text);
    let (_, actions) = note.action.expect("expected Unstash action");
    assert!(
        !actions.iter().any(|a| matches!(a, Action::OngoingResolve)),
        "must not offer OngoingResolve when stash restore failed without conflicts: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| matches!(
            a,
            Action::RunGitOp(GitOp::StashApply {
                index: 0,
                pop: true,
                ..
            })
        )),
        "expected StashApply action: {actions:?}"
    );
}

#[test]
fn reset_dialog_defaults_to_mixed_and_hard_needs_second_confirmation() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SelectLogRow(3));
    let items = crate::menus::log_commit_menu_items(ts.state());
    let reset = find_item(&items, "Reset Current Branch to Here");
    let ContextMenuEntryKind::Action(actions) = &reset.kind else {
        panic!()
    };
    let _ = ts.take_requests();
    ts.dispatch_many(actions.clone());
    let buf = ts.render(120, 40);
    let text = screen_text(&buf);
    for m in ["( ) Soft", "(•) Mixed", "( ) Hard", "( ) Keep", "DATA LOSS"] {
        assert!(text.contains(m), "{m} missing: {text}");
    }
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::Reset {
            mode: ResetMode::Mixed,
            target: oid(9),
        }]
    );

    ts.dispatch_many(actions.clone());
    ts.send_key(KeyCode::Char('h'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        ts.take_git_ops().is_empty(),
        "hard reset needs a second confirmation"
    );
    let buf = ts.render(120, 40);
    assert!(screen_text(&buf).contains("All uncommitted changes"));
    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::Reset {
            mode: ResetMode::Hard,
            target: oid(9),
        }]
    );

    // Keep mode via mnemonic.
    ts.dispatch_many(actions.clone());
    ts.send_key(KeyCode::Char('k'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        ts.take_git_ops(),
        vec![GitOp::Reset {
            mode: ResetMode::Keep,
            target: oid(9),
        }]
    );
}

#[test]
fn interactive_rebase_dialog_reorders_and_sets_actions() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::SelectLogRow(2)); // c10
    let items = crate::menus::log_commit_menu_items(ts.state());
    let ContextMenuEntryKind::Action(actions) =
        &find_item(&items, "Interactive Rebase from Here").kind
    else {
        panic!()
    };
    let _ = ts.take_requests();
    ts.dispatch_many(actions.clone());
    let buf = ts.render(140, 40);
    let text = screen_text(&buf);
    assert!(text.contains("Interactive Rebase from"), "{text}");
    // Entries: c10, c11, c12. Move c10 down, drop c11 (now first), fixup c12.
    ts.send_key(KeyCode::Down, KeyModifiers::ALT);
    ts.send_key(KeyCode::Up, KeyModifiers::NONE);
    ts.send_key(KeyCode::Char('x'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Down, KeyModifiers::NONE);
    ts.send_key(KeyCode::Char('f'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    let ops = ts.take_git_ops();
    let [GitOp::RewriteHistory { base, todo, .. }] = ops.as_slice() else {
        panic!("{ops:?}")
    };
    assert_eq!(*base, Some(oid(9)));
    let plan: Vec<(jbgit_core::Oid, TodoAction)> = todo.iter().map(|e| (e.oid, e.action)).collect();
    assert_eq!(
        plan,
        vec![
            (oid(11), TodoAction::Drop),
            (oid(10), TodoAction::Pick),
            (oid(12), TodoAction::Fixup),
        ]
    );

    // Squashing the first kept commit is rejected inline.
    ts.dispatch_many(actions.clone());
    ts.send_key(KeyCode::Char('s'), KeyModifiers::NONE);
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ts.take_git_ops().is_empty());
    assert!(matches!(
        ts.state().modal_stack.last(),
        Some(ModalLayer::Dialog(_))
    ));
}

#[test]
fn choice_dialog_confirm_brackets_focused_button() {
    let mut ts = TestSession::with_snapshot(snapshot());
    ts.dispatch(Action::OpenDialog(Box::new(Dialog::Choice(
        crate::dialogs::ChoiceDialog::confirm(
            "Remove Worktree",
            vec!["Remove this worktree?".into()],
            "Remove",
            "Cancel",
            Vec::new(),
        ),
    ))));

    let initial = screen_text(&ts.render(120, 40));
    assert!(initial.contains("[Cancel]"), "{initial}");
    assert!(!initial.contains("[Remove]"), "{initial}");

    ts.send_key(KeyCode::Left, KeyModifiers::NONE);
    let moved = screen_text(&ts.render(120, 40));
    assert!(moved.contains("[Remove]"), "{moved}");
    assert!(!moved.contains("[Cancel]"), "{moved}");
}

#[test]
fn branches_popup_space_toggles_favorite_and_submenu_f2_opens_rename_dialog() {
    let mut ts = TestSession::with_snapshot(snapshot());
    let _ = ts.render(140, 40);

    // Open BranchesPopup and locate local branch `bugfix/unmerged`.
    ts.dispatch(Action::OpenBranchesPopup {
        query: String::new(),
    });
    let rows = crate::branches_popup::build_popup_rows(ts.state(), "");
    let feat_idx = rows
        .iter()
        .position(|r| {
            matches!(
                r,
                crate::branches_popup::PopupRow::Branch(b)
                    if b.name == "bugfix/unmerged" && b.kind == jbgit_core::RefKind::LocalBranch
            )
        })
        .expect("bugfix/unmerged row in BranchesPopup");
    ts.dispatch(Action::PopupSetState {
        query: String::new(),
        selected: feat_idx,
    });
    assert!(
        !ts.state()
            .log
            .branches
            .settings
            .favorites
            .is_favorite("refs/heads/bugfix/unmerged", "bugfix/unmerged")
    );

    // Pressing Space toggles favorite ON and keeps selection on `bugfix/unmerged`.
    ts.send_key(KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(
        ts.state()
            .log
            .branches
            .settings
            .favorites
            .is_favorite("refs/heads/bugfix/unmerged", "bugfix/unmerged"),
        "Space in BranchesPopup must favorite the selected branch"
    );
    let selected_after_fav = match ts.state().modal_stack.last() {
        Some(ModalLayer::BranchesPopup { selected, .. }) => *selected,
        other => panic!("expected BranchesPopup to remain open, got {other:?}"),
    };
    let rows_after_fav = crate::branches_popup::build_popup_rows(ts.state(), "");
    assert!(
        matches!(
            rows_after_fav.get(selected_after_fav),
            Some(crate::branches_popup::PopupRow::Branch(b))
                if b.full_ref == "refs/heads/bugfix/unmerged"
        ),
        "selection should follow favorited branch in BranchesPopup"
    );

    // Pressing Space again toggles favorite OFF.
    ts.send_key(KeyCode::Char(' '), KeyModifiers::NONE);
    assert!(
        !ts.state()
            .log
            .branches
            .settings
            .favorites
            .is_favorite("refs/heads/bugfix/unmerged", "bugfix/unmerged"),
        "second Space in BranchesPopup must unfavorite the selected branch"
    );

    // Pressing Enter opens the branch action submenu; pressing F2 triggers Rename dialog.
    ts.send_key(KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::ContextMenu { .. })
        ),
        "Enter on branch row in BranchesPopup should open submenu"
    );
    ts.send_key(KeyCode::F(2), KeyModifiers::NONE);
    assert!(
        matches!(
            ts.state().modal_stack.last(),
            Some(ModalLayer::Dialog(d)) if matches!(
                d.as_ref(),
                Dialog::Input(inp) if matches!(
                    inp.intent,
                    crate::dialogs::InputIntent::RenameBranch { ref old } if old == "bugfix/unmerged"
                )
            )
        ),
        "F2 inside branch submenu must open RenameBranch dialog, got {:?}",
        ts.state().modal_stack.last()
    );
}

#[test]
fn escape_closes_reflog_tree_browser_search_tree_browser_and_annotate_even_with_modifiers() {
    let mut ts = TestSession::with_snapshot(snapshot());

    // 1. Reflog closes on plain Esc and modified Esc.
    for mods in [KeyModifiers::NONE, KeyModifiers::CONTROL, KeyModifiers::ALT] {
        ts.dispatch(Action::OpenReflog("HEAD".into()));
        assert!(ts.state().modal_stack.reflog().is_some());
        ts.send_key(KeyCode::Esc, mods);
        assert!(
            ts.state().modal_stack.reflog().is_none(),
            "Reflog must close on Esc with modifiers={mods:?}"
        );
    }

    // 2. TreeBrowserSearch closes search first, then TreeBrowser closes on plain & modified Esc.
    for mods in [KeyModifiers::NONE, KeyModifiers::CONTROL, KeyModifiers::ALT] {
        ts.dispatch(Action::OpenTreeBrowser { oid: oid(12) });
        assert!(ts.state().modal_stack.tree_browser().is_some());
        ts.send_key(KeyCode::Char('/'), KeyModifiers::NONE);
        assert!(ts.state().modal_stack.tree_browser().unwrap().search_open);
        ts.send_key(KeyCode::Esc, mods);
        assert!(
            !ts.state().modal_stack.tree_browser().unwrap().search_open,
            "TreeBrowserSearch must close on Esc with modifiers={mods:?}"
        );
        ts.send_key(KeyCode::Esc, mods);
        assert!(
            ts.state().modal_stack.tree_browser().is_none(),
            "TreeBrowser must close on Esc with modifiers={mods:?}"
        );
    }

    // 3. Annotate closes on plain Esc and modified Esc.
    for mods in [KeyModifiers::NONE, KeyModifiers::CONTROL, KeyModifiers::ALT] {
        ts.dispatch(Action::OpenAnnotate {
            path: "src/app.rs".into(),
            rev: Some(oid(12)),
        });
        assert!(ts.state().modal_stack.annotate().is_some());
        ts.send_key(KeyCode::Esc, mods);
        assert!(
            ts.state().modal_stack.annotate().is_none(),
            "Annotate must close on Esc with modifiers={mods:?}"
        );
    }
}
