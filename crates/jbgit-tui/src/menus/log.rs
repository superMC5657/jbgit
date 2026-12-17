use jbgit_core::{
    ChangeRowKind, DetailsMode, FileStatusKind, FixupKind, GitOp, Oid, PatchSource, RebaseOptions,
    RefInfo, RefKind, plan_squash_todo,
};

use crate::app::{Action, AppState, ChangesHost, ContextMenuItem, DiffScope, PopupKind};
use crate::config::KeymapScope;
use crate::dialogs::{
    ChoiceDialog, Dialog, InputDialog, InputIntent, InputValidation, MessageDialog, MessageIntent,
    RebaseTodoDialog, new_branch_dialog, reset_dialog,
};
use crate::keymap::{KeyAction, catalog};

use super::{branch_menu_items, dialog, ellipsize, local_names, op, run};

/// A moved cursor need not be marked. Opening the menu must not replace
/// the marked set or take single-commit actions against an unmarked row.
pub(crate) fn log_menu_row(state: &AppState) -> usize {
    let graph = &state.log.graph;
    if graph.is_row_selected(graph.selected_idx) {
        graph.selected_idx
    } else {
        graph
            .selected_rows_vec()
            .first()
            .copied()
            .unwrap_or(graph.selected_idx)
    }
}

pub(crate) fn commit_stat_probe(oid: Oid) -> Action {
    Action::RunCliProbe(vec!["show".into(), "--stat".into(), oid.to_string()])
}

/// Inline the usual handful of refs. A repo may have thousands of tags on a
/// single commit; keep the overflow rows lightweight and identity-preserving.
fn commit_ref_items(state: &AppState, target: Oid, refs: &[RefInfo]) -> Vec<ContextMenuItem> {
    const INLINE_PER_KIND: usize = 4;
    let mut inline = Vec::new();
    let mut more = Vec::new();
    for tags in [false, true] {
        for (i, (ref_index, r)) in refs
            .iter()
            .enumerate()
            .filter(|(_, r)| r.target_oid == target && (r.kind == RefKind::Tag) == tags)
            .enumerate()
        {
            let label_key = if tags {
                "menu.log.tag_sub"
            } else {
                "menu.log.branch_sub"
            };
            let glyphs = state.glyph_mode.symbols();
            let icon = match r.kind {
                RefKind::Tag => glyphs.tag,
                RefKind::RemoteBranch => glyphs.remote_branch,
                _ => glyphs.local_branch,
            };
            if i < INLINE_PER_KIND {
                let label = state
                    .i18n
                    .t_fmt(label_key, &[("name", &ellipsize(&r.name, 28))]);
                inline.push(
                    ContextMenuItem::submenu(
                        label,
                        (!tags && i == 0).then_some('b'),
                        branch_menu_items(state, &r.name, r.kind),
                    )
                    .icon(icon),
                );
            } else {
                let label = state.i18n.t_fmt(label_key, &[("name", &r.name)]);
                more.push(ContextMenuItem {
                    kind: crate::app::ContextMenuEntryKind::RefSubmenu {
                        name: r.name.clone(),
                        kind: r.kind,
                        target,
                        ref_index,
                    },
                    ..ContextMenuItem::submenu(label, None, Vec::new()).icon(icon)
                });
            }
        }
    }
    if !more.is_empty() {
        let label = state
            .i18n
            .t_fmt("menu.log.more_refs", &[("count", &more.len().to_string())]);
        inline.push(ContextMenuItem::submenu(label, Some('+'), more));
    }
    inline
}

