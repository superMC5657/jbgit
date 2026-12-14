//! Commit references shared by the clickable message text and its keyboard picker.

use std::collections::HashSet;

use jbgit_core::{Oid, PaneId, RepoSnapshot, WorkspaceTab};

use crate::app::{AppState, ModalLayer};

type CommitHashSpan = (usize, usize, Oid);

/// Finds word-bounded 7..=40 hex commit hash tokens in `text` that resolve to a
/// commit in `snap`, returning `(byte_start, byte_end, resolved_oid)`.
fn commit_hash_ref_ranges(text: &str, snap: Option<&RepoSnapshot>) -> Vec<CommitHashSpan> {
    let Some(snap) = snap else {
        return Vec::new();
    };
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            let end = i;
            let len = end - start;
            let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if left_ok
                && right_ok
                && (7..=40).contains(&len)
                && let Some(oid) = snap.resolve_revision(&text[start..end])
            {
                out.push((start, end, oid));
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Resolve the whole line before wrapping. A fragment of a wide token must
/// not be matched as an unrelated short SHA after a terminal resize.
pub(crate) fn wrapped_message_line(
    raw: &str,
    width: usize,
    snap: Option<&RepoSnapshot>,
) -> impl Iterator<Item = (String, Vec<CommitHashSpan>)> {
    let links = commit_hash_ref_ranges(raw, snap);
    let mut cursor = 0;
    crate::views::wrap_text(raw, width)
        .into_iter()
        .map(move |chunk| {
            // wrap_text only drops trailing whitespace; chunks otherwise preserve
            // source byte order.
            let Some(start_at) = raw[cursor..].find(&chunk) else {
                return (chunk, Vec::new());
            };
            let start = cursor + start_at;
            let end = start + chunk.len();
            cursor = end;
            let first = links.partition_point(|&(_, b, _)| b <= start);
            let spans = links[first..]
                .iter()
                .take_while(|&&(a, _, _)| a < end)
                .map(|&(a, b, oid)| (a.saturating_sub(start), b.min(end) - start, oid))
                .collect();
            (chunk, spans)
        })
}

fn message_links(message: &str, snap: Option<&RepoSnapshot>) -> Vec<Oid> {
    let mut seen = HashSet::new();
    message
        .lines()
        .flat_map(|line| commit_hash_ref_ranges(line, snap))
        .map(|(_, _, oid)| oid)
        .filter(|&oid| seen.insert(oid))
        .collect()
}

pub(crate) fn has_message_links(message: &str, snap: Option<&RepoSnapshot>) -> bool {
    message
        .lines()
        .any(|line| !commit_hash_ref_ranges(line, snap).is_empty())
}

impl AppState {
    fn details_link_source(&self) -> &[jbgit_core::CommitDetails] {
        if self.active_tab != WorkspaceTab::Log
            || self.focused_pane != PaneId::LogDetailsDiff
            || self.log_diff_is_visible()
        {
            return &[];
        }
        self.log
            .details
            .current_bundle(&self.diff_caches)
            .map_or(&[], |bundle| bundle.details.as_slice())
    }

    pub(crate) fn has_details_commit_links(&self) -> bool {
        match self.details_link_source() {
            [] => false,
            [commit] => has_message_links(&commit.message, self.repo_snapshot.as_deref()),
            _ => true,
        }
    }

    fn details_commit_links(&self) -> Vec<Oid> {
        match self.details_link_source() {
            [] => Vec::new(),
            [commit] => {
                // Parent links have the existing Go to Parent command/chooser.
                message_links(&commit.message, self.repo_snapshot.as_deref())
            }
            commits => commits.iter().map(|d| d.oid).collect(),
        }
    }

    pub(crate) fn open_commit_links(&mut self) {
        let targets = match self.modal_stack.last() {
            Some(ModalLayer::CommitMessage { message, .. }) => {
                message_links(message, self.repo_snapshot.as_deref())
            }
            None => self.details_commit_links(),
            _ => return,
        };
        if !targets.is_empty() {
            self.push_modal(ModalLayer::CommitLinks {
                targets,
                selected: 0,
            });
        }
    }
}
