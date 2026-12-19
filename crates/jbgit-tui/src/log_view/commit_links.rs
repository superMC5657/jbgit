//! Commit references shared by the clickable message text and its keyboard picker.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use jbgit_core::{CommitChangesBundle, Oid, PaneId, RepoSnapshot, WorkspaceTab};
use rustc_hash::FxHashSet;

use crate::app::{AppState, ModalLayer};

type CommitHashSpan = (usize, usize, Oid);
const CACHED_MESSAGES: usize = 8;

#[derive(Debug, Default)]
pub(crate) struct MessageLinks {
    // Only lines that actually contain a resolved commit reference are stored.
    lines: Vec<(usize, Vec<CommitHashSpan>)>,
    targets: Vec<Oid>,
}

impl MessageLinks {
    pub(crate) fn line_spans(&self, index: usize) -> &[CommitHashSpan] {
        self.lines
            .binary_search_by_key(&index, |&(line, _)| line)
            .map_or(&[], |i| &self.lines[i].1)
    }

    pub(crate) fn has_targets(&self) -> bool {
        !self.targets.is_empty()
    }
}

#[derive(Default)]
struct SnapshotLinks {
    snapshot: Option<Weak<RepoSnapshot>>,
    // No setup cost on snapshots whose viewed messages contain no SHA tokens.
    sorted_oids: Option<Vec<Oid>>,
    messages: VecDeque<(WeakMessage, Arc<MessageLinks>)>,
}

#[derive(Default)]
pub(crate) struct CommitLinksCache(RefCell<SnapshotLinks>);

#[derive(Clone, Copy)]
enum Source<'a> {
    Details(&'a Arc<CommitChangesBundle>),
    Expanded(&'a Arc<str>),
}

enum WeakMessage {
    Details(Weak<CommitChangesBundle>),
    Expanded(Weak<str>),
}

impl WeakMessage {
    fn matches(&self, source: Source<'_>) -> bool {
        match (self, source) {
            (Self::Details(a), Source::Details(b)) => std::ptr::eq(a.as_ptr(), Arc::as_ptr(b)),
            (Self::Expanded(a), Source::Expanded(b)) => std::ptr::eq(a.as_ptr(), Arc::as_ptr(b)),
            _ => false,
        }
    }
}

impl Source<'_> {
    fn downgrade(self) -> WeakMessage {
        match self {
            Self::Details(bundle) => WeakMessage::Details(Arc::downgrade(bundle)),
            Self::Expanded(text) => WeakMessage::Expanded(Arc::downgrade(text)),
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Details(bundle) => bundle.details.first().map_or("", |d| &d.message),
            Self::Expanded(text) => text,
        }
    }
}

impl CommitLinksCache {
    pub(crate) fn details(
        &self,
        snapshot: Option<&Arc<RepoSnapshot>>,
        bundle: &Arc<CommitChangesBundle>,
    ) -> Arc<MessageLinks> {
        self.get(snapshot, Source::Details(bundle))
    }

    pub(crate) fn expanded(
        &self,
        snapshot: Option<&Arc<RepoSnapshot>>,
        text: &Arc<str>,
    ) -> Arc<MessageLinks> {
        self.get(snapshot, Source::Expanded(text))
    }

    fn get(&self, snapshot: Option<&Arc<RepoSnapshot>>, source: Source<'_>) -> Arc<MessageLinks> {
        let mut cache = self.0.borrow_mut();
        let Some(snapshot) = snapshot else {
            *cache = SnapshotLinks::default();
            return Arc::default();
        };
        if cache
            .snapshot
            .as_ref()
            .is_none_or(|start| !std::ptr::eq(start.as_ptr(), Arc::as_ptr(snapshot)))
        {
            *cache = SnapshotLinks {
                snapshot: Some(Arc::downgrade(snapshot)),
                ..SnapshotLinks::default()
            };
        }
        if let Some(idx) = cache
            .messages
            .iter()
            .position(|(cached, _)| cached.matches(source))
        {
            let entry = cache
                .messages
                .remove(idx)
                .expect("position came from the cache");
            let links = Arc::clone(&entry.1);
            cache.messages.push_front(entry);
            return links;
        }

        let mut links = MessageLinks::default();
        let mut seen = FxHashSet::default();
        for (index, line) in source.text().lines().enumerate() {
            let spans = commit_hash_ref_ranges(line, |token| {
                let ordered = cache.sorted_oids.get_or_insert_with(|| {
                    let mut oids: Vec<_> = snapshot.commits.iter().map(|c| c.oid).collect();
                    oids.sort_unstable();
                    oids.dedup();
                    oids
                });
                unique_oid(ordered, token)
            });
            if !spans.is_empty() {
                links.targets.extend(
                    spans
                        .iter()
                        .map(|&(_, _, oid)| oid)
                        .filter(|&oid| seen.insert(oid)),
                );
                links.lines.push((index, spans));
            }
        }
        let links = Arc::new(links);
        if cache.messages.len() == CACHED_MESSAGES {
            cache.messages.pop_back();
        }
        // Weak keys preserve identity without pinning old commits, messages or snapshots.
        cache
            .messages
            .push_front((source.downgrade(), Arc::clone(&links)));
        links
    }
}