/// Full Log commit-row menu for the current selection (§3.1).
pub fn log_commit_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let Some(snap) = state.repo_snapshot.as_deref() else {
        return Vec::new();
    };
    let primary_row = log_menu_row(state);
    let cursor_on_target = primary_row == state.log.graph.selected_idx;
    let Some(primary) = state.log_commit_at(primary_row).cloned() else {
        return Vec::new();
    };
    let oids = state.selected_commits_oldest_first();
    let n = oids.len().max(1);
    let n_str = n.to_string();
    let single = n == 1;
    let short = primary.oid.short();
    let head = snap.head_oid;
    let branch = snap.head_branch.clone();
    let cur = branch.clone().unwrap_or_else(|| "HEAD".into());
    let no_ongoing = state.require_no_ongoing();
    let i18n = &state.i18n;
    let checkout_sc =
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::Checkout);
    let compare_sc = super::active_shortcut(state, &KeyAction::CompareOrDiff);
    let uncommit_sc =
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::Uncommit);
    let reword_sc =
        catalog::all_shortcuts_for_action(state, &[KeymapScope::Log], &KeyAction::Reword);
    let new_branch_sc =
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::NewBranch);
    let copy_sc = catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::CopyHash);
    let goto_sc =
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::GotoRevision);
    let need_single = |what: &str| i18n.t_fmt("menu.log.need_single", &[("what", what)]);
    let mut items = Vec::new();

    // ── Checkout & compare ──
    let locals: Vec<String> = snap
        .refs
        .iter()
        .filter(|r| r.kind == RefKind::LocalBranch && r.target_oid == primary.oid)
        .map(|r| r.name.clone())
        .collect();
    let checkout_label = i18n.t_fmt("menu.log.checkout_revision", &[("short", &short)]);
    let checkout = if locals.is_empty() || !single {
        run(
            checkout_label,
            Some('c'),
            checkout_sc.as_deref().filter(|_| cursor_on_target),
            op(GitOp::Checkout {
                target: primary.oid.to_string(),
                detach: true,
            }),
        )
    } else {
        let mut sub: Vec<ContextMenuItem> = locals
            .iter()
            .map(|b| {
                run(
                    i18n.t_fmt("menu.log.checkout_branch", &[("name", b)]),
                    None,
                    None,
                    op(GitOp::Checkout {
                        target: b.clone(),
                        detach: false,
                    }),
                )
                .icon("⎇")
            })
            .collect();
        sub.push(run(
            i18n.t_fmt("menu.log.checkout_detached", &[("short", &short)]),
            Some('d'),
            None,
            op(GitOp::Checkout {
                target: primary.oid.to_string(),
                detach: true,
            }),
        ));
        ContextMenuItem::submenu(checkout_label, Some('c'), sub)
    };
    items.push(
        checkout
            .icon("⎇")
            .enabled_if(single, need_single(i18n.t("menu.branch.checkout")))
            .require(no_ongoing.clone()),
    );
    let compare_local_lbl = i18n.t("menu.log.compare_with_local");
    items.push(
        run(
            compare_local_lbl,
            Some('d'),
            None,
            vec![Action::CompareWithLocal {
                target: primary.oid,
            }],
        )
        .enabled_if(single, need_single(compare_local_lbl)),
    );
    let compare_versions = match oids.as_slice() {
        [base, target] => vec![Action::CompareVersions {
            base: *base,
            target: *target,
        }],
        _ => Vec::new(),
    };
    items.push(
        run(
            i18n.t("menu.log.compare_versions"),
            None,
            compare_sc.as_deref().filter(|_| n == 2),
            compare_versions,
        )
        .enabled_if(n == 2, i18n.t("menu.log.compare_need_two")),
    );
    if single {
        items.push(run(
            i18n.t_fmt("menu.log.show_stat", &[("short", &short)]),
            None,
            None,
            vec![commit_stat_probe(primary.oid)],
        ));
    }
    items.push(ContextMenuItem::separator());

    // ── Cherry-pick & revert ──
    let in_head: Vec<bool> = oids.iter().map(|o| state.is_ancestor_of_head(*o)).collect();
    let merge_commit_in_selection = oids
        .iter()
        .find_map(|o| snap.commit(o).filter(|c| c.parents.len() > 1));
    let mainline_dialog = |is_revert: bool, no_commit: bool, record_origin: bool| -> Vec<Action> {
        if let Some(merge_c) = merge_commit_in_selection {
            let merge_short = merge_c.oid.short();
            let mut opts: Vec<crate::dialogs::ChoiceOption> = merge_c
                .parents
                .iter()
                .enumerate()
                .map(|(i, p_oid)| {
                    let parent_num = (i + 1) as u8;
                    let p_num_s = parent_num.to_string();
                    let p_short = p_oid.short();
                    let p_subj = snap
                        .commits
                        .iter()
                        .find(|c| c.oid == *p_oid)
                        .map(|c| ellipsize(&c.subject, 44))
                        .unwrap_or_default();
                    let git_op = if is_revert {
                        let mut newest_first = oids.clone();
                        newest_first.reverse();
                        GitOp::Revert {
                            oids: newest_first,
                            no_commit,
                            mainline: Some(parent_num),
                        }
                    } else {
                        GitOp::CherryPick {
                            oids: oids.clone(),
                            no_commit,
                            record_origin,
                            mainline: Some(parent_num),
                        }
                    };
                    crate::dialogs::ChoiceOption::new(
                        i18n.t_fmt(
                            "dialog.mainline.parent_option",
                            &[("n", &p_num_s), ("short", &p_short), ("subject", &p_subj)],
                        ),
                        char::from_digit(u32::from(parent_num), 10),
                        op(git_op),
                    )
                })
                .collect();
            opts.push(crate::dialogs::ChoiceOption::new(
                i18n.cancel(),
                Some('c'),
                Vec::new(),
            ));
            let title_key = if is_revert {
                "dialog.mainline.revert_title"
            } else {
                "dialog.mainline.cherry_pick_title"
            };
            dialog(Dialog::Choice(ChoiceDialog::buttons(
                i18n.t(title_key),
                vec![i18n.t_fmt(
                    "dialog.mainline.prompt",
                    &[
                        ("short", &merge_short),
                        ("subject", &ellipsize(&merge_c.subject, 48)),
                    ],
                )],
                opts,
            )))
        } else if is_revert {
            let mut newest_first = oids.clone();
            newest_first.reverse();
            op(GitOp::Revert {
                oids: newest_first,
                no_commit,
                mainline: None,
            })
        } else {
            op(GitOp::CherryPick {
                oids: oids.clone(),
                no_commit,
                record_origin,
                mainline: None,
            })
        }
    };
    items.push(
        run(
            if single {
                i18n.t("menu.log.cherry_pick").to_string()
            } else {
                i18n.t_fmt("menu.log.cherry_pick_many", &[("count", &n_str)])
            },
            Some('p'),
            None,
            mainline_dialog(false, false, false),
        )
        .icon("⇉")
        .enabled_if(
            !in_head.iter().any(|b| *b),
            i18n.t("menu.log.cherry_pick_in_head"),
        )
        .enabled_if(head.is_some(), i18n.t("menu.log.no_current_branch"))
        .require(no_ongoing.clone()),
    );
    items.push(
        run(
            i18n.t("menu.log.cherry_pick_no_commit"),
            None,
            None,
            mainline_dialog(false, true, false),
        )
        .enabled_if(
            !in_head.iter().any(|b| *b),
            i18n.t("menu.log.cherry_pick_in_head"),
        )
        .enabled_if(head.is_some(), i18n.t("menu.log.no_current_branch"))
        .require(no_ongoing.clone()),
    );
    items.push(
        run(
            i18n.t("menu.log.cherry_pick_record_origin"),
            None,
            None,
            mainline_dialog(false, false, true),
        )
        .enabled_if(
            !in_head.iter().any(|b| *b),
            i18n.t("menu.log.cherry_pick_in_head"),
        )
        .enabled_if(head.is_some(), i18n.t("menu.log.no_current_branch"))
        .require(no_ongoing.clone()),
    );
    items.push(
        run(
            if single {
                i18n.t("menu.log.revert_commit").to_string()
            } else {
                i18n.t_fmt("menu.log.revert_many", &[("count", &n_str)])
            },
            Some('v'),
            None,
            mainline_dialog(true, false, false),
        )
        .enabled_if(
            in_head.iter().all(|b| *b),
            i18n.t("menu.log.revert_not_in_head"),
        )
        .require(no_ongoing.clone()),
    );
    items.push(
        run(
            i18n.t("menu.log.revert_no_commit"),
            None,
            None,
            mainline_dialog(true, true, false),
        )
        .enabled_if(
            in_head.iter().all(|b| *b),
            i18n.t("menu.log.revert_not_in_head"),
        )
        .require(no_ongoing.clone()),
    );
    let reset_lbl = i18n.t("menu.log.reset_current_branch");
    items.push(
        run(
            reset_lbl,
            Some('r'),
            None,
            dialog(reset_dialog(primary.oid, &primary.subject, &cur, i18n)),
        )
        .enabled_if(single, need_single(reset_lbl))
        .require(no_ongoing.clone()),
    );
    items.push(ContextMenuItem::from_command(
        i18n.t("menu.log.uncommit"),
        Some('u'),
        uncommit_sc.as_deref().filter(|_| cursor_on_target),
        catalog::commit_uncommit(state),
    ));
    items.push(ContextMenuItem::separator());

    // ── History rewriting ──
    let reword_lbl = i18n.t("menu.log.reword");
    items.push(
        ContextMenuItem::from_command(
            reword_lbl,
            Some('w'),
            reword_sc.as_deref().filter(|_| cursor_on_target),
            catalog::commit_reword(state),
        )
        .icon("✎"),
    );
    items.push(squash_item(state, &oids));
    let staged = state.has_staged_changes();
    let in_head_primary = state.is_ancestor_of_head(primary.oid);
    let fixup_only_lbl = i18n.t("menu.log.fixup_commit");
    let fixup_only = if single {
        run(
            fixup_only_lbl,
            None,
            None,
            op(GitOp::FixupCommit {
                target: primary.oid,
                kind: FixupKind::Fixup,
                base: primary.parents.first().copied(),
                autosquash: false,
            }),
        )
        .enabled_if(staged, i18n.t("menu.log.fixup_need_staged"))
        .enabled_if(in_head_primary, i18n.t("menu.log.push_not_in_head"))
        .require(no_ongoing.clone())
    } else {
        run(fixup_only_lbl, None, None, Vec::new()).enabled_if(false, need_single(fixup_only_lbl))
    };
    items.push(fixup_only);
    let squash_only_lbl = i18n.t("menu.log.squash_commit");
    let squash_only = if single {
        run(
            squash_only_lbl,
            None,
            None,
            op(GitOp::FixupCommit {
                target: primary.oid,
                kind: FixupKind::Squash,
                base: primary.parents.first().copied(),
                autosquash: false,
            }),
        )
        .enabled_if(staged, i18n.t("menu.log.fixup_need_staged"))
        .enabled_if(in_head_primary, i18n.t("menu.log.push_not_in_head"))
        .require(no_ongoing.clone())
    } else {
        run(squash_only_lbl, None, None, Vec::new()).enabled_if(false, need_single(squash_only_lbl))
    };
    items.push(squash_only);
    let fixup_lbl = i18n.t("menu.log.fixup");
    let fixup = if single {
        run(
            fixup_lbl,
            Some('f'),
            None,
            op(GitOp::FixupCommit {
                target: primary.oid,
                kind: FixupKind::Fixup,
                base: primary.parents.first().copied(),
                autosquash: true,
            }),
        )
        .enabled_if(staged, i18n.t("menu.log.fixup_need_staged"))
        .require(state.rewrite_plan(primary.oid, "fixup").map(|_| ()))
    } else {
        run(fixup_lbl, Some('f'), None, Vec::new()).enabled_if(false, need_single(fixup_lbl))
    };
    items.push(fixup);
    items.push(drop_item(state, &oids));
    let rebase_lbl = i18n.t("menu.log.interactive_rebase");
    let interactive = match state.rewrite_plan(primary.oid, "rebase") {
        Ok(plan) if single => run(
            rebase_lbl,
            Some('i'),
            None,
            dialog(Dialog::RebaseTodo(RebaseTodoDialog::new(
                plan.base,
                plan.entries,
                plan.messages,
            ))),
        ),
        Ok(_) => {
            run(rebase_lbl, Some('i'), None, Vec::new()).enabled_if(false, need_single(rebase_lbl))
        }
        Err(e) => run(rebase_lbl, Some('i'), None, Vec::new()).enabled_if(false, e),
    };
    items.push(interactive);
    let rebase_onto_lbl = i18n.t_fmt(
        "menu.log.rebase_onto_commit",
        &[("cur", &ellipsize(&cur, 20))],
    );
    let rebase_onto = if single {
        run(
            rebase_onto_lbl.clone(),
            None,
            None,
            op(GitOp::Rebase {
                options: RebaseOptions::onto(primary.oid.to_string(), None),
            }),
        )
        .enabled_if(branch.is_some(), i18n.t("menu.log.detached_no_branch"))
        .enabled_if(!in_head_primary, i18n.t("menu.log.rebase_commit_in_head"))
        .require(no_ongoing.clone())
    } else {
        run(rebase_onto_lbl.clone(), None, None, Vec::new())
            .enabled_if(false, need_single(&rebase_onto_lbl))
    };
    items.push(rebase_onto);
    let push_up_lbl = i18n.t("menu.log.push_up_to");
    let push_up_to = match &branch {
        Some(b) => run(
            push_up_lbl,
            None,
            None,
            vec![Action::PromptPush {
                branch: b.clone(),
                up_to: Some(primary.oid),
            }],
        )
        .enabled_if(
            state.is_ancestor_of_head(primary.oid),
            i18n.t("menu.log.push_not_in_head"),
        ),
        None if snap.head_oid.is_some() => run(
            push_up_lbl,
            None,
            None,
            vec![Action::PromptPush {
                branch: "HEAD".to_string(),
                up_to: Some(primary.oid),
            }],
        )
        .enabled_if(
            state.is_ancestor_of_head(primary.oid),
            i18n.t("menu.log.push_not_in_head"),
        ),
        None => run(push_up_lbl, None, None, Vec::new())
            .enabled_if(false, i18n.t("menu.log.detached_no_branch")),
    };
    items.push(push_up_to.enabled_if(single, need_single(push_up_lbl)));
    items.push(ContextMenuItem::separator());

    // ── Branches & tags ──
    items.extend(commit_ref_items(state, primary.oid, &snap.refs));
    let new_branch_lbl = i18n.t("menu.log.new_branch_here");
    items.push(
        run(
            new_branch_lbl,
            Some('n'),
            new_branch_sc.as_deref().filter(|_| cursor_on_target),
            dialog(new_branch_dialog(
                &primary.oid.to_string(),
                &short,
                local_names(state),
                "",
                i18n,
            )),
        )
        .icon("+")
        .enabled_if(single, need_single(new_branch_lbl)),
    );
    if crate::worktrees_view::worktrees_supported(state) {
        let new_wt_lbl = i18n.t("menu.log.new_worktree_here");
        items.push(
            run(
                new_wt_lbl,
                Some('e'),
                None,
                vec![Action::PromptNewWorktree {
                    at: Some(primary.oid),
                }],
            )
            .icon("⎇")
            .enabled_if(single, need_single(new_wt_lbl)),
        );
    }
    let tags: Vec<String> = snap.tag_names().iter().map(|t| t.to_string()).collect();
    let new_tag_lbl = i18n.t("menu.log.new_tag_here");
    items.push(
        run(
            new_tag_lbl,
            Some('t'),
            None,
            dialog(Dialog::Input(
                InputDialog::new(
                    i18n.t_fmt("menu.log.new_tag_title", &[("short", &short)]),
                    i18n.t("dialog.new_tag.name_prompt"),
                    "",
                    InputValidation::RefName {
                        what: "Tag",
                        existing: tags,
                    },
                    InputIntent::NewTag {
                        target: primary.oid,
                    },
                )
                .with_checkbox(i18n.t("dialog.new_tag.annotated_checkbox"), false)
                .with_secondary_checkbox(i18n.t("dialog.new_tag.sign_checkbox"), false),
            )),
        )
        .icon(state.glyph_mode.symbols().tag)
        .enabled_if(single, need_single(new_tag_lbl)),
    );
    let bisect_bad_lbl = if state.is_bisecting() {
        i18n.t("menu.log.bisect_mark_bad")
    } else {
        i18n.t("menu.log.bisect_start_bad")
    };
    let bisect_bad_actions = if state.is_bisecting() {
        op(GitOp::BisectMark {
            good: false,
            rev: Some(primary.oid.to_string()),
        })
    } else {
        dialog(Dialog::Choice(ChoiceDialog::confirm(
            i18n.t("dialog.bisect_start.title"),
            vec![i18n.t_fmt(
                "dialog.bisect_start.body_bad",
                &[
                    ("short", &short),
                    ("subject", &ellipsize(&primary.subject, 48)),
                ],
            )],
            i18n.t("dialog.bisect_start.confirm_btn"),
            i18n.cancel(),
            op(GitOp::BisectStart {
                bad: Some(primary.oid.to_string()),
                good: Vec::new(),
            }),
        )))
    };
    items.push(
        run(bisect_bad_lbl, None, None, bisect_bad_actions)
            .enabled_if(single, need_single(bisect_bad_lbl))
            .enabled_if(
                state.ongoing_kind().is_none(),
                i18n.t("menu.log.finish_ongoing_first"),
            ),
    );
    let bisect_good_lbl = if state.is_bisecting() {
        i18n.t("menu.log.bisect_mark_good")
    } else {
        i18n.t("menu.log.bisect_start_good")
    };
    let bisect_good_actions = if state.is_bisecting() {
        op(GitOp::BisectMark {
            good: true,
            rev: Some(primary.oid.to_string()),
        })
    } else {
        dialog(Dialog::Choice(ChoiceDialog::confirm(
            i18n.t("dialog.bisect_start.title"),
            vec![i18n.t_fmt(
                "dialog.bisect_start.body_good",
                &[
                    ("short", &short),
                    ("subject", &ellipsize(&primary.subject, 48)),
                ],
            )],
            i18n.t("dialog.bisect_start.confirm_btn"),
            i18n.cancel(),
            op(GitOp::BisectStart {
                bad: Some("HEAD".to_string()),
                good: vec![primary.oid.to_string()],
            }),
        )))
    };
    items.push(
        run(bisect_good_lbl, None, None, bisect_good_actions)
            .enabled_if(single, need_single(bisect_good_lbl))
            .enabled_if(
                state.ongoing_kind().is_none(),
                i18n.t("menu.log.finish_ongoing_first"),
            ),
    );
    items.push(ContextMenuItem::separator());

    // ── Utilities & navigation ──
    items.push(run(
        i18n.t("menu.log.copy_revision"),
        Some('y'),
        copy_sc.as_deref(),
        vec![Action::CopyText(
            oids.iter()
                .rev()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" "),
        )],
    ));
    items.push(ContextMenuItem::from_command(
        i18n.t("menu.log.copy_commit_message"),
        None,
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::CopyCommitMessage)
            .as_deref(),
        catalog::commit_copy_message(state),
    ));
    items.push(ContextMenuItem::from_command(
        i18n.t("menu.log.copy_row_summary"),
        None,
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::CopyRowSummary)
            .as_deref(),
        catalog::commit_copy_row_summary(state),
    ));
    let mut newest_first = oids.clone();
    newest_first.reverse();
    let oldest_parent = oids
        .first()
        .and_then(|o| snap.commit(o))
        .and_then(|c| c.parents.first().copied());
    let commits_patch_source = PatchSource::Commits {
        oids: newest_first,
        base: oldest_parent,
    };
    items.push(ContextMenuItem::submenu(
        i18n.t("menu.log.create_patch"),
        Some('a'),
        vec![
            run(
                i18n.t("menu.log.save_patch_files"),
                Some('s'),
                None,
                dialog(crate::dialogs::create_patch_dialog(
                    state,
                    commits_patch_source.clone(),
                    false,
                )),
            ),
            run(
                i18n.t("menu.log.copy_patch_clipboard"),
                Some('c'),
                None,
                op(GitOp::PatchToClipboard {
                    source: commits_patch_source,
                    reverse: false,
                }),
            ),
        ],
    ));
    items.push(ContextMenuItem::from_command(
        i18n.t("menu.log.browse_revision"),
        None,
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::BrowseRevision)
            .as_deref(),
        catalog::browse_revision_command(state),
    ));
    items.push(run(
        i18n.t("menu.log.goto_revision"),
        Some('g'),
        goto_sc.as_deref(),
        vec![Action::OpenPopup {
            kind: PopupKind::GoToRevision,
            initial_query: String::new(),
        }],
    ));
    if cursor_on_target {
        items.push(run(
            i18n.t("menu.log.go_to_child"),
            None,
            catalog::log_table_shortcut(state, &KeyAction::GotoChild).as_deref(),
            vec![Action::GoToChild],
        ));
        items.push(run(
            i18n.t("menu.log.go_to_parent"),
            None,
            catalog::log_table_shortcut(state, &KeyAction::GotoParent).as_deref(),
            vec![Action::GoToParentSmart],
        ));
        items.push(run(
            i18n.t("menu.log.maximize_commit_message"),
            None,
            catalog::shortcut_for_action(
                state,
                &[KeymapScope::Log],
                &KeyAction::MaximizeCommitMessage,
            )
            .as_deref(),
            vec![Action::OpenCommitMessageModal],
        ));
    }
    items.push(run(
        i18n.t("menu.log.show_reflog"),
        None,
        catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::OpenReflog).as_deref(),
        vec![Action::OpenReflog("HEAD".to_string())],
    ));
    if cursor_on_target {
        // Fold / unfold at the selected commit: expanding wins when something
        // hangs collapsed below it.
        let expand = catalog::graph_expand_selected(state);
        if expand.is_ok() {
            items.push(ContextMenuItem::from_command(
                i18n.t("menu.log.expand_linear_branch"),
                Some('l'),
                catalog::shortcut_for_action(
                    state,
                    &[KeymapScope::Log],
                    &KeyAction::ExpandLinearBranch,
                )
                .as_deref(),
                expand,
            ));
        } else {
            items.push(ContextMenuItem::from_command(
                i18n.t("menu.log.collapse_linear_branch"),
                Some('l'),
                catalog::shortcut_for_action(
                    state,
                    &[KeymapScope::Log],
                    &KeyAction::CollapseLinearBranch,
                )
                .as_deref(),
                catalog::graph_collapse_selected(state),
            ));
        }
    }
    items.push(ContextMenuItem::submenu(
        i18n.t("menu.log.filter"),
        Some('z'),
        log_filter_submenu_items(state),
    ));
    items.push(ContextMenuItem::submenu(
        i18n.t("menu.log.presentation"),
        Some('o'),
        crate::input::presentation_menu_items(state),
    ));
    if snap.has_more_commits {
        items.push(
            run(
                i18n.t("menu.log.load_more"),
                Some('m'),
                None,
                vec![Action::LoadMoreCommits],
            )
            .enabled_if(
                !state.loading_more_commits,
                i18n.t("view.log.loading_more_btn"),
            ),
        );
    }
    if snap.is_shallow {
        items.push(
            run(
                i18n.t("menu.log.unshallow"),
                Some('h'),
                None,
                vec![Action::PromptUnshallow],
            )
            .enabled_if(
                snap.default_remote().is_some(),
                i18n.t("toast.no_remote_for_unshallow"),
            ),
        );
    }
    items
}

