//! Rendering of [`Dialog`] layers: validated input, radio / button choice,
//! multi-line message editor and the interactive-rebase todo table.

use jbgit_core::{DiffContext, DiffLineKind, FileDiffKey, FileStatusKind, TodoAction};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, RenderContext, ScrollPane};
use crate::config::KeymapScope;
use crate::dialogs::{
    ChoiceDialog, CreatePatchDialog, CreatePatchRow, CredentialDialog, Dialog, IdentityDialog,
    IdentityField, InputDialog, MergeDialog, MergeDialogRow, MessageDialog, NewBranchDialog,
    NewBranchField, PullDialog, PullDialogRow, RebaseDialog, RebaseDialogRow, RebaseTodoDialog,
    StashPushDialog, StashPushField,
};
use crate::hit_test::{DialogButtonKind, HitTarget};
use crate::keymap::KeyAction;
use crate::views::overlays::{draw_shadow, mnemonic_spans};
use crate::views::{truncate_to_width, wrap_text};

fn centered(screen: Rect, w: u16, h: u16) -> Rect {
    let w = w
        .min(screen.width.saturating_sub(2))
        .max(10.min(screen.width));
    let h = h
        .min(screen.height.saturating_sub(2))
        .max(5.min(screen.height));
    Rect::new(
        screen.x + screen.width.saturating_sub(w) / 2,
        screen.y + screen.height.saturating_sub(h) / 2,
        w,
        h,
    )
}

fn frame_block(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    rect: Rect,
    title: &str,
    danger: bool,
    z: u8,
) -> Rect {
    draw_shadow(frame, screen, rect);
    crate::views::clear_modal_overlay(frame, rect);
    let accent = if danger {
        ctx.theme.status_conflicted
    } else {
        ctx.theme.border_focused
    };
    let block = Block::default()
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(if danger { accent } else { ctx.theme.fg_bright })
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(ctx.theme.bg_elevated));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    ctx.hit_registry
        .register(rect, z + 1, HitTarget::DialogBody);
    inner
}

struct DialogButtonSpec {
    label: String,
    selected: bool,
    enabled: bool,
    danger: bool,
    target: HitTarget,
}

/// Text value style for inline-editable option-dialog rows (`Merge` / `Pull` / `Rebase`).
fn inline_text_value_style(
    selected: bool,
    selected_all: bool,
    non_empty: bool,
    theme: &crate::theme::ThemePalette,
) -> Style {
    let base = Style::default().fg(theme.fg_bright).bg(theme.bg_panel);
    if selected && selected_all && non_empty {
        base.bg(theme.border_focused)
    } else {
        base
    }
}

/// Renders `[label]` buttons left-to-right starting at `(x, y)`.
fn render_buttons(
    frame: &mut Frame<'_>,
    ctx: &mut RenderContext<'_>,
    x: u16,
    y: u16,
    max_right: u16,
    buttons: &[DialogButtonSpec],
    z: u8,
) {
    let mut cx = x;
    for b in buttons {
        let text = if b.selected && b.enabled {
            format!("[{}]", b.label)
        } else {
            format!(" {} ", b.label)
        };
        let w = text.width() as u16;
        if cx + w > max_right {
            break;
        }
        let style = if !b.enabled {
            Style::default()
                .fg(ctx.theme.fg_muted)
                .bg(ctx.theme.bg_panel)
        } else if b.selected {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(if b.danger {
                    ctx.theme.status_conflicted
                } else {
                    ctx.theme.border_focused
                })
                .add_modifier(Modifier::BOLD)
        } else if b.danger {
            Style::default()
                .fg(ctx.theme.status_conflicted)
                .bg(ctx.theme.bg_panel)
        } else {
            Style::default()
                .fg(ctx.theme.fg_primary)
                .bg(ctx.theme.bg_panel)
        };
        let r = Rect::new(cx, y, w, 1);
        frame.render_widget(Paragraph::new(Span::styled(text, style)), r);
        ctx.hit_registry.register(r, z + 2, b.target.clone());
        cx += w + 2;
    }
}

pub fn render_dialog(
    frame: &mut Frame<'_>,
    screen: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    dialog: &Dialog,
    z: u8,
) {
    if screen.width < 20 || screen.height < 8 {
        return;
    }
    match dialog {
        Dialog::Input(d) => render_input(frame, screen, ctx, d, z),
        Dialog::NewBranch(d) => render_new_branch(frame, screen, ctx, d, z),
        Dialog::StashPush(d) => render_stash_push(frame, screen, ctx, d, z),
        Dialog::Choice(d) => render_choice(frame, screen, ctx, d, z),
        Dialog::Message(d) => render_message(frame, screen, ctx, d, z),
        Dialog::RebaseTodo(d) => render_rebase(frame, screen, state, ctx, d, z),
        Dialog::Merge(d) => render_merge(frame, screen, ctx, d, z),
        Dialog::Pull(d) => render_pull(frame, screen, ctx, d, z),
        Dialog::Rebase(d) => render_rebase_options(frame, screen, ctx, d, z),
        Dialog::CreatePatch(d) => render_create_patch(frame, screen, ctx, d, z),
        Dialog::Credential(d) => render_credential(frame, screen, ctx, d, z),
        Dialog::Identity(d) => render_identity(frame, screen, ctx, d, z),
    }
}