/// Resolve against sorted commit IDs only, never a ref with a hex-looking name.
/// Prefix matches are contiguous between their zero-filled and f-filled bounds.
fn unique_oid(ordered: &[Oid], prefix: &[u8]) -> Option<Oid> {
    let mut low = [0; 20];
    let mut high = [u8::MAX; 20];
    for (i, &b) in prefix.iter().enumerate() {
        let digit = match b.to_ascii_lowercase() {
            b'0'..=b'9' => b - b'0',
            c @ b'a'..=b'f' => c - b'a' + 10,
            _ => return None,
        };
        let shift = if i % 2 == 0 { 4 } else { 0 };
        low[i / 2] |= digit << shift;
        high[i / 2] = (high[i / 2] & !(0xf << shift)) | (digit << shift);
    }
    let low = Oid::from_bytes(low);
    let high = Oid::from_bytes(high);
    let first = ordered.partition_point(|oid| *oid < low);
    let oid = *ordered.get(first)?;
    (oid <= high && ordered.get(first + 1).is_none_or(|next| *next > high)).then_some(oid)
}

/// Get all word-bounded 7..=40 hex commit tokens, with their byte positions.
fn commit_hash_ref_ranges(
    text: &str,
    mut resolve: impl FnMut(&[u8]) -> Option<Oid>,
) -> Vec<CommitHashSpan> {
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
                && let Some(oid) = resolve(&bytes[start..end])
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
    links: &[CommitHashSpan],
) -> impl Iterator<Item = (String, Vec<CommitHashSpan>)> {
    crate::text_wrap::display_rows(raw, width).map(move |row| {
        let start = row.start;
        let end = row.source_byte(row.text.len());
        let first = links.partition_point(|&(_, b, _)| b <= start);
        let spans = links[first..]
            .iter()
            .take_while(|&&(a, _, _)| a < end)
            .map(|&(a, b, oid)| (row.display_byte(a), row.display_byte(b), oid))
            .collect();
        (row.text, spans)
    })
}

impl AppState {
    fn details_link_source(&self) -> Option<&Arc<CommitChangesBundle>> {
        if self.active_tab != WorkspaceTab::Log
            || self.focused_pane != PaneId::LogDetailsDiff
            || self.log_diff_is_visible()
        {
            return None;
        }
        self.log.details.current_bundle(&self.diff_caches)
    }

    pub(crate) fn has_details_commit_links(&self) -> bool {
        let Some(bundle) = self.details_link_source() else {
            return false;
        };
        match bundle.details.as_slice() {
            [] => false,
            [_] => self
                .log
                .commit_links
                .details(self.repo_snapshot.as_ref(), bundle)
                .has_targets(),
            _ => true,
        }
    }

    fn details_commit_links(&self) -> Vec<Oid> {
        let Some(bundle) = self.details_link_source() else {
            return Vec::new();
        };
        match bundle.details.as_slice() {
            [] => Vec::new(),
            [_] => {
                // Parent links have the existing Go to Parent command/chooser.
                self.log
                    .commit_links
                    .details(self.repo_snapshot.as_ref(), bundle)
                    .targets
                    .clone()
            }
            commits => commits.iter().map(|d| d.oid).collect(),
        }
    }

