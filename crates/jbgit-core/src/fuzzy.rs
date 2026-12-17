use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Reuse the parsed pattern and scratch space across one list of candidates.
pub struct FuzzyQuery {
    pattern: Pattern,
    matcher: Matcher,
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
        Self {
            pattern: Pattern::parse(query.trim(), CaseMatching::Smart, Normalization::Smart),
            matcher: Matcher::new(config),
            buf: Vec::new(),
        }
    }

    pub fn matches(&mut self, candidate: &str) -> bool {
        self.pattern
            .score(Utf32Str::new(candidate, &mut self.buf), &mut self.matcher)
            .is_some()
    }

    pub fn indices(&mut self, candidate: &str) -> Option<(u32, Vec<u32>)> {
        let mut indices = Vec::new();
        let score = self.pattern.indices(
            Utf32Str::new(candidate, &mut self.buf),
            &mut self.matcher,
            &mut indices,
        )?;
        indices.sort_unstable();
        indices.dedup();
        Some((score, indices))
    }
}
