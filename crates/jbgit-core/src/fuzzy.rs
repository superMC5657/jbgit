use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str, chars};

// nucleo 0.3 scores each atom in u16. With the default and path configs
// the maximum is 36 for the first match and 26 for each subsequent one.
const MAX_SCORED_LEN: usize = 1 + (u16::MAX as usize - 36) / 26;

/// Precomputed metadata for an atom that exceeds `MAX_SCORED_LEN`.
struct OversizedAtom {
    ignore_case: bool,
    normalize: bool,
    word: Option<String>,
}

/// Reuse the parsed pattern and scratch space across one list of candidates.
pub struct FuzzyQuery {
    pattern: Pattern,
    matcher: Option<Matcher>,
    oversized: Vec<Option<OversizedAtom>>,
    buf: Vec<char>,
}

impl FuzzyQuery {
    pub fn new(query: &str) -> Self {
        Self::with_config(query, Config::DEFAULT)
    }

    pub fn for_paths(query: &str) -> Self {
        Self::with_config(query, Config::DEFAULT.match_paths())
    }

    fn with_config(query: &str, config: Config) -> Self {
        debug_assert!(
            !config.prefer_prefix,
            "MAX_SCORED_LEN assumes prefer_prefix is disabled"
        );
        let pattern = Pattern::parse(query.trim(), CaseMatching::Smart, Normalization::Smart);
        let needs_matcher = pattern
            .atoms
            .iter()
            .any(|atom| atom.needle_text().len() <= MAX_SCORED_LEN);
        let has_oversized = pattern
            .atoms
            .iter()
            .any(|atom| atom.needle_text().len() > MAX_SCORED_LEN);
        let oversized = if has_oversized {
            pattern
                .atoms
                .iter()
                .map(|atom| {
                    let needle = atom.needle_text();
                    (needle.len() > MAX_SCORED_LEN).then(|| OversizedAtom {
                        ignore_case: !needle.chars().any(chars::is_upper_case),
                        normalize: needle.chars().all(|c| chars::normalize(c) == c),
                        word: (atom.kind != AtomKind::Fuzzy).then(|| needle.chars().collect()),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            matcher: needs_matcher.then(|| Matcher::new(config)),
            oversized,
            pattern,
            buf: Vec::new(),
        }
    }

    pub fn matches(&mut self, candidate: &str) -> bool {
        self.score(candidate, None).is_some()
    }

    pub fn indices(&mut self, candidate: &str) -> Option<(u32, Vec<u32>)> {
        let mut indices = Vec::new();
        let score = self.indices_into(candidate, &mut indices)?;
        Some((score, indices))
    }

    pub(crate) fn indices_into(&mut self, candidate: &str, indices: &mut Vec<u32>) -> Option<u32> {
        indices.clear();
        let score = self.score(candidate, Some(indices))?;
        indices.sort_unstable();
        indices.dedup();
        Some(score)
    }

    fn score(&mut self, candidate: &str, mut indices: Option<&mut Vec<u32>>) -> Option<u32> {
        // Empty popup searches must not even convert Unicode branch names.
        if self.pattern.atoms.is_empty() {
            return Some(0);
        }
        let text = Utf32Str::new(candidate, &mut self.buf);
        let mut score = 0u32;
        for (idx, atom) in self.pattern.atoms.iter().enumerate() {
            let value = if let Some(Some(meta)) = self.oversized.get(idx) {
                let found = long_atom_matches(atom, meta, text, indices.as_deref_mut());
                if found == atom.negative {
                    return None;
                }
                // A long positive atom contributes the same capped score to
                // all matches. Other atoms can still rank the candidates.
                if atom.negative { 0 } else { u16::MAX }
            } else {
                let matcher = self
                    .matcher
                    .as_mut()
                    .expect("matcher allocated whenever a scored atom exists");
                if let Some(out) = indices.as_deref_mut() {
                    atom.indices(text, matcher, out)?
                } else {
                    atom.score(text, matcher)?
                }
            };
            score = score.saturating_add(u32::from(value));
        }
        Some(score)
    }
}

/// Match an oversized atom without invoking nucleo's scoring arithmetic.
/// Keep its parsed operators, smart case, normalization and grapheme offsets.
fn long_atom_matches(
    atom: &Atom,
    meta: &OversizedAtom,
    text: Utf32Str<'_>,
    mut indices: Option<&mut Vec<u32>>,
) -> bool {
    let needle = atom.needle_text();
    if text.len() < needle.len() {
        return false;
    }
    let folded = text.chars().map(|c| {
        let c = if meta.normalize {
            chars::normalize(c)
        } else {
            c
        };
        if meta.ignore_case {
            chars::to_lower_case(c)
        } else {
            c
        }
    });
    if atom.kind == AtomKind::Fuzzy {
        let mut chars = folded.enumerate();
        for wanted in needle.chars() {
            let Some((i, _)) = chars.find(|&(_, c)| c == wanted) else {
                return false;
            };
            if !atom.negative
                && let Some(out) = &mut indices
            {
                out.push(i as u32);
            }
        }
        return true;
    }

    let haystack: String = folded.collect();
    let word = meta
        .word
        .as_deref()
        .expect("non-fuzzy oversized atoms precompute word");
    let is_ws = |c: char| {
        if text.is_ascii() {
            c.is_ascii_whitespace()
        } else {
            c.is_whitespace()
        }
    };
    let mut span = haystack.as_str();
    if matches!(atom.kind, AtomKind::Prefix | AtomKind::Exact) && !word.starts_with(is_ws) {
        span = span.trim_start_matches(is_ws);
    }
    let leading = haystack.len() - span.len();
    if matches!(atom.kind, AtomKind::Postfix | AtomKind::Exact) && !word.ends_with(is_ws) {
        span = span.trim_end_matches(is_ws);
    }
    let start = match atom.kind {
        AtomKind::Substring => haystack.find(word),
        AtomKind::Prefix if span.starts_with(word) => Some(leading),
        AtomKind::Postfix => span.strip_suffix(word).map(str::len),
        AtomKind::Exact if span == word => Some(leading),
        _ => None,
    };
    let Some(start) = start else { return false };
    if !atom.negative
        && let Some(out) = indices
    {
        let offset = haystack[..start].chars().count();
        out.extend((offset..offset + needle.len()).map(|i| i as u32));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_path_search_skips_matcher_and_unicode_conversion() {
        let mut query = FuzzyQuery::for_paths("  ");
        let name = "修复用户界面分支".repeat(6);
        for i in 0..2000 {
            assert_eq!(query.indices(&format!("{name}-{i}")), Some((0, vec![])));
        }
        assert!(query.matcher.is_none());
        assert_eq!(query.buf.capacity(), 0);
    }

    #[test]
    fn oversized_atoms_keep_search_operators_case_and_character_indices() {
        let word = "a".repeat(3000);
        let text = format!("甲{}乙{}", "A".repeat(1500), "ä".repeat(1500));
        let mut oversized_only = FuzzyQuery::for_paths(&word);
        assert!(oversized_only.matcher.is_none());
        let (_, hits) = oversized_only.indices(&text).unwrap();
        assert_eq!(hits.len(), 3000);
        assert_eq!((hits[0], hits[1500], hits[2999]), (1, 1502, 3001));

        // Positive & negative substring, plus zero index pollution from negative atoms.
        assert!(!FuzzyQuery::new(&format!("'{word}")).matches(&text));
        let (_, sub_hits) = FuzzyQuery::new(&format!("'{word}"))
            .indices(&format!("甲{word}乙"))
            .unwrap();
        assert_eq!(sub_hits, (1..3001).collect::<Vec<_>>());
        assert!(FuzzyQuery::new(&format!("!{word}")).matches(&text));
        assert!(!FuzzyQuery::new(&format!("!{word}")).matches(&word));
        let (_, neg_mix_hits) = FuzzyQuery::new(&format!("foo !{word}"))
            .indices("foo bar")
            .unwrap();
        assert_eq!(neg_mix_hits, vec![0, 1, 2]);

        // Smart case (ASCII & non-ASCII uppercase) and Smart normalization reverse branch.
        assert!(!FuzzyQuery::new(&word.to_uppercase()).matches(&word));
        let accented = "ä".repeat(3000);
        assert!(!FuzzyQuery::new(&accented).matches(&word));
        let upper_accented = format!("Ä{}", "a".repeat(2999));
        assert!(!FuzzyQuery::new(&upper_accented).matches(&format!("ä{}", "a".repeat(2999))));
        assert!(FuzzyQuery::new(&upper_accented).matches(&upper_accented));

        // Distinguish Prefix, Postfix, and Exact operators individually.
        let unicode = "中".repeat(3000);
        let prefix_q = format!("^{unicode}");
        let postfix_q = format!("{unicode}$");
        let exact_q = format!("^{unicode}$");
        let with_tail = format!("  {unicode}x");
        let with_head = format!("x{unicode} ");
        let padded = format!("  {unicode} ");
        let wrapped = format!("x{unicode}x");

        assert_eq!(
            FuzzyQuery::new(&prefix_q).indices(&with_tail).unwrap().1,
            (2..3002).collect::<Vec<_>>()
        );
        assert!(!FuzzyQuery::new(&postfix_q).matches(&with_tail));
        assert!(!FuzzyQuery::new(&exact_q).matches(&with_tail));

        assert_eq!(
            FuzzyQuery::new(&postfix_q).indices(&with_head).unwrap().1,
            (1..3001).collect::<Vec<_>>()
        );
        assert!(!FuzzyQuery::new(&prefix_q).matches(&with_head));
        assert!(!FuzzyQuery::new(&exact_q).matches(&with_head));

        for query in [&prefix_q, &postfix_q, &exact_q] {
            let (_, hits) = FuzzyQuery::new(query).indices(&padded).unwrap();
            assert_eq!(hits, (2..3002).collect::<Vec<_>>());
            assert!(!FuzzyQuery::new(query).matches(&wrapped));
        }

        // Mixed oversized + short atoms still rank by the short atom and merge indices.
        let mut mixed = FuzzyQuery::new(&format!("{word} foo"));
        let (tight_score, tight_hits) = mixed.indices(&format!("foo {word}")).unwrap();
        let (loose_score, _) = mixed.indices(&format!("f_o_o {word}")).unwrap();
        assert!(tight_score > loose_score);
        assert_eq!(&tight_hits[..3], &[0, 1, 2]);
        assert_eq!(tight_hits.len(), 3003);
    }

    #[test]
    fn multi_word_scores_and_repeated_matches_are_independent() {
        let word = "a".repeat(2520);
        let mut matcher = FuzzyQuery::new(&format!("{word} {word}"));
        let (first_score, first_hits) = matcher.indices(&word).unwrap();
        assert!(first_score > u32::from(u16::MAX));
        assert_eq!(first_hits.len(), 2520);
        for _ in 0..3 {
            let (score, hits) = matcher.indices(&word).unwrap();
            assert_eq!(score, first_score);
            assert_eq!(hits, first_hits);
        }
    }

    #[test]
    fn long_history_query_matches_without_score_overflow() {
        for len in [2520, 2521] {
            let query = "a".repeat(len);
            let mut matcher = FuzzyQuery::new(&query);
            assert!(matcher.matches(&format!("{query}z")));
            assert!(matcher.matches(&query));
            assert!(!matcher.matches(&query[..len - 1]));
        }
    }
}