    pub(crate) fn open_commit_links(&mut self) {
        let targets = match self.modal_stack.last() {
            Some(ModalLayer::CommitMessage { message, .. }) => self
                .log
                .commit_links
                .expanded(self.repo_snapshot.as_ref(), message)
                .targets
                .clone(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{local, make_details, oid, snapshot};

    fn prefix_oid(tail: u8) -> Oid {
        let mut bytes = [tail; 20];
        bytes[..3].copy_from_slice(&[0xde, 0xad, 0xbe]);
        bytes[3] = 0xe0 | tail;
        Oid::from_bytes(bytes)
    }

    #[test]
    fn word_wrap_expanded_tabs_preserve_link_ranges() {
        let target = oid(1);
        let raw = "中\tab\tdeadbee";
        let start = raw.find("deadbee").unwrap();
        for width in 1..=20 {
            let links = [(start, raw.len(), target)];
            let mut linked = String::new();
            for (text, spans) in wrapped_message_line(raw, width, &links) {
                for (a, b, oid) in spans {
                    assert_eq!(oid, target);
                    linked.push_str(&text[a..b]);
                }
            }
            assert_eq!(linked, "deadbee", "width {width}");
        }
    }

    #[test]
    fn commit_links_resolve_unique_shas_without_consulting_hex_named_refs() {
        use jbgit_core::CommitSummary;
        let wanted = prefix_oid(1);
        let unrelated = oid(3);
        let mut snap = snapshot();
        let mut shadow = local("deadbee", 3);
        shadow.target_oid = unrelated;
        snap.refs.extend([shadow, local("cafebad", 4)]);
        Arc::make_mut(&mut snap.commits).push(CommitSummary {
            oid: wanted,
            ..Default::default()
        });
        assert_eq!(snap.resolve_revision("deadbee"), Some(unrelated));

        let snap = Arc::new(snap);
        let text: Arc<str> = format!(
            "deadbee DEADBEE {} cafebad",
            wanted.to_string().to_uppercase()
        )
        .into();
        let cache = CommitLinksCache::default();
        let links = cache.expanded(Some(&snap), &text);
        let resolved: Vec<_> = links
            .line_spans(0)
            .iter()
            .map(|&(start, end, oid)| (&text[start..end], oid))
            .collect();
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0], ("deadbee", wanted));
        assert_eq!(resolved[1], ("DEADBEE", wanted));
        assert_eq!(resolved[2].1, wanted);
        assert_eq!(links.targets, vec![wanted]);

        // Same text, new immutable snapshot: the seven-digit prefix is now
        // ambiguous, while the full hash still identifies the same commit.
        let mut next = (*snap).clone();
        Arc::make_mut(&mut next.commits).push(CommitSummary {
            oid: prefix_oid(2),
            ..Default::default()
        });
        let next = Arc::new(next);
        let refreshed = cache.expanded(Some(&next), &text);
        assert!(!Arc::ptr_eq(&links, &refreshed));
        assert_eq!(refreshed.targets, vec![wanted]);
        assert_eq!(refreshed.line_spans(0).len(), 1);
        assert_eq!(refreshed.line_spans(0)[0].2, wanted);
        assert_eq!(links.line_spans(0).len(), 3);
        assert!(!cache.expanded(None, &text).has_targets());
    }

    #[test]
    fn commit_links_cache_reuses_source_identity_and_is_lazy_and_bounded() {
        let snap = Arc::new(snapshot());
        let cache = CommitLinksCache::default();
        let no_sha: Arc<str> = "a message without links".into();
        let empty = cache.expanded(Some(&snap), &no_sha);
        assert!(!empty.has_targets());
        assert!(cache.0.borrow().sorted_oids.is_none());
        assert!(Arc::ptr_eq(&empty, &cache.expanded(Some(&snap), &no_sha)));

        let details = |text: &str| {
            Arc::new(CommitChangesBundle {
                key: jbgit_core::DetailsKey::single(oid(12)),
                details: vec![make_details(oid(12), vec![oid(11)], text)],
                changes: vec![],
            })
        };
        let first = details(&oid(5).short());
        let links = cache.details(Some(&snap), &first);
        assert_eq!(links.targets, vec![oid(5)]);
        assert!(cache.0.borrow().sorted_oids.is_some());
        assert!(Arc::ptr_eq(&links, &cache.details(Some(&snap), &first)));
        assert_eq!(Arc::strong_count(&first), 1);

        let second = details(&oid(3).short());
        assert_eq!(first.key, second.key);
        assert_eq!(cache.details(Some(&snap), &second).targets, vec![oid(3)]);
        assert!(Arc::ptr_eq(&links, &cache.details(Some(&snap), &first)));

        for n in 0..CACHED_MESSAGES {
            let text: Arc<str> = format!("replacement {n}: {}", oid(2).short()).into();
            assert!(cache.expanded(Some(&snap), &text).has_targets());
            assert_eq!(Arc::strong_count(&text), 1);
        }
        assert_eq!(cache.0.borrow().messages.len(), CACHED_MESSAGES);
        assert!(!Arc::ptr_eq(&links, &cache.details(Some(&snap), &first)));
    }
}