/// Filter submenu for the Log view (`.`).
pub fn log_filter_submenu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let i18n = &state.i18n;
    let check = |on: bool| if on { "✓" } else { " " };
    let sc = |a: &KeyAction| catalog::shortcut_for_action(state, &[KeymapScope::Log], a);
    let f = &state.log.filter.spec;
    let has_range = f.range.is_some() || state.log.branch_compare.is_some();
    let has_any = !f.is_empty() || state.log.branch_compare.is_some();
    vec![
        run(
            i18n.t("menu.log.filter_branch"),
            Some('b'),
            sc(&KeyAction::FilterBranch).as_deref(),
            vec![state.open_filter_editor_action(crate::log_view::FilterField::Branch)],
        ),
        run(
            i18n.t("menu.log.filter_user"),
            Some('u'),
            sc(&KeyAction::FilterUser).as_deref(),
            vec![state.open_filter_editor_action(crate::log_view::FilterField::User)],
        ),
        run(
            i18n.t("menu.log.filter_date"),
            Some('d'),
            sc(&KeyAction::FilterDate).as_deref(),
            vec![state.open_filter_editor_action(crate::log_view::FilterField::Date)],
        ),
        run(
            i18n.t("menu.log.filter_paths"),
            Some('p'),
            sc(&KeyAction::FilterPaths).as_deref(),
            vec![state.open_filter_editor_action(crate::log_view::FilterField::Paths)],
        ),
        ContextMenuItem::separator(),
        run(
            format!(
                "{} {}",
                check(f.text.regex),
                i18n.t("menu.log.filter_regex")
            ),
            Some('r'),
            None,
            vec![Action::ToggleFilterRegex],
        ),
        run(
            format!(
                "{} {}",
                check(f.text.match_case),
                i18n.t("menu.log.filter_case")
            ),
            Some('c'),
            None,
            vec![Action::ToggleFilterCase],
        ),
        run(
            format!("{} {}", check(f.no_merges), i18n.t("filter.no_merges")),
            Some('n'),
            sc(&KeyAction::ToggleNoMerges).as_deref(),
            vec![Action::ToggleNoMergesFilter],
        ),
        ContextMenuItem::separator(),
        run(
            i18n.t("menu.log.clear_range_filter"),
            Some('g'),
            None,
            vec![Action::ClearRangeFilter],
        )
        .enabled_if(has_range, i18n.t("menu.log.no_active_range_filter")),
        run(
            i18n.t("menu.log.clear_all_filters"),
            Some('x'),
            sc(&KeyAction::ClearLogFilters).as_deref(),
            vec![Action::ClearAllFilters],
        )
        .enabled_if(has_any, i18n.t("menu.log.no_active_filters")),
    ]
}

