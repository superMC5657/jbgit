use std::collections::HashMap;

use jbgit_core::Oid;

/// One `refs/heads/*` entry as seen by Update Project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalBranchRef {
    pub name: String,
    pub oid: Oid,
    /// Full upstream ref name (`refs/remotes/origin/main`), empty when untracked.
    pub upstream: String,
    /// Short upstream name (`origin/main`).
    pub upstream_short: String,
    pub is_head: bool,
}

/// Parsed `git for-each-ref` output over `refs/heads` + `refs/remotes`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BranchRefTable {
    pub heads: Vec<LocalBranchRef>,
    pub tips: HashMap<String, Oid>,
}

impl BranchRefTable {
    pub fn current(&self) -> Option<&LocalBranchRef> {
        self.heads.iter().find(|h| h.is_head)
    }

    pub fn tip(&self, full_ref: &str) -> Option<Oid> {
        self.tips.get(full_ref).copied()
    }
}

/// `--format` of [`parse_branch_refs`] (tab separated; ref names never contain tabs).
pub(crate) const BRANCH_REFS_FORMAT: &str =
    "--format=%(refname)%09%(objectname)%09%(upstream)%09%(upstream:short)%09%(HEAD)";

pub(crate) fn parse_branch_refs(lines: &[String]) -> BranchRefTable {
    let mut table = BranchRefTable::default();
    for line in lines {
        let mut parts = line.trim_end_matches('\r').split('\t');
        let (Some(full), Some(oid)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(oid) = oid.trim().parse::<Oid>() else {
            continue;
        };
        let upstream = parts.next().unwrap_or("").trim().to_string();
        let upstream_short = parts.next().unwrap_or("").trim().to_string();
        let is_head = parts.next().unwrap_or("").trim() == "*";
        table.tips.insert(full.to_string(), oid);
        if let Some(name) = full.strip_prefix("refs/heads/") {
            table.heads.push(LocalBranchRef {
                name: name.to_string(),
                oid,
                upstream,
                upstream_short,
                is_head,
            });
        }
    }
    table
}