fn render_new_branch(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &NewBranchDialog,
    z: u8,
) {
    let rect = centered(screen, 70, 14);
    let inner = frame_block(frame, screen, ctx, rect, &d.title, false, z);
    let w = inner.width as usize;
    let err = ctx.i18n.and_then(|i| d.error(i));
    let mut y = inner.y;

    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&d.prompt, w),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let name_focused = d.focused == NewBranchField::Name;
    let field_bg = if name_focused {
        ctx.theme.bg_selection_focused
    } else {
        ctx.theme.bg_panel
    };
    let val_shown = truncate_to_width(&d.value, w.saturating_sub(3));
    let input_line = if name_focused && d.selected_all && !val_shown.is_empty() {
        Line::from(vec![
            Span::styled(" ", Style::default().fg(ctx.theme.fg_bright).bg(field_bg)),
            Span::styled(
                val_shown,
                Style::default()
                    .fg(ctx.theme.fg_bright)
                    .bg(ctx.theme.border_focused),
            ),
            Span::styled("▌", Style::default().fg(ctx.theme.fg_bright).bg(field_bg)),
        ])
    } else {
        let shown = if name_focused {
            format!(" {val_shown}▌")
        } else {
            format!(" {val_shown}")
        };
        Line::from(Span::styled(
            shown,
            Style::default().fg(ctx.theme.fg_bright).bg(field_bg),
        ))
    };
    frame.render_widget(
        Paragraph::new(input_line).style(Style::default().bg(field_bg)),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    if let Some(msg) = &err {
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_to_width(msg, w),
                Style::default().fg(ctx.theme.status_conflicted),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
    }
    y += 1;

    let rows = [
        (
            NewBranchField::Checkout,
            d.checkout,
            dialog_option_label(
                ctx,
                "dialog.new_branch.checkout_checkbox",
                &KeyAction::DialogOptCheckout,
            ),
        ),
        (
            NewBranchField::Overwrite,
            d.overwrite,
            dialog_option_label(
                ctx,
                "dialog.new_branch.overwrite_checkbox",
                &KeyAction::DialogOptOverwrite,
            ),
        ),
        (
            NewBranchField::Track,
            d.track,
            dialog_option_label(
                ctx,
                "dialog.new_branch.track_checkbox",
                &KeyAction::DialogOptTrack,
            ),
        ),
        (
            NewBranchField::AutoSanitize,
            d.auto_sanitize,
            dialog_option_label(
                ctx,
                "dialog.new_branch.sanitize_checkbox",
                &KeyAction::DialogToggleSecondary,
            ),
        ),
    ];
    for (idx, (field, on, label)) in rows.into_iter().enumerate() {
        if y + 2 > inner.bottom() {
            break;
        }
        let focused = d.focused == field;
        let bg = if focused {
            ctx.theme.bg_selection_focused
        } else {
            ctx.theme.bg_elevated
        };
        let r = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    if on { " [✓] " } else { " [ ] " },
                    Style::default().fg(ctx.theme.fg_accent_link).bg(bg),
                ),
                Span::styled(
                    truncate_to_width(&label, w.saturating_sub(6)),
                    Style::default().fg(ctx.theme.fg_primary).bg(bg),
                ),
            ]))
            .style(Style::default().bg(bg)),
            r,
        );
        ctx.hit_registry
            .register(r, z + 2, HitTarget::DialogOption(idx));
        y += 1;
    }

    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.ok().into(),
                selected: true,
                enabled: err.is_none(),
                danger: d.overwrite,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_stash_push(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &StashPushDialog,
    z: u8,
) {
    let h = if d.selected_paths.is_empty() { 13 } else { 14 };
    let rect = centered(screen, 72, h);
    let title = ctx.t("dialog.stash.new_title").to_string();
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let w = inner.width as usize;
    let mut y = inner.y;

    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(ctx.t("dialog.stash.new_prompt"), w),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    let msg_focused = d.focused == StashPushField::Message;
    let field_bg = if msg_focused {
        ctx.theme.bg_selection_focused
    } else {
        ctx.theme.bg_panel
    };
    let msg_shown = truncate_to_width(&d.message, w.saturating_sub(3));
    let msg_line = if msg_focused && d.selected_all && !msg_shown.is_empty() {
        Line::from(vec![
            Span::styled(" ", Style::default().fg(ctx.theme.fg_bright).bg(field_bg)),
            Span::styled(
                msg_shown,
                Style::default()
                    .fg(ctx.theme.fg_bright)
                    .bg(ctx.theme.border_focused),
            ),
            Span::styled("▌", Style::default().fg(ctx.theme.fg_bright).bg(field_bg)),
        ])
    } else {
        let shown = if msg_focused {
            format!(" {msg_shown}▌")
        } else {
            format!(" {msg_shown}")
        };
        Line::from(Span::styled(
            shown,
            Style::default().fg(ctx.theme.fg_bright).bg(field_bg),
        ))
    };
    frame.render_widget(
        Paragraph::new(msg_line).style(Style::default().bg(field_bg)),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 2;

    let mut checkboxes = vec![
        (
            StashPushField::IncludeUntracked,
            d.include_untracked,
            dialog_option_label(
                ctx,
                "dialog.stash.include_untracked",
                &KeyAction::DialogOptUntracked,
            ),
        ),
        (
            StashPushField::KeepIndex,
            d.keep_index,
            dialog_option_label(
                ctx,
                "dialog.stash.keep_index",
                &KeyAction::DialogOptKeepIndex,
            ),
        ),
    ];
    if !d.selected_paths.is_empty() {
        let count_s = d.selected_paths.len().to_string();
        let lbl = ctx.i18n.map_or_else(
            || format!("Only selected files ({count_s})"),
            |i| {
                let key = ctx
                    .keymap()
                    .hint_key(&[KeymapScope::Dialog], &KeyAction::DialogToggleSecondary);
                i.t_fmt(
                    "dialog.stash.only_selected",
                    &[("count", &count_s), ("key", &key)],
                )
            },
        );
        checkboxes.push((StashPushField::OnlySelected, d.only_selected, lbl));
    }
    for (idx, (field, on, label)) in checkboxes.into_iter().enumerate() {
        if y + 3 > inner.bottom() {
            break;
        }
        let focused = d.focused == field;
        let bg = if focused {
            ctx.theme.bg_selection_focused
        } else {
            ctx.theme.bg_elevated
        };
        let r = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    if on { " [✓] " } else { " [ ] " },
                    Style::default().fg(ctx.theme.fg_accent_link).bg(bg),
                ),
                Span::styled(
                    truncate_to_width(&label, w.saturating_sub(6)),
                    Style::default().fg(ctx.theme.fg_primary).bg(bg),
                ),
            ]))
            .style(Style::default().bg(bg)),
            r,
        );
        ctx.hit_registry
            .register(r, z + 2, HitTarget::DialogOption(idx));
        y += 1;
    }

    if y + 1 < inner.bottom() {
        let preview = d.preview_command();
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_to_width(&preview, w),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 1),
        );
    }

    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.t("dialog.stash.stash_btn").into(),
                selected: true,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_identity(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &IdentityDialog,
    z: u8,
) {
    let rect = centered(screen, 68, 12);
    let title = ctx.t("dialog.identity.title").to_string();
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let w = inner.width as usize;
    let identity_hint = ctx.t_hints(
        "dialog.identity.hint",
        &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
            .key("next", KeyAction::FocusNext)
            .key("toggle", KeyAction::ModalToggle)
            .key("confirm", KeyAction::Confirm),
    );
    let err = ctx.i18n.and_then(|i| d.error(i));

    let name_cur = if d.focused == IdentityField::Name {
        "▏"
    } else {
        ""
    };
    let email_cur = if d.focused == IdentityField::Email {
        "▏"
    } else {
        ""
    };
    let field_style = |active: bool| {
        if active {
            Style::default()
                .fg(ctx.theme.fg_bright)
                .bg(ctx.theme.bg_panel)
                .add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(ctx.theme.fg_primary)
                .bg(ctx.theme.bg_panel)
        }
    };

    let render_identity_input = |val: &str, active: bool, cur: &str| -> Line<'static> {
        let shown = truncate_to_width(val, w.saturating_sub(4));
        let pad = " ".repeat(w.saturating_sub(shown.width() + 3));
        let base = field_style(active);
        if active && d.selected_all && !shown.is_empty() {
            Line::from(vec![
                Span::styled(" ", base),
                Span::styled(shown, base.bg(ctx.theme.bg_selection_focused)),
                Span::styled(format!("{cur}{pad}"), base),
            ])
        } else {
            Line::from(Span::styled(format!(" {shown}{cur}{pad}"), base))
        }
    };

    let lines = vec![
        Line::from(Span::styled(
            format!(
                " {}",
                truncate_to_width(ctx.t("dialog.identity.subtitle"), w.saturating_sub(2))
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Line::from(Span::styled(
            format!(" {}", ctx.t("dialog.identity.name_label")),
            Style::default().fg(ctx.theme.fg_primary),
        )),
        render_identity_input(&d.name, d.focused == IdentityField::Name, name_cur),
        Line::from(Span::styled(
            format!(" {}", ctx.t("dialog.identity.email_label")),
            Style::default().fg(ctx.theme.fg_primary),
        )),
        render_identity_input(&d.email, d.focused == IdentityField::Email, email_cur),
        Line::from(Span::styled(
            format!(
                " [{}] {}   (Space)",
                if d.global { "x" } else { " " },
                truncate_to_width(
                    ctx.t("dialog.identity.global_checkbox"),
                    w.saturating_sub(15)
                )
            ),
            Style::default()
                .fg(if d.focused == IdentityField::Global {
                    ctx.theme.fg_bright
                } else {
                    ctx.theme.fg_primary
                })
                .bg(if d.focused == IdentityField::Global {
                    ctx.theme.bg_selection_focused
                } else {
                    ctx.theme.bg_elevated
                }),
        )),
        match &err {
            Some(e) if d.validation_shown => Line::from(Span::styled(
                format!(" ✕ {}", truncate_to_width(e, w.saturating_sub(4))),
                Style::default().fg(ctx.theme.status_conflicted),
            )),
            Some(_) => Line::from(Span::styled(
                format!(
                    " {}",
                    truncate_to_width(&identity_hint, w.saturating_sub(2))
                ),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            None => Line::from(Span::styled(
                format!(
                    " ✓ {}",
                    truncate_to_width(&identity_hint, w.saturating_sub(4))
                ),
                Style::default().fg(ctx.theme.status_added),
            )),
        },
    ];
    frame.render_widget(Paragraph::new(lines), inner);
    ctx.hit_registry.register(
        Rect::new(inner.x, inner.y + 2, inner.width, 1),
        z + 2,
        HitTarget::DialogOption(0),
    );
    ctx.hit_registry.register(
        Rect::new(inner.x, inner.y + 4, inner.width, 1),
        z + 2,
        HitTarget::DialogOption(1),
    );
    ctx.hit_registry.register(
        Rect::new(inner.x, inner.y + 5, inner.width, 1),
        z + 2,
        HitTarget::DialogCheckbox,
    );

    let confirm_label = if d.pending_commit.is_some() {
        ctx.t("dialog.identity.save_and_commit_btn").into()
    } else {
        ctx.ok().into()
    };
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: confirm_label,
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn credential_input_line(
    shown: &str,
    w: usize,
    selected_all: bool,
    ctx: &RenderContext<'_>,
) -> Line<'static> {
    let shown_val = truncate_to_width(shown, w.saturating_sub(4));
    let val_pad = " ".repeat(w.saturating_sub(shown_val.width() + 3));
    let cred_base = Style::default()
        .fg(ctx.theme.fg_bright)
        .bg(ctx.theme.bg_panel)
        .add_modifier(Modifier::UNDERLINED);
    if selected_all && !shown_val.is_empty() {
        Line::from(vec![
            Span::styled(" ", cred_base),
            Span::styled(shown_val, cred_base.bg(ctx.theme.bg_selection_focused)),
            Span::styled(format!("▏{val_pad}"), cred_base),
        ])
    } else {
        Line::from(Span::styled(format!(" {shown_val}▏{val_pad}"), cred_base))
    }
}

fn render_credential(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &CredentialDialog,
    z: u8,
) {
    let shown = d.display_value();
    if d.host_key_confirm {
        // SSH host-key verification: display the full multi-line fingerprint
        // text verbatim (unmasked) and guide the user to confirm `yes`/`no`.
        let max_w = 78usize.min(screen.width.saturating_sub(4).max(32) as usize);
        let wrap_w = max_w.saturating_sub(4).max(20);
        let mut prompt_lines: Vec<String> = Vec::new();
        for raw in d.prompt.lines() {
            let trimmed = raw.trim_end();
            if trimmed.is_empty() {
                prompt_lines.push(String::new());
                continue;
            }
            let mut cur = String::new();
            for word in trimmed.split_inclusive(' ') {
                if !cur.is_empty() && cur.width() + word.width() > wrap_w {
                    prompt_lines.push(cur.trim_end().to_string());
                    cur.clear();
                }
                cur.push_str(word);
            }
            if !cur.is_empty() {
                prompt_lines.push(cur.trim_end().to_string());
            }
        }
        if prompt_lines.is_empty() {
            prompt_lines.push(d.prompt.clone());
        }
        let h = (prompt_lines.len() as u16 + 7)
            .clamp(10, 18)
            .min(screen.height.saturating_sub(2).max(8));
        let rect = centered(screen, max_w as u16, h);
        let title = ctx.t("dialog.credential.host_key_title").to_string();
        let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
        let w = inner.width as usize;
        let max_prompt_rows = inner.height.saturating_sub(5) as usize;
        let mut lines: Vec<Line<'_>> = prompt_lines
            .into_iter()
            .take(max_prompt_rows)
            .map(|l| {
                Line::from(Span::styled(
                    format!(" {}", truncate_to_width(&l, w.saturating_sub(2))),
                    Style::default()
                        .fg(ctx.theme.fg_primary)
                        .add_modifier(Modifier::BOLD),
                ))
            })
            .collect();
        lines.push(credential_input_line(&shown, w, d.selected_all, ctx));
        lines.push(Line::from(Span::styled(
            format!(
                " {}",
                truncate_to_width(
                    &ctx.t_hints(
                        "dialog.credential.hint_host_key",
                        &credential_hint_args(ctx)
                    ),
                    w.saturating_sub(2)
                )
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )));
        frame.render_widget(Paragraph::new(lines), inner);
        let by = inner.bottom().saturating_sub(1);
        render_buttons(
            frame,
            ctx,
            inner.x + 1,
            by,
            inner.right(),
            &[
                DialogButtonSpec {
                    label: ctx.ok().into(),
                    selected: true,
                    enabled: true,
                    danger: false,
                    target: HitTarget::DialogButton(DialogButtonKind::Confirm),
                },
                DialogButtonSpec {
                    label: ctx.cancel().into(),
                    selected: false,
                    enabled: true,
                    danger: false,
                    target: HitTarget::DialogButton(DialogButtonKind::Cancel),
                },
            ],
            z,
        );
        return;
    }

    let rect = centered(screen, 72, 10);
    let title = ctx.t("dialog.credential.title").to_string();
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let w = inner.width as usize;
    let hint_key = if !d.masked {
        "dialog.credential.hint_plain"
    } else if d.revealed {
        "dialog.credential.hint_revealed"
    } else {
        "dialog.credential.hint_masked"
    };
    let cred_input_line = credential_input_line(&shown, w, d.selected_all, ctx);
    let lines = vec![
        Line::from(Span::styled(
            format!(" {}", truncate_to_width(&d.prompt, w.saturating_sub(2))),
            Style::default()
                .fg(ctx.theme.fg_primary)
                .add_modifier(Modifier::BOLD),
        )),
        cred_input_line,
        Line::from(Span::styled(
            format!(
                " {}",
                truncate_to_width(
                    &ctx.t_hints(hint_key, &credential_hint_args(ctx)),
                    w.saturating_sub(2)
                )
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Line::from(Span::styled(
            format!(
                " {}",
                truncate_to_width(ctx.t("dialog.credential.no_store"), w.saturating_sub(2))
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
    let by = inner.bottom().saturating_sub(1);
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        by,
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.ok().into(),
                selected: true,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_merge(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &MergeDialog,
    z: u8,
) {
    let rows = MergeDialogRow::ALL.len() as u16;
    let rect = centered(screen, 78, rows + 9);
    let title = ctx.t_fmt(
        "dialog.merge.title",
        &[("rev", &d.rev), ("cur", &d.current)],
    );
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let w = inner.width as usize;
    let count_line = match d.commit_count {
        Some(n) => {
            let n_s = n.to_string();
            ctx.t_fmt(
                "dialog.merge.commit_count",
                &[("count", &n_s), ("rev", &d.rev), ("cur", &d.current)],
            )
        }
        None => ctx.t("dialog.merge.commit_count_unknown").to_string(),
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(" {}", truncate_to_width(&count_line, w.saturating_sub(2))),
            Style::default().fg(ctx.theme.fg_primary),
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let o = &d.options;
    let none_lbl = ctx.t("dialog.merge.none").to_string();
    let label_w = 30usize;
    for (i, row) in MergeDialogRow::ALL.iter().copied().enumerate() {
        let y = inner.y + 2 + i as u16;
        if y >= inner.bottom().saturating_sub(2) {
            break;
        }
        let sel = i == d.selected;
        let (label, value, detail): (String, String, String) = match row {
            MergeDialogRow::FastForward => (
                ctx.t("dialog.merge.row_ff").to_string(),
                format!(
                    "‹ {} ›",
                    match o.ff.flag() {
                        Some(f) => f.to_string(),
                        None => ctx.t("dialog.merge.ff_default").to_string(),
                    }
                ),
                String::new(),
            ),
            MergeDialogRow::Squash => (
                format!("[{}] --squash", if o.squash { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.merge.squash_desc").to_string(),
            ),
            MergeDialogRow::NoCommit => (
                format!("[{}] --no-commit", if o.no_commit { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.merge.no_commit_desc").to_string(),
            ),
            MergeDialogRow::AllowUnrelated => (
                format!(
                    "[{}] --allow-unrelated-histories",
                    if o.allow_unrelated { "x" } else { " " }
                ),
                String::new(),
                String::new(),
            ),
            MergeDialogRow::Strategy => (
                ctx.t("dialog.merge.row_strategy").to_string(),
                format!("‹ {} ›", o.strategy.as_deref().unwrap_or(&none_lbl)),
                String::new(),
            ),
            MergeDialogRow::StrategyOption => (
                ctx.t("dialog.merge.row_strategy_option").to_string(),
                format!("‹ {} ›", o.strategy_option.as_deref().unwrap_or(&none_lbl)),
                String::new(),
            ),
            MergeDialogRow::Message => {
                let text = d.message_text().replace('\n', "⏎");
                let cursor = if sel { "▏" } else { "" };
                let shown = if text.is_empty() && !sel {
                    ctx.t("dialog.merge.message_placeholder").to_string()
                } else {
                    let avail = w.saturating_sub(label_w + 4);
                    let tail: String = text.chars().rev().collect();
                    let tail = truncate_to_width(&tail, avail);
                    tail.chars().rev().collect::<String>()
                };
                (
                    ctx.t("dialog.merge.row_message").to_string(),
                    format!("{shown}{cursor}"),
                    String::new(),
                )
            }
        };
        let bg = if sel {
            ctx.theme.bg_selection_focused
        } else {
            ctx.theme.bg_elevated
        };
        let mnemonic = row.mnemonic();
        let mut spans = vec![Span::styled(
            format!(" {mnemonic} "),
            Style::default()
                .fg(ctx.theme.fg_accent_link)
                .add_modifier(Modifier::UNDERLINED),
        )];
        let pad = label_w.saturating_sub(label.width());
        spans.push(Span::styled(
            format!("{label}{}", " ".repeat(pad)),
            Style::default().fg(ctx.theme.fg_bright),
        ));
        if !value.is_empty() {
            let value_style = if row == MergeDialogRow::Message {
                inline_text_value_style(
                    sel,
                    d.selected_all,
                    !d.message_text().is_empty(),
                    ctx.theme,
                )
            } else {
                Style::default().fg(ctx.theme.fg_accent_link)
            };
            spans.push(Span::styled(value, value_style));
        }
        if !detail.is_empty() {
            spans.push(Span::styled(
                format!(
                    "  {}",
                    truncate_to_width(&detail, w.saturating_sub(label_w + 6))
                ),
                Style::default().fg(ctx.theme.fg_muted),
            ));
        }
        let r = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            r,
        );
        ctx.hit_registry
            .register(r, z + 2, HitTarget::DialogOption(i));
    }
    let err = ctx.i18n.and_then(|i| d.error(i));
    let (hint, color) = match &err {
        Some(e) => (format!(" ✕ {e}"), ctx.theme.status_conflicted),
        None => {
            let summary = d.options.summary();
            let cmd = if summary.is_empty() {
                format!(" git merge {}", d.rev)
            } else {
                format!(" git merge {summary} {}", d.rev)
            };
            (cmd, ctx.theme.fg_muted)
        }
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&hint, w),
            Style::default().fg(color),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 1),
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(
                &ctx.t_hints(
                    "dialog.merge.hint",
                    &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
                        .keys(
                            "change",
                            &[
                                KeyAction::ModalToggle,
                                KeyAction::NavLeft,
                                KeyAction::NavRight,
                            ],
                        )
                        .key("newline", KeyAction::TextNewline)
                        .key("confirm", KeyAction::Confirm)
                        .key("close", KeyAction::Cancel),
                ),
                w,
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 1),
    );
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.t("dialog.merge.merge_btn").into(),
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_pull(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &PullDialog,
    z: u8,
) {
    let rows = PullDialogRow::ALL.len() as u16;
    let rect = centered(screen, 80, rows + 9);
    let title = ctx.t_fmt("dialog.pull.title", &[("cur", &d.current)]);
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let w = inner.width as usize;

    let remote_branches = d.branches_for_selected_remote();
    let status_line = if d.fetching {
        ctx.t("dialog.pull.fetching").to_string()
    } else {
        let count_s = remote_branches.len().to_string();
        let rem = d
            .options
            .effective_remote()
            .unwrap_or_else(|| ctx.t("dialog.pull.remote_default"));
        ctx.t_fmt(
            "dialog.pull.subtitle",
            &[("cur", &d.current), ("remote", rem), ("count", &count_s)],
        )
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(" {}", truncate_to_width(&status_line, w.saturating_sub(2))),
            Style::default().fg(ctx.theme.fg_primary),
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let o = &d.options;
    let label_w = 24usize;
    for (i, row) in PullDialogRow::ALL.iter().copied().enumerate() {
        let y = inner.y + 2 + i as u16;
        if y >= inner.bottom().saturating_sub(3) {
            break;
        }
        let sel = i == d.selected;
        let (label, value, detail): (String, String, String) = match row {
            PullDialogRow::Remote => (
                ctx.t("dialog.pull.row_remote").to_string(),
                format!(
                    "‹ {} ›",
                    o.effective_remote()
                        .unwrap_or_else(|| ctx.t("dialog.pull.remote_default"))
                ),
                String::new(),
            ),
            PullDialogRow::Branch => {
                let text = d.branch_text();
                let cursor = if sel { "▏" } else { "" };
                let shown = if text.is_empty() && !sel {
                    ctx.t("dialog.pull.branch_placeholder").to_string()
                } else {
                    truncate_to_width(text, w.saturating_sub(label_w + 8))
                };
                let hint = if remote_branches.is_empty() {
                    String::new()
                } else {
                    format!("‹{}›", remote_branches.len())
                };
                (
                    ctx.t("dialog.pull.row_branch").to_string(),
                    format!("{shown}{cursor}"),
                    hint,
                )
            }
            PullDialogRow::Rebase => (
                format!("[{}] --rebase", if o.rebase { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.pull.rebase_desc").to_string(),
            ),
            PullDialogRow::FastForward => (
                ctx.t("dialog.merge.row_ff").to_string(),
                format!(
                    "‹ {} ›",
                    match o.ff.flag() {
                        Some(f) => f.to_string(),
                        None => ctx.t("dialog.merge.ff_default").to_string(),
                    }
                ),
                String::new(),
            ),
            PullDialogRow::Squash => (
                format!("[{}] --squash", if o.squash { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.merge.squash_desc").to_string(),
            ),
            PullDialogRow::NoCommit => (
                format!("[{}] --no-commit", if o.no_commit { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.merge.no_commit_desc").to_string(),
            ),
            PullDialogRow::NoVerify => (
                format!("[{}] --no-verify", if o.no_verify { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.pull.no_verify_desc").to_string(),
            ),
        };
        let bg = if sel {
            ctx.theme.bg_selection_focused
        } else {
            ctx.theme.bg_elevated
        };
        let mnemonic = row.mnemonic();
        let mut spans = vec![Span::styled(
            format!(" {mnemonic} "),
            Style::default()
                .fg(ctx.theme.fg_accent_link)
                .add_modifier(Modifier::UNDERLINED),
        )];
        let pad = label_w.saturating_sub(label.width());
        spans.push(Span::styled(
            format!("{label}{}", " ".repeat(pad)),
            Style::default().fg(ctx.theme.fg_bright),
        ));
        if !value.is_empty() {
            let value_style = if row == PullDialogRow::Branch {
                inline_text_value_style(sel, d.selected_all, !d.branch_text().is_empty(), ctx.theme)
            } else {
                Style::default().fg(ctx.theme.fg_accent_link)
            };
            spans.push(Span::styled(value, value_style));
        }
        if !detail.is_empty() {
            spans.push(Span::styled(
                format!(
                    "  {}",
                    truncate_to_width(&detail, w.saturating_sub(label_w + 6))
                ),
                Style::default().fg(ctx.theme.fg_muted),
            ));
        }
        let r = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            r,
        );
        ctx.hit_registry
            .register(r, z + 2, HitTarget::DialogOption(i));
    }

    let err = ctx.i18n.and_then(|i| d.error(i));
    let (hint, color) = match &err {
        Some(e) => (format!(" ✕ {e}"), ctx.theme.status_conflicted),
        None => {
            let summary = d.options.summary();
            let cmd = if summary.is_empty() {
                " git pull --no-edit".to_string()
            } else {
                format!(" git pull {summary}")
            };
            (cmd, ctx.theme.fg_muted)
        }
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&hint, w),
            Style::default().fg(color),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 1),
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(
                &ctx.t_hints(
                    "dialog.pull.hint",
                    &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
                        .key("next", KeyAction::FocusNext)
                        .key("toggle", KeyAction::ModalToggle)
                        .key("fetch", KeyAction::DialogFetch)
                        .key("confirm", KeyAction::Confirm)
                        .key("close", KeyAction::Cancel),
                ),
                w,
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 1),
    );
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.t("dialog.pull.pull_btn").into(),
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.t("dialog.pull.fetch_btn").into(),
                selected: false,
                enabled: !d.fetching,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Fetch),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_rebase_options(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &RebaseDialog,
    z: u8,
) {
    let rows = RebaseDialogRow::ALL.len() as u16;
    let rect = centered(screen, 82, rows + 9);
    let title = ctx.t_fmt("dialog.rebase_opts.title", &[("cur", &d.current)]);
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let w = inner.width as usize;

    let subtitle = ctx.t_fmt("dialog.rebase_opts.subtitle", &[("cur", &d.current)]);
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(" {}", truncate_to_width(&subtitle, w.saturating_sub(2))),
            Style::default().fg(ctx.theme.fg_primary),
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let o = &d.options;
    let label_w = 24usize;
    let has_upstream = o.effective_upstream().is_some();
    for (i, row) in RebaseDialogRow::ALL.iter().copied().enumerate() {
        let y = inner.y + 2 + i as u16;
        if y >= inner.bottom().saturating_sub(3) {
            break;
        }
        let sel = i == d.selected;
        let disabled = row == RebaseDialogRow::Upstream && o.root;
        let (label, value, detail): (String, String, String) = match row {
            RebaseDialogRow::Onto => {
                let lbl = if has_upstream || o.root {
                    ctx.t("dialog.rebase_opts.row_onto_new")
                } else {
                    ctx.t("dialog.rebase_opts.row_onto")
                };
                let text = o.onto.as_str();
                let cursor = if sel { "▏" } else { "" };
                let shown = if text.is_empty() && !sel {
                    ctx.t("dialog.rebase_opts.onto_placeholder").to_string()
                } else {
                    truncate_to_width(text, w.saturating_sub(label_w + 8))
                };
                (lbl.to_string(), format!("{shown}{cursor}"), String::new())
            }
            RebaseDialogRow::Upstream => {
                let text = o.upstream.as_deref().unwrap_or("");
                let cursor = if sel && !disabled { "▏" } else { "" };
                let shown = if disabled {
                    ctx.t("dialog.rebase_opts.disabled_by_root").to_string()
                } else if text.is_empty() && !sel {
                    ctx.t("dialog.rebase_opts.upstream_placeholder").to_string()
                } else {
                    truncate_to_width(text, w.saturating_sub(label_w + 8))
                };
                (
                    ctx.t("dialog.rebase_opts.row_upstream").to_string(),
                    format!("{shown}{cursor}"),
                    String::new(),
                )
            }
            RebaseDialogRow::Branch => {
                let text = o.branch.as_deref().unwrap_or("");
                let cursor = if sel { "▏" } else { "" };
                let shown = if text.is_empty() && !sel {
                    ctx.t_fmt(
                        "dialog.rebase_opts.branch_placeholder",
                        &[("cur", &d.current)],
                    )
                } else {
                    truncate_to_width(text, w.saturating_sub(label_w + 8))
                };
                (
                    ctx.t("dialog.rebase_opts.row_branch").to_string(),
                    format!("{shown}{cursor}"),
                    String::new(),
                )
            }
            RebaseDialogRow::Interactive => (
                format!("[{}] --interactive", if o.interactive { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.rebase_opts.interactive_desc").to_string(),
            ),
            RebaseDialogRow::RebaseMerges => (
                format!(
                    "[{}] --rebase-merges",
                    if o.rebase_merges { "x" } else { " " }
                ),
                String::new(),
                ctx.t("dialog.rebase_opts.rebase_merges_desc").to_string(),
            ),
            RebaseDialogRow::UpdateRefs => (
                format!("[{}] --update-refs", if o.update_refs { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.rebase_opts.update_refs_desc").to_string(),
            ),
            RebaseDialogRow::KeepEmpty => (
                format!("[{}] --keep-empty", if o.keep_empty { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.rebase_opts.keep_empty_desc").to_string(),
            ),
            RebaseDialogRow::Autosquash => (
                format!("[{}] --autosquash", if o.autosquash { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.rebase_opts.autosquash_desc").to_string(),
            ),
            RebaseDialogRow::Root => (
                format!("[{}] --root", if o.root { "x" } else { " " }),
                String::new(),
                ctx.t("dialog.rebase_opts.root_desc").to_string(),
            ),
        };
        let bg = if sel {
            ctx.theme.bg_selection_focused
        } else {
            ctx.theme.bg_elevated
        };
        let mnemonic = row.mnemonic();
        let mut spans = vec![Span::styled(
            format!(" {mnemonic} "),
            Style::default()
                .fg(if disabled {
                    ctx.theme.fg_muted
                } else {
                    ctx.theme.fg_accent_link
                })
                .add_modifier(Modifier::UNDERLINED),
        )];
        let pad = label_w.saturating_sub(label.width());
        spans.push(Span::styled(
            format!("{label}{}", " ".repeat(pad)),
            Style::default().fg(if disabled {
                ctx.theme.fg_muted
            } else {
                ctx.theme.fg_bright
            }),
        ));
        if !value.is_empty() {
            let value_style = if disabled {
                Style::default().fg(ctx.theme.fg_muted)
            } else if row.is_text() {
                inline_text_value_style(
                    sel,
                    d.selected_all,
                    !d.current_text().is_empty(),
                    ctx.theme,
                )
            } else {
                Style::default().fg(ctx.theme.fg_accent_link)
            };
            spans.push(Span::styled(value, value_style));
        }
        if !detail.is_empty() {
            spans.push(Span::styled(
                format!(
                    "  {}",
                    truncate_to_width(&detail, w.saturating_sub(label_w + 6))
                ),
                Style::default().fg(ctx.theme.fg_muted),
            ));
        }
        let r = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            r,
        );
        ctx.hit_registry
            .register(r, z + 2, HitTarget::DialogOption(i));
    }

    let err = ctx.i18n.and_then(|i| d.error(i));
    let (hint, color) = match &err {
        Some(e) => (format!(" ✕ {e}"), ctx.theme.status_conflicted),
        None => {
            let summary = d.options.summary();
            let cmd = if summary.is_empty() {
                " git rebase".to_string()
            } else {
                format!(" git rebase {summary}")
            };
            (cmd, ctx.theme.fg_muted)
        }
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&hint, w),
            Style::default().fg(color),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 1),
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(
                &ctx.t_hints(
                    "dialog.rebase_opts.hint",
                    &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
                        .key("next", KeyAction::FocusNext)
                        .key("toggle", KeyAction::ModalToggle)
                        .key("confirm", KeyAction::Confirm)
                        .key("close", KeyAction::Cancel),
                ),
                w,
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 1),
    );
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.t("dialog.rebase_opts.start_btn").into(),
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn format_input_checkbox_line(on: bool, label: &str, hint: &str, inner_w: usize) -> String {
    let prefix = format!(" [{}] ", if on { "x" } else { " " });
    let suffix = format!("   ({hint})");
    let fixed_w = prefix.width() + suffix.width();
    if inner_w > fixed_w + 1 {
        let avail = inner_w.saturating_sub(fixed_w + 1);
        return format!("{prefix}{}{suffix}", truncate_to_width(label, avail));
    }
    let compact_suffix = format!(" ({hint})");
    let compact_fixed = prefix.width() + compact_suffix.width();
    if inner_w > compact_fixed {
        let avail = inner_w.saturating_sub(compact_fixed + 1);
        format!(
            "{prefix}{}{compact_suffix}",
            truncate_to_width(label, avail)
        )
    } else {
        truncate_to_width(&format!("{prefix}{compact_suffix}"), inner_w)
    }
}

fn render_input(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &InputDialog,
    z: u8,
) {
    let tab_hint = ctx.t_hints(
        "dialog.checkbox.tab_hint",
        &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
            .key("key", KeyAction::FocusNext),
    );
    let ctrl_s_hint = ctx.t_hints(
        "dialog.checkbox.ctrl_s_hint",
        &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
            .key("key", KeyAction::DialogToggleSecondary),
    );
    let title_w = d.title.width() + 4;
    let prompt_w = d.prompt.width() + 2;
    let checkbox_w = d
        .checkbox
        .as_ref()
        .map_or(0, |(label, _)| 5 + label.width() + 5 + tab_hint.width());
    let secondary_checkbox_w = d
        .secondary_checkbox
        .as_ref()
        .map_or(0, |(label, _)| 5 + label.width() + 5 + ctrl_s_hint.width());
    let desired_w = 64usize
        .max(title_w + 2)
        .max(prompt_w + 2)
        .max(checkbox_w + 4)
        .max(secondary_checkbox_w + 4);
    let h = 8 + u16::from(d.checkbox.is_some()) + u16::from(d.secondary_checkbox.is_some());
    let rect = centered(screen, desired_w.min(u16::MAX as usize) as u16, h);
    let inner = frame_block(frame, screen, ctx, rect, &d.title, false, z);
    let w = inner.width as usize;
    let err = ctx.i18n.and_then(|i| d.error(i));
    let shown_val = truncate_to_width(&d.value, w.saturating_sub(4));
    let val_pad = " ".repeat(w.saturating_sub(shown_val.width() + 3));
    let input_line = crate::views::underlined_selectable_input_line(
        " ",
        &shown_val,
        "▏",
        &val_pad,
        d.selected_all,
        ctx.theme,
    );
    let mut lines = vec![
        Line::from(Span::styled(
            format!(" {}", truncate_to_width(&d.prompt, w.saturating_sub(2))),
            Style::default().fg(ctx.theme.fg_primary),
        )),
        input_line,
        match &err {
            Some(e) => Line::from(Span::styled(
                format!(" ✕ {}", truncate_to_width(e, w.saturating_sub(4))),
                Style::default().fg(ctx.theme.status_conflicted),
            )),
            None => Line::from(Span::styled(
                " ✓",
                Style::default().fg(ctx.theme.status_added),
            )),
        },
    ];
    let mut next_cb_y = inner.y + 3;
    if let Some((label, on)) = &d.checkbox {
        lines.push(Line::from(Span::styled(
            format_input_checkbox_line(*on, label, &tab_hint, w),
            Style::default().fg(ctx.theme.fg_primary),
        )));
        ctx.hit_registry.register(
            Rect::new(inner.x, next_cb_y, inner.width, 1),
            z + 2,
            HitTarget::DialogCheckbox,
        );
        next_cb_y += 1;
    }
    if let Some((label, on)) = &d.secondary_checkbox {
        lines.push(Line::from(Span::styled(
            format_input_checkbox_line(*on, label, &ctrl_s_hint, w),
            Style::default().fg(ctx.theme.fg_primary),
        )));
        ctx.hit_registry.register(
            Rect::new(inner.x, next_cb_y, inner.width, 1),
            z + 2,
            HitTarget::DialogSecondaryCheckbox,
        );
    }
    frame.render_widget(Paragraph::new(lines), inner);
    let by = inner.bottom().saturating_sub(1);
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        by,
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.ok().into(),
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_choice(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &ChoiceDialog,
    z: u8,
) {
    let width: u16 = 72;
    let inner_w = width.saturating_sub(4) as usize;
    let body: Vec<String> = d.body.iter().flat_map(|l| wrap_text(l, inner_w)).collect();
    let opt_rows = if d.radio {
        d.options.len() * 2
    } else {
        d.options.len()
    };
    let cb_rows = if d.checkbox.is_some() { 2 } else { 0 };
    let h = (body.len() + opt_rows + cb_rows + 5) as u16;
    let rect = centered(screen, width, h);
    let inner = frame_block(frame, screen, ctx, rect, &d.title, d.danger, z);
    let mut y = inner.y;
    for l in &body {
        if y >= inner.bottom() {
            break;
        }
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", truncate_to_width(l, inner_w)),
                Style::default().fg(ctx.theme.fg_primary),
            )),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    y += 1;
    if let Some(cb) = &d.checkbox
        && y < inner.bottom().saturating_sub(2)
    {
        let cb_rect = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(
                    " [{}] {}   (Space)",
                    if cb.checked { "x" } else { " " },
                    truncate_to_width(&cb.label, inner_w.saturating_sub(15))
                ),
                Style::default().fg(ctx.theme.fg_primary),
            )),
            cb_rect,
        );
        ctx.hit_registry
            .register(cb_rect, z + 2, HitTarget::DialogCheckbox);
        y += 2;
    }
    if d.radio {
        for (i, o) in d.options.iter().enumerate() {
            if y + 1 >= inner.bottom() {
                break;
            }
            let sel = i == d.selected;
            let bg = if sel {
                ctx.theme.bg_selection_focused
            } else {
                ctx.theme.bg_elevated
            };
            let fg = if o.danger {
                ctx.theme.status_conflicted
            } else {
                ctx.theme.fg_bright
            };
            let mut spans = vec![Span::styled(
                format!(" {} ", if sel { "(•)" } else { "( )" }),
                Style::default().fg(ctx.theme.fg_accent_link),
            )];
            spans.extend(mnemonic_spans(
                &o.label,
                o.mnemonic,
                Style::default().fg(fg),
            ));
            if o.danger {
                spans.push(Span::styled(
                    ctx.t("dialog.reset.data_loss_badge").to_string(),
                    Style::default()
                        .fg(Color::White)
                        .bg(ctx.theme.status_conflicted)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            let r = Rect::new(inner.x, y, inner.width, 1);
            frame.render_widget(
                Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
                r,
            );
            ctx.hit_registry
                .register(r, z + 2, HitTarget::DialogOption(i));
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!(
                        "       {}",
                        truncate_to_width(&o.detail, inner_w.saturating_sub(7))
                    ),
                    Style::default().fg(ctx.theme.fg_muted),
                )),
                Rect::new(inner.x, y + 1, inner.width, 1),
            );
            y += 2;
        }
        let confirm_danger = d.options.get(d.selected).is_some_and(|o| o.danger);
        render_buttons(
            frame,
            ctx,
            inner.x + 1,
            inner.bottom().saturating_sub(1),
            inner.right(),
            &[
                DialogButtonSpec {
                    label: d.confirm_label.clone(),
                    selected: true,
                    enabled: true,
                    danger: confirm_danger,
                    target: HitTarget::DialogButton(DialogButtonKind::Confirm),
                },
                DialogButtonSpec {
                    label: ctx.cancel().into(),
                    selected: false,
                    enabled: true,
                    danger: false,
                    target: HitTarget::DialogButton(DialogButtonKind::Cancel),
                },
            ],
            z,
        );
        return;
    }
    // Button choices: one per line when they do not fit on a single row.
    let total: usize = d.options.iter().map(|o| o.label.width() + 4).sum();
    if total <= inner_w {
        let buttons: Vec<_> = d
            .options
            .iter()
            .enumerate()
            .map(|(i, o)| DialogButtonSpec {
                label: o.label.clone(),
                selected: i == d.selected,
                enabled: true,
                danger: o.danger,
                target: HitTarget::DialogOption(i),
            })
            .collect();
        render_buttons(
            frame,
            ctx,
            inner.x + 1,
            inner.bottom().saturating_sub(1),
            inner.right(),
            &buttons,
            z,
        );
    } else {
        for (i, o) in d.options.iter().enumerate() {
            if y >= inner.bottom() {
                break;
            }
            let label = if o.detail.is_empty() {
                o.label.clone()
            } else {
                format!("{}  — {}", o.label, o.detail)
            };
            render_buttons(
                frame,
                ctx,
                inner.x + 1,
                y,
                inner.right(),
                &[DialogButtonSpec {
                    label,
                    selected: i == d.selected,
                    enabled: true,
                    danger: o.danger,
                    target: HitTarget::DialogOption(i),
                }],
                z,
            );
            y += 1;
        }
    }
}

fn render_message(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &MessageDialog,
    z: u8,
) {
    let rect = centered(screen, 78, 18);
    let inner = frame_block(frame, screen, ctx, rect, &d.title, false, z);
    let text_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(2),
    );
    let (cur_line, cur_col) = d.cursor_line_col();
    let sel_style = Style::default()
        .fg(ctx.theme.fg_bright)
        .bg(ctx.theme.bg_selection_focused);
    let cursor_span = Span::styled("▏", Style::default().fg(ctx.theme.border_focused));
    let min_rows = d.text.split('\n').count();
    let ((lines, cursor_visual_row), total) =
        crate::widgets::scrollbar::wrapped_layout(text_area, min_rows, |width| {
            let (lines, cur_vis) = wrap_message_lines(
                &d.text,
                cur_line,
                cur_col,
                d.selected_all,
                width,
                Style::default().fg(ctx.theme.fg_bright),
                Style::default().fg(ctx.theme.fg_primary),
                sel_style,
                &cursor_span,
            );
            let total = lines.len();
            ((lines, cur_vis), total)
        });
    let height = usize::from(text_area.height);
    let scroll = d
        .scroll
        .unwrap_or_else(|| (cursor_visual_row + 1).saturating_sub(height))
        .min(total.saturating_sub(height));
    let text_area = ctx.scrollbar_with_body(
        frame,
        text_area,
        total,
        scroll,
        crate::widgets::scrollbar::ScrollTarget::Message,
    );
    let visible: Vec<Line<'static>> = lines.into_iter().skip(scroll).take(height).collect();
    frame.render_widget(
        Paragraph::new(visible).style(Style::default().bg(ctx.theme.bg_panel)),
        text_area,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            ctx.t_hints(
                "dialog.message.hint",
                &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
                    .keys(
                        "submit",
                        &[
                            KeyAction::TextSubmit,
                            KeyAction::TextNewline,
                            KeyAction::DialogToggleSecondary,
                        ],
                    )
                    .key("newline", KeyAction::TextConfirm)
                    .key("close", KeyAction::TextCancel),
            ),
            Style::default().fg(ctx.theme.fg_muted),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(2), inner.width, 1),
    );
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.ok().into(),
                selected: true,
                enabled: !d.text.trim().is_empty(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

#[allow(clippy::too_many_arguments)]
fn wrap_message_lines(
    text: &str,
    cur_line: usize,
    cur_col: usize,
    selected_all: bool,
    width: usize,
    first_style: Style,
    body_style: Style,
    sel_style: Style,
    cursor_span: &Span<'static>,
) -> (Vec<Line<'static>>, usize) {
    use unicode_width::UnicodeWidthChar;

    let inner_w = width.saturating_sub(1).max(1);
    let mut out = Vec::new();
    let mut cursor_visual_row = 0usize;

    for (i, line_str) in text.split('\n').enumerate() {
        let style = if selected_all && !text.is_empty() {
            sel_style
        } else if i == 0 {
            first_style
        } else {
            body_style
        };
        let show_cursor = !(selected_all && !text.is_empty()) && i == cur_line;

        if !show_cursor {
            if line_str.is_empty() {
                if i == cur_line {
                    cursor_visual_row = out.len();
                }
                out.push(Line::from(Span::raw(" ")));
                continue;
            }
            let mut buf = String::new();
            let mut used = 0usize;
            for ch in line_str.chars() {
                let cw = ch.width().unwrap_or(0);
                if used + cw > inner_w && used > 0 {
                    out.push(Line::from(vec![
                        Span::raw(" "),
                        Span::styled(std::mem::take(&mut buf), style),
                    ]));
                    used = 0;
                }
                buf.push(ch);
                used += cw;
            }
            if i == cur_line {
                cursor_visual_row = out.len();
            }
            out.push(Line::from(vec![Span::raw(" "), Span::styled(buf, style)]));
            continue;
        }

        let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        let mut buf = String::new();
        let mut used = 0usize;
        let mut cursor_placed = false;

        let flush = |out: &mut Vec<Line<'static>>,
                     spans: &mut Vec<Span<'static>>,
                     buf: &mut String,
                     used: &mut usize| {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(buf), style));
            }
            out.push(Line::from(std::mem::replace(spans, vec![Span::raw(" ")])));
            *used = 0;
        };

        for (char_idx, ch) in line_str.chars().enumerate() {
            if char_idx == cur_col {
                if used + 1 > inner_w && used > 0 {
                    flush(&mut out, &mut spans, &mut buf, &mut used);
                }
                if !buf.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut buf), style));
                }
                cursor_visual_row = out.len();
                spans.push(cursor_span.clone());
                used += 1;
                cursor_placed = true;
            }
            let cw = ch.width().unwrap_or(0);
            if used + cw > inner_w && used > 0 {
                flush(&mut out, &mut spans, &mut buf, &mut used);
            }
            buf.push(ch);
            used += cw;
        }
        if !cursor_placed {
            if used + 1 > inner_w && used > 0 {
                flush(&mut out, &mut spans, &mut buf, &mut used);
            }
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), style));
            }
            cursor_visual_row = out.len();
            spans.push(cursor_span.clone());
        } else if !buf.is_empty() {
            spans.push(Span::styled(buf, style));
        }
        out.push(Line::from(spans));
    }

    if out.is_empty() {
        out.push(Line::from(vec![Span::raw(" "), cursor_span.clone()]));
    }
    (out, cursor_visual_row)
}

fn render_rebase(
    frame: &mut Frame<'_>,
    screen: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    d: &RebaseTodoDialog,
    z: u8,
) {
    let min_preview = if d.show_diff { 14u16 } else { 7u16 };
    let desired_h = (d.entries.len() as u16 + min_preview + 7).max(16);
    let h = desired_h.min(screen.height.saturating_sub(2));
    let w = if d.show_diff {
        screen.width.saturating_sub(6).min(112)
    } else {
        96
    };
    let rect = centered(screen, w, h);
    let base_str = d.base.map_or("--root".to_string(), |b| b.short());
    let title = ctx.t_fmt("dialog.rebase.title", &[("base", &base_str)]);
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let usable_h = inner.height.saturating_sub(3) as usize; // reserve hint + error + buttons
    let (list_h, preview_h) = if d.show_diff {
        let lh = (usable_h / 3).max(3).min(d.entries.len().max(1) + 1);
        (lh.saturating_sub(1), usable_h.saturating_sub(lh))
    } else {
        let ph = usable_h.clamp(3, 7).min(usable_h.saturating_sub(2));
        let lh = usable_h.saturating_sub(ph + 1);
        (lh, ph)
    };
    let (list, _, scroll) = ctx.list_scrollbar(
        frame,
        Rect::new(inner.x, inner.y + 1, inner.width, list_h as u16),
        d.entries.len(),
        d.selected,
        crate::widgets::scrollbar::ScrollTarget::RebaseEntries,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            ctx.t("dialog.rebase.columns").to_string(),
            Style::default()
                .fg(ctx.theme.fg_muted)
                .add_modifier(Modifier::BOLD),
        )),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    for (vis, (i, e)) in d
        .entries
        .iter()
        .enumerate()
        .skip(scroll)
        .take(list_h)
        .enumerate()
    {
        let y = inner.y + 1 + vis as u16;
        let sel = i == d.selected;
        let color = match e.action {
            TodoAction::Pick => ctx.theme.fg_primary,
            TodoAction::Reword => ctx.theme.fg_accent_link,
            TodoAction::Edit => ctx.theme.status_added,
            TodoAction::Squash | TodoAction::Fixup => ctx.theme.status_modified,
            TodoAction::Drop => ctx.theme.status_conflicted,
            TodoAction::UpdateRef => ctx.theme.fg_muted,
        };
        let subject = e
            .message
            .as_deref()
            .filter(|_| e.action == TodoAction::Reword)
            .and_then(|m| m.lines().next())
            .unwrap_or(&e.subject);
        let mut subject_style = Style::default().fg(ctx.theme.fg_primary);
        if e.action == TodoAction::Drop {
            subject_style = subject_style
                .fg(ctx.theme.fg_muted)
                .add_modifier(Modifier::CROSSED_OUT);
        } else if e.action == TodoAction::UpdateRef {
            subject_style = Style::default()
                .fg(ctx.theme.fg_muted)
                .add_modifier(Modifier::ITALIC);
        }
        let act_lbl = ctx.todo_action_label(e.action);
        let act_pad = " ".repeat(11usize.saturating_sub(act_lbl.width()));
        let oid_col = if e.action == TodoAction::UpdateRef {
            "  (ref)  ".to_string()
        } else {
            format!(" {}  ", e.oid.short())
        };
        let line = Line::from(vec![
            Span::styled(
                format!(" {act_lbl}{act_pad}"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(oid_col, Style::default().fg(ctx.theme.fg_accent_link)),
            Span::styled(
                truncate_to_width(subject, list.width.saturating_sub(24) as usize),
                subject_style,
            ),
        ]);
        let r = Rect::new(inner.x, y, list.width, 1);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(if sel {
                ctx.theme.bg_selection_focused
            } else {
                ctx.theme.bg_elevated
            })),
            r,
        );
        ctx.hit_registry
            .register(r, z + 2, HitTarget::DialogOption(i));
    }

    // ── Bottom commit changed-files summary / full Diff preview ──
    let preview_y = inner.y + 1 + list_h as u16;
    if preview_h >= 2 && preview_y < inner.bottom().saturating_sub(2) {
        let preview_rect = Rect::new(inner.x, preview_y, inner.width, preview_h as u16);
        render_rebase_preview(frame, preview_rect, state, ctx, d);
    }

    let hint_y = inner.bottom().saturating_sub(2);
    let err = ctx.i18n.and_then(|i| d.error(i));
    let (hint, color) = match &err {
        Some(e) => (format!(" ✕ {e}"), ctx.theme.status_conflicted),
        None if d.show_diff => (
            ctx.t_hints(
                "dialog.rebase.diff_hint",
                &ctx.hints(&[KeymapScope::RebaseTodo, KeymapScope::Modal])
                    .keys(
                        "scroll",
                        &[
                            KeyAction::CursorUp,
                            KeyAction::CursorDown,
                            KeyAction::PageUp,
                            KeyAction::PageDown,
                        ],
                    )
                    .keys("files", &[KeyAction::PrevFile, KeyAction::NextFile])
                    .key("diff", KeyAction::RebaseToggleDiff)
                    .key("close", KeyAction::Cancel),
            ),
            ctx.theme.fg_muted,
        ),
        None => (
            ctx.t_hints(
                "dialog.rebase.hint",
                &ctx.hints(&[KeymapScope::RebaseTodo, KeymapScope::Modal])
                    .key("pick", KeyAction::RebasePick)
                    .key("reword", KeyAction::RebaseReword)
                    .key("edit", KeyAction::RebaseEdit)
                    .key("squash", KeyAction::RebaseSquash)
                    .key("fixup", KeyAction::RebaseFixup)
                    .key("drop", KeyAction::RebaseDrop)
                    .key("diff", KeyAction::RebaseToggleDiff)
                    .key("prev_file", KeyAction::PrevFile)
                    .key("next_file", KeyAction::NextFile)
                    .key("cycle", KeyAction::RebaseCycleAction)
                    .key("up", KeyAction::RebaseMoveUp)
                    .key("down", KeyAction::RebaseMoveDown),
            ),
            ctx.theme.fg_muted,
        ),
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&hint, inner.width as usize),
            Style::default().fg(color),
        )),
        Rect::new(inner.x, hint_y, inner.width, 1),
    );
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: ctx.t("dialog.rebase.start_btn").into(),
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

fn render_rebase_preview(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    ctx: &mut RenderContext<'_>,
    d: &RebaseTodoDialog,
) {
    let w = area.width as usize;
    let sep = "─".repeat(w);
    let Some(details_key) = d.desired_details_key() else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                sep,
                Style::default().fg(ctx.theme.border_splitter),
            )),
            Rect::new(area.x, area.y, area.width, 1),
        );
        if area.height >= 2 {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", ctx.t("dialog.rebase.update_ref_readonly")),
                    Style::default().fg(ctx.theme.fg_muted),
                )),
                Rect::new(area.x, area.y + 1, area.width, 1),
            );
        }
        return;
    };
    let Some(bundle) = state.diff_caches.details.peek(&details_key) else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                sep,
                Style::default().fg(ctx.theme.border_splitter),
            )),
            Rect::new(area.x, area.y, area.width, 1),
        );
        if area.height >= 2 {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!(" {}", ctx.t("dialog.rebase.preview_loading")),
                    Style::default().fg(ctx.theme.fg_muted),
                )),
                Rect::new(area.x, area.y + 1, area.width, 1),
            );
        }
        return;
    };

    let count_s = bundle.changes.len().to_string();
    let header_text = if d.show_diff {
        let sel_idx = d.selected_file.min(bundle.changes.len().saturating_sub(1));
        if let Some(ch) = bundle.changes.get(sel_idx) {
            let idx_s = (sel_idx + 1).to_string();
            ctx.t_fmt(
                "dialog.rebase.diff_header",
                &[("idx", &idx_s), ("count", &count_s), ("path", &ch.path)],
            )
        } else {
            ctx.t("dialog.rebase.preview_empty").to_string()
        }
    } else {
        ctx.t_fmt("dialog.rebase.preview_header", &[("count", &count_s)])
    };
    let header_line = Line::from(vec![
        Span::styled(
            format!(" {header_text} "),
            Style::default()
                .fg(ctx.theme.fg_accent_link)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "─".repeat(w.saturating_sub(header_text.width() + 2)),
            Style::default().fg(ctx.theme.border_splitter),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(header_line),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let body_h = area.height.saturating_sub(1) as usize;
    if body_h == 0 {
        return;
    }

    if bundle.changes.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", ctx.t("dialog.rebase.preview_empty")),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
        return;
    }

    let sel_file = d.selected_file.min(bundle.changes.len() - 1);
    if !d.show_diff {
        let (list, _, start) = ctx.list_scrollbar_with_body(
            frame,
            Rect::new(area.x, area.y + 1, area.width, body_h as u16),
            bundle.changes.len(),
            sel_file,
            crate::widgets::scrollbar::ScrollTarget::RebaseFiles,
        );
        let area = Rect {
            width: list.width,
            ..area
        };
        let w = area.width as usize;
        for (vis, (i, ch)) in bundle
            .changes
            .iter()
            .enumerate()
            .skip(start)
            .take(body_h)
            .enumerate()
        {
            let y = area.y + 1 + vis as u16;
            let (badge, col) = match ch.kind {
                FileStatusKind::Added => ("A", ctx.theme.status_added),
                FileStatusKind::Deleted => ("D", ctx.theme.status_deleted),
                FileStatusKind::Renamed => ("R", ctx.theme.status_renamed),
                FileStatusKind::Copied => ("C", ctx.theme.status_renamed),
                _ => ("M", ctx.theme.status_modified),
            };
            let stats = format!(" +{} -{}", ch.additions, ch.deletions);
            let path_w = w.saturating_sub(stats.width() + 5);
            let is_sel = i == sel_file;
            let line = Line::from(vec![
                Span::styled(
                    format!(" {badge} "),
                    Style::default().fg(col).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_to_width(&ch.path, path_w),
                    Style::default().fg(ctx.theme.fg_primary),
                ),
                Span::styled(stats, Style::default().fg(ctx.theme.fg_muted)),
            ]);
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(if is_sel {
                    ctx.theme.bg_panel
                } else {
                    ctx.theme.bg_elevated
                })),
                Rect::new(area.x, y, area.width, 1),
            );
        }
        return;
    }

    let change = &bundle.changes[sel_file];
    let diff_key = FileDiffKey {
        details: details_key,
        path: change.path.clone(),
        old_path: change.old_path.clone(),
        context: DiffContext::from_lines(state.config.jbgit.diff.context_lines),
        whitespace: state.config.jbgit.diff.whitespace.to_core(),
    };
    let Some(diff) = state.diff_caches.peek_diff(&diff_key) else {
        ctx.record_scroll_bound(ScrollPane::RebaseDiff, body_h, 0);
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(" {}", ctx.t("dialog.rebase.preview_loading")),
                Style::default().fg(ctx.theme.fg_muted),
            )),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
        return;
    };

    let total = if diff.is_binary || diff.hunks.is_empty() {
        1
    } else {
        diff.hunks.iter().map(|h| 1 + h.lines.len()).sum()
    };
    let max_scroll = total.saturating_sub(body_h);
    ctx.record_scroll_bound(ScrollPane::RebaseDiff, body_h, max_scroll);
    let offset = d.diff_scroll.offset().min(max_scroll);
    let list = ctx.scrollbar(
        frame,
        Rect::new(area.x, area.y + 1, area.width, body_h as u16),
        total,
        offset,
        ScrollPane::RebaseDiff,
    );
    let line_w = list.width as usize;
    let mut visible_lines: Vec<Line<'static>> = Vec::with_capacity(body_h);
    if diff.is_binary {
        if offset == 0 {
            visible_lines.push(Line::from(Span::styled(
                truncate_to_width(&format!(" {}", ctx.t("diff.binary_file")), line_w),
                Style::default().fg(ctx.theme.fg_muted),
            )));
        }
    } else if diff.hunks.is_empty() {
        if offset == 0 {
            visible_lines.push(Line::from(Span::styled(
                truncate_to_width(&format!(" {}", ctx.t("diff.no_changes")), line_w),
                Style::default().fg(ctx.theme.fg_muted),
            )));
        }
    } else {
        let tab_size = ctx.diff_tab_size();
        let mut row_idx = 0usize;
        'outer: for hunk in &diff.hunks {
            let hunk_rows = 1 + hunk.lines.len();
            if row_idx + hunk_rows <= offset {
                row_idx += hunk_rows;
                continue;
            }
            if row_idx >= offset {
                visible_lines.push(Line::from(Span::styled(
                    truncate_to_width(&hunk.header, line_w),
                    Style::default()
                        .fg(ctx.theme.fg_accent_link)
                        .bg(ctx.theme.bg_panel),
                )));
                if visible_lines.len() >= body_h {
                    break;
                }
            }
            row_idx += 1;
            let skip_in_hunk = offset.saturating_sub(row_idx);
            row_idx += skip_in_hunk;
            for dl in hunk.lines.iter().skip(skip_in_hunk) {
                let (prefix, fg) = match dl.kind {
                    DiffLineKind::Added => ('+', ctx.theme.status_added),
                    DiffLineKind::Deleted => ('-', ctx.theme.status_deleted),
                    DiffLineKind::Context => (' ', ctx.theme.fg_primary),
                    DiffLineKind::NoNewline => ('\\', ctx.theme.fg_muted),
                };
                let expanded = crate::syntax::expand_tabs_to_stops(&dl.text, tab_size);
                let text = format!("{prefix}{expanded}");
                visible_lines.push(Line::from(Span::styled(
                    truncate_to_width(&text, line_w),
                    Style::default().fg(fg),
                )));
                row_idx += 1;
                if visible_lines.len() >= body_h {
                    break 'outer;
                }
            }
        }
    }
    for (vis, line) in visible_lines.into_iter().enumerate() {
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(area.x, area.y + 1 + vis as u16, list.width, 1),
        );
    }
}