/// Fallback Log menu when no commit row is visible (e.g. strict filter).
pub fn log_empty_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let i18n = &state.i18n;
    let mut items = vec![
        ContextMenuItem::submenu(
            i18n.t("menu.log.filter"),
            Some('z'),
            log_filter_submenu_items(state),
        ),
        ContextMenuItem::submenu(
            i18n.t("menu.log.presentation"),
            Some('o'),
            crate::input::presentation_menu_items(state),
        ),
    ];
    if let Some(snap) = state.repo_snapshot.as_deref()
        && snap.has_more_commits
    {
        items.push(
            run(
                i18n.t("menu.log.load_more"),
                Some('m'),
                None,
                vec![Action::LoadMoreCommits],
            )
            .enabled_if(
                !state.loading_more_commits,
                i18n.t("view.log.loading_more_btn"),
            ),
        );
    }
    items
}

fn squash_item(state: &AppState, oids: &[Oid]) -> ContextMenuItem {
    let i18n = &state.i18n;
    let count_s = oids.len().to_string();
    let label = if oids.len() >= 2 {
        i18n.t_fmt("menu.log.squash_many", &[("count", &count_s)])
    } else {
        i18n.t("menu.log.squash_commits").to_string()
    };
    let base = run(label.clone(), Some('s'), None, Vec::new());
    if oids.len() < 2 {
        return base.enabled_if(false, i18n.t("menu.log.squash_need_two"));
    }
    let plan = match state.rewrite_plan(oids[0], "squash") {
        Ok(p) => p,
        Err(e) => return base.enabled_if(false, e),
    };
    let Some(sq) = plan_squash_todo(&plan, oids) else {
        return base.enabled_if(false, i18n.t("menu.log.squash_not_reachable"));
    };
    ContextMenuItem::run(
        label,
        Some('s'),
        None,
        dialog(Dialog::Message(MessageDialog::new(
            i18n.t_fmt("menu.log.squash_title", &[("count", &count_s)]),
            sq.combined_message,
            MessageIntent::Rewrite {
                base: sq.base,
                todo: sq.todo,
                entry: sq.message_entry_idx,
            },
        ))),
    )
}

