//! Builder that resolves locale `{placeholder}`s to the keys currently bound in
//! the active keymap, so footer / dialog hints never hardcode shortcut letters.

use crate::config::{KeymapConfig, KeymapScope};
use crate::i18n::I18n;

use super::KeyAction;

/// Collects `{placeholder}` → key-string pairs for one locale hint template.
///
/// Every key placeholder shows the primary (first, highest-priority) binding of
/// its action, falling back to `—` when the action is unbound.
pub struct HintArgs<'a> {
    keymap: &'a KeymapConfig,
    scopes: &'a [KeymapScope],
    args: Vec<(&'static str, String)>,
}

impl<'a> HintArgs<'a> {
    /// Starts a hint whose key placeholders resolve in `scopes` (highest priority first).
    pub fn new(keymap: &'a KeymapConfig, scopes: &'a [KeymapScope]) -> Self {
        Self {
            keymap,
            scopes,
            args: Vec::new(),
        }
    }

    /// `{name}` → primary key bound to `action`.
    pub fn key(self, name: &'static str, action: KeyAction) -> Self {
        let scopes = self.scopes;
        self.key_in(name, scopes, action)
    }

    /// `{name}` → primary key bound to `action`, resolved in `scopes` instead of the
    /// hint's default scopes.
    pub fn key_in(mut self, name: &'static str, scopes: &[KeymapScope], action: KeyAction) -> Self {
        let value = self.keymap.hint_key(scopes, &action);
        self.args.push((name, value));
        self
    }

    /// `{name}` → distinct primary keys of `actions`, joined by `/`.
    pub fn keys(mut self, name: &'static str, actions: &[KeyAction]) -> Self {
        let value = self.keymap.hint_keys_joined(self.scopes, actions, "/");
        self.args.push((name, value));
        self
    }

    /// `{name}` → a plain (non-key) value such as a count or a name.
    pub fn value(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.args.push((name, value.into()));
        self
    }

    /// Formats the locale template `key` with the collected placeholders.
    pub fn format(&self, i18n: &I18n, key: &str) -> String {
        i18n.t_fmt(key, &self.as_pairs())
    }

    /// Borrowed `(name, value)` pairs, ready for a `t_fmt`-style formatter.
    pub fn as_pairs(&self) -> Vec<(&str, &str)> {
        self.args
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect()
    }
}