fn render_create_patch(
    frame: &mut Frame<'_>,
    screen: Rect,
    ctx: &mut RenderContext<'_>,
    d: &CreatePatchDialog,
    z: u8,
) {
    let rect = centered(screen, 84, 12);
    let title = ctx.t("dialog.create_patch.title").to_string();
    let inner = frame_block(frame, screen, ctx, rect, &title, false, z);
    let width = inner.width as usize;
    let muted = Style::default().fg(ctx.theme.fg_muted);

    // Row 0: Destination (File vs Clipboard)
    let dest_sel = d.row() == CreatePatchRow::Destination;
    let dest_bg = if dest_sel {
        ctx.theme.bg_selection_focused
    } else {
        ctx.theme.bg_elevated
    };
    let file_radio = if !d.to_clipboard { "●" } else { "○" };
    let clip_radio = if d.to_clipboard { "●" } else { "○" };
    let dest_line = Line::from(vec![
        Span::styled(
            format!(" {}: ", ctx.t("dialog.create_patch.destination")),
            muted.bg(dest_bg),
        ),
        Span::styled(
            format!(
                "{file_radio} {}   {clip_radio} {}",
                ctx.t("dialog.create_patch.to_file"),
                ctx.t("dialog.create_patch.to_clipboard")
            ),
            Style::default().fg(ctx.theme.fg_primary).bg(dest_bg),
        ),
    ]);
    let r0 = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    frame.render_widget(
        Paragraph::new(dest_line).style(Style::default().bg(dest_bg)),
        r0,
    );
    ctx.hit_registry
        .register(r0, z + 2, HitTarget::DialogOption(0));

    // Row 1: Output path (enabled when File)
    let path_sel = d.row() == CreatePatchRow::Path;
    let path_bg = if path_sel && !d.to_clipboard {
        ctx.theme.bg_selection_focused
    } else {
        ctx.theme.bg_elevated
    };
    let cursor = if path_sel && !d.to_clipboard {
        "▏"
    } else {
        ""
    };
    let path_fg = if d.to_clipboard {
        ctx.theme.fg_muted
    } else {
        ctx.theme.fg_primary
    };
    let path_lbl = format!(" {}: ", ctx.t("dialog.create_patch.path"));
    let path_avail = width.saturating_sub(path_lbl.width() + 2);
    let shown_path = if d.path.width() > path_avail && path_avail > 2 {
        let mut chars: Vec<char> = d.path.chars().collect();
        while chars.iter().collect::<String>().width() + 1 > path_avail && !chars.is_empty() {
            chars.remove(0);
        }
        format!("…{}", chars.into_iter().collect::<String>())
    } else {
        d.path.clone()
    };
    let r1 = Rect::new(inner.x, inner.y + 3, inner.width, 1);
    let path_text_spans = if d.editing_path() && d.selected_all && !shown_path.is_empty() {
        vec![
            Span::styled(path_lbl, muted.bg(path_bg)),
            Span::styled(
                shown_path,
                Style::default()
                    .fg(ctx.theme.fg_bright)
                    .bg(ctx.theme.border_focused),
            ),
            Span::styled(cursor, Style::default().fg(path_fg).bg(path_bg)),
        ]
    } else {
        vec![
            Span::styled(path_lbl, muted.bg(path_bg)),
            Span::styled(
                format!("{shown_path}{cursor}"),
                Style::default().fg(path_fg).bg(path_bg),
            ),
        ]
    };
    frame.render_widget(
        Paragraph::new(Line::from(path_text_spans)).style(Style::default().bg(path_bg)),
        r1,
    );
    ctx.hit_registry
        .register(r1, z + 2, HitTarget::DialogOption(1));

    // Row 2: Reverse (-R)
    let rev_sel = d.row() == CreatePatchRow::Reverse;
    let rev_bg = if rev_sel {
        ctx.theme.bg_selection_focused
    } else {
        ctx.theme.bg_elevated
    };
    let rev_box = if d.reverse { "[x]" } else { "[ ]" };
    let r2 = Rect::new(inner.x, inner.y + 5, inner.width, 1);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" {rev_box} {}", ctx.t("dialog.create_patch.reverse")),
            Style::default()
                .fg(if d.reverse {
                    ctx.theme.fg_accent_link
                } else {
                    ctx.theme.fg_primary
                })
                .bg(rev_bg),
        )))
        .style(Style::default().bg(rev_bg)),
        r2,
    );
    ctx.hit_registry
        .register(r2, z + 2, HitTarget::DialogOption(2));

    // Error / hint line.
    let err = ctx.i18n.and_then(|i| d.error(i));
    let (hint, hint_fg) = match &err {
        Some(e) => (format!(" ✕ {e}"), ctx.theme.status_conflicted),
        None => (
            format!(
                " {}",
                ctx.t_hints(
                    "dialog.create_patch.hint",
                    &ctx.hints(&crate::dialogs::DIALOG_SCOPES)
                        .key("toggle", KeyAction::ModalToggle)
                        .key("complete", KeyAction::TextComplete)
                        .key("confirm", KeyAction::Confirm)
                        .key("close", KeyAction::Cancel),
                )
            ),
            ctx.theme.fg_muted,
        ),
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_to_width(&hint, width),
            Style::default().fg(hint_fg),
        )),
        Rect::new(inner.x, inner.bottom().saturating_sub(3), inner.width, 1),
    );

    let confirm_lbl = if d.to_clipboard {
        ctx.t("dialog.create_patch.copy_btn").into()
    } else {
        ctx.t("dialog.create_patch.create_btn").into()
    };
    render_buttons(
        frame,
        ctx,
        inner.x + 1,
        inner.bottom().saturating_sub(1),
        inner.right(),
        &[
            DialogButtonSpec {
                label: confirm_lbl,
                selected: true,
                enabled: err.is_none(),
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Confirm),
            },
            DialogButtonSpec {
                label: ctx.cancel().into(),
                selected: false,
                enabled: true,
                danger: false,
                target: HitTarget::DialogButton(DialogButtonKind::Cancel),
            },
        ],
        z,
    );
}

/// Dialog checkbox label whose `{key}` placeholder shows the active `[dialog]`
/// binding for the option's toggle action.
fn dialog_option_label(ctx: &RenderContext<'_>, key: &str, action: &KeyAction) -> String {
    let shortcut = ctx.keymap().hint_key(&[KeymapScope::Dialog], action);
    ctx.t_fmt(key, &[("key", &shortcut)])
}

/// Placeholders shared by the credential prompt hints.
fn credential_hint_args<'a>(ctx: &'a RenderContext<'_>) -> crate::keymap::HintArgs<'a> {
    ctx.hints(&[KeymapScope::TextInput, KeymapScope::Modal])
        .key("reveal", KeyAction::TextComplete)
        .key("confirm", KeyAction::TextConfirm)
        .key("close", KeyAction::TextCancel)
}