fn drop_item(state: &AppState, oids: &[Oid]) -> ContextMenuItem {
    let i18n = &state.i18n;
    let drop_sc =
        catalog::all_shortcuts_for_action(state, &[KeymapScope::Log], &KeyAction::DropCommit);
    let count_s = oids.len().to_string();
    let label = if oids.len() > 1 {
        i18n.t_fmt("menu.log.drop_many", &[("count", &count_s)])
    } else {
        i18n.t("menu.log.drop_commit").to_string()
    };
    let item = ContextMenuItem::from_command(
        label,
        Some('x'),
        drop_sc.as_deref(),
        catalog::commit_drop(state, oids),
    );
    if item.disabled_reason.is_none() {
        item.icon("✕")
    } else {
        item
    }
}

/// Right-click on the Log diff preview.
pub fn log_diff_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let i18n = &state.i18n;
    let zoom_sc = catalog::shortcut_for_action(state, &[KeymapScope::Diff], &KeyAction::ZoomDiff);
    let ann_sc = catalog::shortcut_for_action(state, &[KeymapScope::Log], &KeyAction::Annotate);
    let selected_change = state.log.details.selected_change(&state.diff_caches);
    let change = selected_change.map(|c| c.path.clone());
    let is_deleted = selected_change.is_some_and(|c| c.kind == FileStatusKind::Deleted);
    let oids = state
        .log
        .details
        .changes
        .current_key
        .as_ref()
        .map(|k| k.oids.clone())
        .unwrap_or_default();
    let single_oid = match oids.as_slice() {
        [one] => Some(*one),
        _ => None,
    };
    let patch_source = match (oids.as_slice(), &change) {
        ([one], Some(p)) => Some(PatchSource::CommitFile {
            oid: *one,
            path: p.clone(),
        }),
        _ => None,
    };
    let ann_actions = match (single_oid, &change) {
        (Some(oid), Some(p)) if !is_deleted => vec![Action::OpenAnnotate {
            path: p.clone(),
            rev: Some(oid),
        }],
        _ => Vec::new(),
    };
    let mut items = vec![
        run(
            i18n.t("menu.log_change.annotate"),
            Some('a'),
            ann_sc.as_deref(),
            ann_actions,
        )
        .enabled_if(change.is_some(), i18n.t("menu.log_change.need_file"))
        .enabled_if(
            single_oid.is_some(),
            i18n.t("menu.log_change.need_single_commit"),
        )
        .enabled_if(
            !is_deleted,
            i18n.t("menu.log_change.cannot_annotate_deleted"),
        ),
    ];
    items.extend(super::diff_view_items(state, DiffScope::Log));
    items.extend([
        run(
            i18n.t("menu.log.copy_patch_file"),
            Some('p'),
            None,
            patch_source
                .as_ref()
                .map(|source| {
                    op(GitOp::PatchToClipboard {
                        source: source.clone(),
                        reverse: false,
                    })
                })
                .unwrap_or_default(),
        )
        .enabled_if(
            patch_source.is_some(),
            i18n.t("menu.log.copy_patch_need_file"),
        ),
        run(
            i18n.t(if state.log.details.diff.zoomed {
                "menu.log.exit_zoom"
            } else {
                "menu.log.fullscreen_diff"
            }),
            Some('z'),
            zoom_sc.as_deref(),
            vec![Action::ZoomDiff(!state.log.details.diff.zoomed)],
        ),
    ]);
    if !state.log.details.diff.zoomed {
        items.push(super::view_item(
            state,
            "help.action.cycle_diff_dock",
            None,
            KeyAction::CycleDiffDock,
            Action::DiffCycleDock,
        ));
        items.push(preview_item(state, "menu.log.hide_preview"));
    }
    if state.log.details.is_comparing_versions() {
        let swap_sc = catalog::shortcut_for_action(
            state,
            &[KeymapScope::Diff, KeymapScope::Log],
            &KeyAction::SwapCompareDirection,
        );
        items.push(run(
            i18n.t(if state.log.cycles_branch_direction() {
                "menu.log.cycle_branch_direction"
            } else {
                "menu.log.swap_compare_direction"
            }),
            Some('x'),
            swap_sc.as_deref(),
            vec![Action::SwapCompareDirection],
        ));
    }
    items
}

fn preview_item(state: &AppState, label: &str) -> ContextMenuItem {
    // CompareOrDiff runs CompareVersions instead for a two-commit selection.
    let shortcut = if state.log.graph.selection_count() == 2 {
        None
    } else {
        super::active_shortcut(state, &KeyAction::CompareOrDiff)
    };
    run(
        state.i18n.t(label),
        Some('d'),
        shortcut.as_deref(),
        vec![Action::ToggleDiffPreview],
    )
}

/// Right-click / keyboard menu for `[2 Log]` Changes tree (`PaneId::LogChangesTree`).
pub fn log_change_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let i18n = &state.i18n;
    let path_filter_active = !state.log.filter.spec.paths.is_empty();
    let only_affected_item = || {
        let check = if state.log.presentation.show_only_affected_changes {
            "✓"
        } else {
            " "
        };
        let sc = catalog::shortcut_for_action(
            state,
            &[KeymapScope::Log],
            &KeyAction::ToggleOnlyAffectedChanges,
        );
        run(
            format!(
                "{} {}",
                check,
                i18n.t("presentation.show_only_affected_changes")
            ),
            None,
            sc.as_deref(),
            vec![Action::TogglePresentation(
                crate::log_view::PresentationToggle::ShowOnlyAffectedChanges,
            )],
        )
    };
    let swap_item = || {
        let swap_sc = catalog::shortcut_for_action(
            state,
            &[KeymapScope::Log, KeymapScope::Diff],
            &KeyAction::SwapCompareDirection,
        );
        run(
            i18n.t(if state.log.cycles_branch_direction() {
                "menu.log.cycle_branch_direction"
            } else {
                "menu.log.swap_compare_direction"
            }),
            Some('x'),
            swap_sc.as_deref(),
            vec![Action::SwapCompareDirection],
        )
    };

    let mut views = super::changes_view_items(state, ChangesHost::Log);
    if path_filter_active {
        views.push(only_affected_item());
    }
    if state.log.details.is_comparing_versions() {
        views.push(swap_item());
    }
    let Some(bundle) = state.log.details.current_bundle(&state.diff_caches) else {
        if state.log.details.many_changes_blocked.is_some() {
            views.insert(
                0,
                run(
                    i18n.t("menu.log_change.load_many_changes"),
                    Some('l'),
                    catalog::shortcut_for_action(
                        state,
                        &[
                            KeymapScope::LogChanges,
                            KeymapScope::Log,
                            KeymapScope::Global,
                        ],
                        &KeyAction::Confirm,
                    )
                    .as_deref(),
                    vec![Action::ConfirmLoadManyChanges],
                ),
            );
        }
        return views;
    };
    if bundle.key.mode == DetailsMode::Commits
        && bundle.key.oids.len() == 1
        && bundle
            .details
            .first()
            .is_some_and(|detail| detail.parents.len() >= 2)
    {
        views.push(super::view_item(
            state,
            "help.action.choose_parent",
            Some('m'),
            KeyAction::ChooseParent,
            Action::SwitchMergeParent,
        ));
    }
    let rows = state.log.details.change_rows(&state.diff_caches);
    let Some(row) = rows.get(state.log.details.changes.selected) else {
        return views;
    };

    let file_change = match row.kind {
        ChangeRowKind::File { change_idx } => bundle.changes.get(change_idx),
        ChangeRowKind::Dir { .. } => None,
    };
    let is_file = file_change.is_some();
    let is_deleted = file_change.is_some_and(|c| c.kind == FileStatusKind::Deleted);
    let row_path = file_change.map_or_else(|| row.key.clone(), |c| c.path.clone());
    let single_oid = (bundle.key.mode == DetailsMode::Commits && bundle.key.oids.len() == 1)
        .then(|| bundle.key.oids[0]);
    let no_ongoing = state.require_no_ongoing();

    let exists_in_workdir = is_file
        && match state.stage_workbench.status().map(std::sync::Arc::as_ref) {
            Some(st)
                if st
                    .unstaged
                    .iter()
                    .any(|e| e.path == row_path && e.kind == FileStatusKind::Deleted) =>
            {
                false
            }
            Some(st) if st.untracked.iter().any(|e| e.path == row_path) => true,
            _ => file_change.is_some_and(|c| c.exists_in_workdir),
        };

    let i18n = &state.i18n;
    let zoom_sc = catalog::shortcut_for_action(
        state,
        &[KeymapScope::LogChanges, KeymapScope::Log, KeymapScope::Diff],
        &KeyAction::ZoomDiff,
    );
    let hist_sc = catalog::shortcut_for_action(
        state,
        &[KeymapScope::LogChanges, KeymapScope::Log],
        &KeyAction::FileHistory,
    );
    let ann_sc = catalog::shortcut_for_action(
        state,
        &[KeymapScope::LogChanges, KeymapScope::Log],
        &KeyAction::Annotate,
    );
    let cmp_local_sc = catalog::shortcut_for_action(
        state,
        &[KeymapScope::LogChanges, KeymapScope::Log],
        &KeyAction::CompareFileWithLocal,
    );
    let copy_path_sc = catalog::shortcut_for_action(
        state,
        &[
            KeymapScope::LogChanges,
            KeymapScope::Log,
            KeymapScope::Global,
        ],
        &KeyAction::CopyFilePath,
    );
    let copy_patch_sc = catalog::shortcut_for_action(
        state,
        &[KeymapScope::LogChanges, KeymapScope::Log],
        &KeyAction::CopyFilePatch,
    );

    let need_single = i18n.t("menu.log_change.need_single_commit");

    let mut items = Vec::new();

    if matches!(row.kind, ChangeRowKind::Dir { .. }) {
        items.push(run(
            i18n.t(if row.expanded {
                "menu.log_change.collapse_directory"
            } else {
                "menu.log_change.expand_directory"
            }),
            None,
            None,
            vec![Action::ExpandLogDirectory {
                details: bundle.key.clone(),
                path: row.key.clone(),
                expand: !row.expanded,
            }],
        ));
    }

    // ── View & compare (file-only) ──
    if is_file {
        items.push(preview_item(state, "menu.log_change.toggle_diff"));
        items.push(run(
            i18n.t("menu.log_change.fullscreen_diff"),
            Some('z'),
            zoom_sc.as_deref(),
            vec![Action::ZoomDiff(true)],
        ));
        let cmp_local_actions = single_oid
            .map(|target| {
                vec![Action::CompareFileWithLocal {
                    target,
                    path: row_path.clone(),
                }]
            })
            .unwrap_or_default();
        items.push(
            run(
                i18n.t("menu.log_change.compare_local"),
                Some('l'),
                cmp_local_sc.as_deref(),
                cmp_local_actions,
            )
            .enabled_if(single_oid.is_some(), need_single),
        );
        items.push(ContextMenuItem::separator());
    }

    // ── History & filter ──
    if is_file {
        items.push(run(
            i18n.t("menu.log_change.show_file_history"),
            Some('h'),
            hist_sc.as_deref(),
            vec![Action::OpenFileHistory {
                path: row_path.clone(),
                start_oid: single_oid,
                follow_renames: true,
                line_range: None,
            }],
        ));
        items.push(ContextMenuItem::from_command(
            i18n.t("menu.log_change.annotate"),
            Some('a'),
            ann_sc.as_deref(),
            catalog::annotate_log_change(state),
        ));
    } else {
        items.push(run(
            i18n.t("menu.log_change.show_dir_history"),
            Some('h'),
            hist_sc.as_deref(),
            vec![Action::ShowDirectoryHistory(row_path.clone())],
        ));
    }
    items.push(run(
        i18n.t("menu.log_change.filter_by_path"),
        Some('f'),
        None,
        vec![Action::FilterLogByPath(row_path.clone())],
    ));
    items.extend(views);
    items.push(ContextMenuItem::separator());

    // ── Restore & edit (file-only) ──
    if is_file {
        let restore_actions = match single_oid {
            Some(oid) if !is_deleted => {
                let short = oid.short();
                let body_lines: Vec<String> = i18n
                    .t_fmt(
                        "dialog.restore_file.body",
                        &[("path", &row_path), ("short", &short)],
                    )
                    .split('\n')
                    .map(str::to_string)
                    .collect();
                dialog(Dialog::Choice(ChoiceDialog::confirm(
                    i18n.t("dialog.restore_file.title"),
                    body_lines,
                    i18n.t("dialog.restore_file.confirm_btn"),
                    i18n.cancel(),
                    op(GitOp::CheckoutPaths {
                        rev: oid.to_string(),
                        paths: vec![row_path.clone()],
                    }),
                )))
            }
            _ => Vec::new(),
        };
        items.push(
            run(
                i18n.t("menu.log_change.restore_version"),
                Some('g'),
                None,
                restore_actions,
            )
            .enabled_if(single_oid.is_some(), need_single)
            .enabled_if(
                !is_deleted,
                i18n.t("menu.log_change.cannot_restore_deleted"),
            )
            .require(no_ongoing),
        );
        items.push(
            run(
                i18n.t("menu.log_change.open_editor"),
                Some('e'),
                None,
                vec![Action::OpenExternalEditorFile(Some(row_path.clone()))],
            )
            .enabled_if(exists_in_workdir, i18n.t("menu.log_change.not_in_workdir")),
        );
        items.push(ContextMenuItem::separator());
    }

    // ── Clipboard ──
    items.push(run(
        i18n.t("menu.log_change.copy_path"),
        Some('c'),
        copy_path_sc.as_deref(),
        vec![Action::CopyText(row_path.clone())],
    ));
    if is_file {
        let patch_actions = match single_oid {
            Some(oid) => op(GitOp::PatchToClipboard {
                source: PatchSource::CommitFile {
                    oid,
                    path: row_path,
                },
                reverse: false,
            }),
            None => Vec::new(),
        };
        items.push(
            run(
                i18n.t("menu.log_change.copy_patch"),
                Some('p'),
                copy_patch_sc.as_deref(),
                patch_actions,
            )
            .enabled_if(single_oid.is_some(), need_single),
        );
    }

    items
}

/// Right-click / keyboard menu inside `ModalLayer::Annotate`.
pub fn annotate_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let Some(ann) = state.modal_stack.annotate() else {
        return Vec::new();
    };
    let i18n = &state.i18n;
    let km = &state.config.keymap;
    let cmd_item = |label: String, mnemonic: Option<char>, cmd: catalog::AnnotateCommand| {
        let sc = cmd.key_action().and_then(|ka| {
            km.primary_key_for(
                &[
                    crate::config::KeymapScope::Annotate,
                    crate::config::KeymapScope::Modal,
                ],
                &ka,
            )
        });
        ContextMenuItem::from_command(
            label,
            mnemonic,
            sc.as_deref(),
            catalog::evaluate_annotate_command(state, cmd),
        )
    };
    let check = |on: bool, label: &str| format!("{} {label}", if on { "✓" } else { " " });
    let moves_label = format!(
        "{} ({})",
        i18n.t("menu.annotate.detect_moves"),
        ann.key.options.move_detection.badge()
    );
    let color_label = match ann.color_mode {
        crate::log_view::AnnotateColorMode::Age => i18n.t("menu.annotate.color_age"),
        crate::log_view::AnnotateColorMode::Author => i18n.t("menu.annotate.color_author"),
        crate::log_view::AnnotateColorMode::None => i18n.t("menu.annotate.color_none"),
    };

    vec![
        cmd_item(
            i18n.t("menu.annotate.selection_history").into(),
            Some('h'),
            catalog::AnnotateCommand::SelectionHistory,
        ),
        cmd_item(
            i18n.t("menu.annotate.this_rev").into(),
            Some('r'),
            catalog::AnnotateCommand::ThisRev,
        ),
        cmd_item(
            i18n.t("menu.annotate.prev_rev").into(),
            Some('p'),
            catalog::AnnotateCommand::PreviousRev,
        ),
        cmd_item(
            i18n.t("menu.annotate.toggle_diff").into(),
            Some('d'),
            catalog::AnnotateCommand::ToggleDiff,
        ),
        cmd_item(
            check(
                ann.show_commit_details,
                i18n.t("menu.annotate.commit_details"),
            ),
            Some('i'),
            catalog::AnnotateCommand::ToggleCommitDetails,
        ),
        ContextMenuItem::separator(),
        cmd_item(
            check(
                ann.key.options.ignore_whitespace,
                i18n.t("menu.annotate.ignore_whitespace"),
            ),
            Some('w'),
            catalog::AnnotateCommand::IgnoreWhitespace,
        ),
        cmd_item(
            check(ann.key.options.move_detection.is_enabled(), &moves_label),
            Some('m'),
            catalog::AnnotateCommand::DetectMoves,
        ),
        cmd_item(
            check(
                ann.key.options.prefer_commit_date,
                i18n.t("menu.annotate.prefer_commit_date"),
            ),
            Some('t'),
            catalog::AnnotateCommand::ToggleDateMode,
        ),
        cmd_item(
            format!("{}: {color_label}", i18n.t("menu.annotate.color_mode")),
            Some('c'),
            catalog::AnnotateCommand::CycleColorMode,
        ),
        cmd_item(
            check(ann.show_hash, i18n.t("menu.annotate.col_hash")),
            None,
            catalog::AnnotateCommand::ToggleHashColumn,
        ),
        cmd_item(
            check(ann.show_author, i18n.t("menu.annotate.col_author")),
            None,
            catalog::AnnotateCommand::ToggleAuthorColumn,
        ),
        cmd_item(
            check(ann.show_date, i18n.t("menu.annotate.col_date")),
            None,
            catalog::AnnotateCommand::ToggleDateColumn,
        ),
        ContextMenuItem::separator(),
        cmd_item(
            i18n.t("menu.annotate.locate_log").into(),
            Some('l'),
            catalog::AnnotateCommand::LocateInLog,
        ),
        cmd_item(
            i18n.t("menu.annotate.copy_hash").into(),
            Some('y'),
            catalog::AnnotateCommand::CopyHash,
        ),
    ]
}

/// Right-click / keyboard (`.`) context menu for a row inside `ModalLayer::FileHistory`.
pub fn file_history_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let Some(fh) = state.modal_stack.file_history() else {
        return Vec::new();
    };
    let Some(entry) = fh.selected_entry() else {
        return Vec::new();
    };
    let i18n = &state.i18n;
    let is_deleted = entry.kind == FileStatusKind::Deleted;
    let ongoing = state.ongoing_kind().is_some();
    let need_not_deleted = i18n.t("menu.log_change.deleted_in_commit");
    let need_no_ongoing = i18n.t("toast.ongoing_in_progress");
    let check = |on: bool, label: &str| format!("{} {label}", if on { "✓" } else { " " });
    let is_marked = fh.anchor == Some(fh.selected) && fh.anchor_pinned;
    let fh_sc = |ka: KeyAction| {
        state
            .config
            .keymap
            .primary_key_for(&[KeymapScope::FileHistory, KeymapScope::Modal], &ka)
    };
    let k_get = fh_sc(KeyAction::FhGetVersion);
    let k_aff = fh_sc(KeyAction::FhToggleAffected);
    let k_ver = fh_sc(KeyAction::FhViewRepoVersion);
    let k_patch = fh_sc(KeyAction::CopyFilePatch);
    let k_hash = fh_sc(KeyAction::CopyHash);
    let k_det = fh_sc(KeyAction::FhToggleDetails);
    let k_mark = fh_sc(KeyAction::FhToggleMarkAnchor);
    let k_local = fh_sc(KeyAction::CompareFileWithLocal);
    let k_ann = fh_sc(KeyAction::Annotate);
    let k_log = fh_sc(KeyAction::Confirm);

    vec![
        run(
            i18n.t("menu.file_history.get_version"),
            Some('g'),
            k_get.as_deref(),
            vec![Action::FileHistoryGetVersion],
        )
        .enabled_if(!is_deleted, need_not_deleted)
        .enabled_if(!ongoing, need_no_ongoing),
        run(
            check(
                fh.show_affected_files,
                i18n.t("menu.file_history.show_affected_files"),
            ),
            Some('a'),
            k_aff.as_deref(),
            vec![Action::FileHistoryToggleAffectedFiles],
        ),
        run(
            i18n.t("menu.file_history.open_repo_version"),
            Some('v'),
            k_ver.as_deref(),
            vec![Action::FileHistoryOpenRepoVersion],
        )
        .enabled_if(!is_deleted, need_not_deleted),
        run(
            i18n.t("menu.file_history.create_patch"),
            Some('s'),
            None,
            dialog(crate::dialogs::create_patch_dialog(
                state,
                PatchSource::CommitFile {
                    oid: entry.oid,
                    path: entry.path_at_commit.clone(),
                },
                false,
            )),
        ),
        run(
            i18n.t("menu.file_history.copy_patch"),
            Some('p'),
            k_patch.as_deref(),
            vec![Action::FileHistoryCopyPatch],
        ),
        run(
            i18n.t("menu.file_history.copy_hash"),
            Some('y'),
            k_hash.as_deref(),
            vec![Action::FileHistoryCopyHash],
        ),
        run(
            check(
                fh.show_commit_details,
                i18n.t("menu.file_history.toggle_commit_details"),
            ),
            Some('i'),
            k_det.as_deref(),
            vec![Action::FileHistoryToggleCommitDetails],
        ),
        ContextMenuItem::separator(),
        run(
            check(is_marked, i18n.t("menu.file_history.mark_for_compare")),
            Some('m'),
            k_mark.as_deref(),
            vec![Action::FileHistoryToggleMarkAnchor],
        ),
        run(
            check(
                fh.compare_with_local,
                i18n.t("menu.file_history.compare_local"),
            ),
            Some('l'),
            k_local.as_deref(),
            vec![Action::FileHistoryToggleCompareLocal],
        ),
        run(
            i18n.t("menu.file_history.annotate"),
            Some('b'),
            k_ann.as_deref(),
            vec![Action::FileHistoryAnnotate],
        )
        .enabled_if(
            !is_deleted,
            i18n.t("menu.log_change.cannot_annotate_deleted"),
        ),
        run(
            i18n.t("menu.file_history.locate_log"),
            Some('o'),
            k_log.as_deref(),
            vec![Action::FileHistoryJumpToLog],
        ),
    ]
}

/// Branch scope selector menu inside `ModalLayer::FileHistory`.
pub fn file_history_scope_menu_items(state: &AppState) -> Vec<ContextMenuItem> {
    let Some(fh) = state.modal_stack.file_history() else {
        return Vec::new();
    };
    let i18n = &state.i18n;
    let check = |on: bool, label: &str| format!("{} {label}", if on { "✓" } else { " " });
    let head_oid = state.repo_snapshot.as_ref().and_then(|s| s.head_oid);
    let is_unpinned_head = fh.key.scope == jbgit_core::HistoryBranchScope::CurrentHead
        && fh.key.start_oid.is_none_or(|oid| Some(oid) == head_oid);
    let mut items = vec![
        run(
            check(is_unpinned_head, i18n.t("menu.file_history.scope_head")),
            Some('h'),
            None,
            vec![Action::FileHistorySetBranchScope(
                jbgit_core::HistoryBranchScope::CurrentHead,
            )],
        ),
        run(
            check(
                fh.key.scope == jbgit_core::HistoryBranchScope::AllBranches,
                i18n.t("menu.file_history.scope_all"),
            ),
            Some('a'),
            None,
            vec![Action::FileHistorySetBranchScope(
                jbgit_core::HistoryBranchScope::AllBranches,
            )],
        ),
    ];
    let branches = super::local_names(state);
    if !branches.is_empty() {
        items.push(ContextMenuItem::separator());
        for name in branches.into_iter().take(24) {
            let active = fh.key.scope == jbgit_core::HistoryBranchScope::Branch(name.clone());
            items.push(run(
                check(active, &name),
                None,
                None,
                vec![Action::FileHistorySetBranchScope(
                    jbgit_core::HistoryBranchScope::Branch(name),
                )],
            ));
        }
    }
    let remotes: Vec<String> = state
        .repo_snapshot
        .as_deref()
        .map(|s| {
            let mut r: Vec<String> = s
                .refs
                .iter()
                .filter(|r| r.kind == jbgit_core::RefKind::RemoteBranch)
                .map(|r| r.name.clone())
                .collect();
            r.sort();
            r.dedup();
            r
        })
        .unwrap_or_default();
    if !remotes.is_empty() {
        items.push(ContextMenuItem::separator());
        for name in remotes.into_iter().take(24) {
            let active = fh.key.scope == jbgit_core::HistoryBranchScope::Branch(name.clone());
            items.push(run(
                check(active, &name),
                None,
                None,
                vec![Action::FileHistorySetBranchScope(
                    jbgit_core::HistoryBranchScope::Branch(name),
                )],
            ));
        }
    }
    items
}
