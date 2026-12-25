//! In-memory BM25 lexical search index for PKB (v2).
//!
//! Provides Okapi BM25 ranking over document titles, IDs, tags, headings, and body chunks.
//! Includes Unicode NFKD folding, lowercasing, English stopword filtering, Porter stemming,
//! chunk-level indexing, pre-pool gate predicate, and legacy tokenizer fallback behind `rank_v1`.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// BM25 hyper-parameters.
const BM25_K1: f32 = 1.2;
const BM25_B: f32 = 0.75;

/// Field weights for multi-field scoring.
pub const WEIGHT_ID: f32 = 5.0;
pub const WEIGHT_TITLE: f32 = 3.0;
pub const WEIGHT_ALIASES: f32 = 3.0;
pub const WEIGHT_TAGS: f32 = 2.0;
pub const WEIGHT_HEADING: f32 = 2.0;
pub const WEIGHT_INBOUND_ANCHOR: f32 = 1.5;
pub const WEIGHT_BODY: f32 = 1.0;
pub const WEIGHT_ID_TOKENS: f32 = 1.0;

/// Multiplicative boost weight for positional phrase/proximity matching in BM25 v2.
const PHRASE_PROXIMITY_WEIGHT: f32 = 0.50;

/// Standard English stopword list for lexical retrieval.
static ENGLISH_STOPWORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let words = [
        "a",
        "about",
        "above",
        "after",
        "again",
        "against",
        "all",
        "am",
        "an",
        "and",
        "any",
        "are",
        "aren't",
        "arent",
        "as",
        "at",
        "be",
        "because",
        "been",
        "before",
        "being",
        "below",
        "between",
        "both",
        "but",
        "by",
        "can't",
        "cant",
        "cannot",
        "could",
        "couldn't",
        "couldnt",
        "did",
        "didn't",
        "didnt",
        "do",
        "does",
        "doesn't",
        "doesnt",
        "doing",
        "don't",
        "dont",
        "down",
        "during",
        "each",
        "few",
        "for",
        "from",
        "further",
        "had",
        "hadn't",
        "hadnt",
        "has",
        "hasn't",
        "hasnt",
        "have",
        "haven't",
        "havent",
        "having",
        "he",
        "he'd",
        "he'll",
        "he's",
        "her",
        "here",
        "here's",
        "hers",
        "herself",
        "him",
        "himself",
        "his",
        "how",
        "how's",
        "i",
        "i'd",
        "i'll",
        "i'm",
        "i've",
        "if",
        "in",
        "into",
        "is",
        "isn't",
        "isnt",
        "it",
        "it's",
        "its",
        "itself",
        "let's",
        "me",
        "more",
        "most",
        "mustn't",
        "mustnt",
        "my",
        "myself",
        "no",
        "nor",
        "not",
        "of",
        "off",
        "on",
        "once",
        "only",
        "or",
        "other",
        "ought",
        "our",
        "ours",
        "ourselves",
        "out",
        "over",
        "own",
        "same",
        "shan't",
        "shant",
        "she",
        "she'd",
        "she'll",
        "she's",
        "should",
        "shouldn't",
        "shouldnt",
        "so",
        "some",
        "such",
        "than",
        "that",
        "that's",
        "the",
        "their",
        "theirs",
        "them",
        "themselves",
        "then",
        "there",
        "there's",
        "these",
        "they",
        "they'd",
        "they'll",
        "they're",
        "they've",
        "this",
        "those",
        "through",
        "to",
        "too",
        "under",
        "until",
        "up",
        "very",
        "was",
        "wasn't",
        "wasnt",
        "we",
        "we'd",
        "we'll",
        "we're",
        "we've",
        "were",
        "weren't",
        "werent",
        "what",
        "what's",
        "when",
        "when's",
        "where",
        "where's",
        "which",
        "while",
        "who",
        "who's",
        "whom",
        "why",
        "why's",
        "with",
        "won't",
        "wont",
        "would",
        "wouldn't",
        "wouldnt",
        "you",
        "you'd",
        "you'll",
        "you're",
        "you've",
        "your",
        "yours",
        "yourself",
        "yourselves",
    ];
    words.into_iter().collect()
});

/// Returns true if the token is a standard English stopword.
pub fn is_stopword(word: &str) -> bool {
    ENGLISH_STOPWORDS.contains(word)
}

/// NFKD normalization and diacritic stripping.
///
/// Decomposes Unicode characters (e.g. 'á' -> 'a' + U+0301) and removes combining diacritical marks.
pub fn nfkd_fold(text: &str) -> String {
    text.nfkd().filter(|c| !is_combining_mark(*c)).collect()
}

fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Porter stem a single word.
pub fn stem_word(word: &str) -> String {
    let stemmer = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English);
    stemmer.stem(word).to_string()
}

/// Ordered, non-stopword Porter-stemmed content tokens for positional phrase/proximity matching.
pub fn ordered_content_tokens(text: &str) -> Vec<String> {
    let folded = nfkd_fold(text).to_ascii_lowercase();
    let stemmer = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English);
    let mut out = Vec::new();
    for part in folded.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let p = part.trim_matches(|c: char| c == '_' || c == '-');
        if p.is_empty() || is_stopword(p) {
            continue;
        }
        out.push(stemmer.stem(p).to_string());
    }
    out
}

/// Compute positional phrase/proximity ratio in `[0.0, 1.0]` over ordered query content tokens.
/// Adjacent bigram matches score `1.0`; pairs within a 4-token window score `0.5`.
fn proximity_ratio(query_tokens: &[String], doc_tokens: &[String]) -> f32 {
    if query_tokens.len() < 2 || doc_tokens.len() < 2 {
        return 0.0;
    }
    let mut pos_map: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, t) in doc_tokens.iter().enumerate() {
        pos_map.entry(t.as_str()).or_default().push(i);
    }
    let total_pairs = (query_tokens.len() - 1) as f32;
    let mut score_sum = 0.0f32;
    for w in query_tokens.windows(2) {
        let (a, b) = (w[0].as_str(), w[1].as_str());
        let (Some(pa), Some(pb)) = (pos_map.get(a), pos_map.get(b)) else {
            continue;
        };
        let mut best_pair = 0.0f32;
        for &ia in pa {
            for &ib in pb {
                if ib == ia + 1 {
                    best_pair = 1.0;
                    break;
                }
                if ia.abs_diff(ib) <= 4 {
                    best_pair = best_pair.max(0.5);
                }
            }
            if best_pair >= 1.0 {
                break;
            }
        }
        score_sum += best_pair;
    }
    (score_sum / total_pairs).clamp(0.0, 1.0)
}

static WIKILINK_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\[\[([^\]\|#]+)(?:#([^\]\|]+))?(?:\|([^\]]+))?\]\]").unwrap()
});

/// Strip wikilink brackets `[[target]]`, `[[target#heading]]`, or `[[target|alias]]` from text.
/// `[[id]]` resolves to `id`.
/// `[[id|alias]]` resolves to `id alias`.
/// `[[id#heading]]` resolves to `id heading`.
/// `[[id#heading|alias]]` resolves to `id alias`.
pub fn strip_wikilink_brackets(text: &str) -> String {
    if !text.contains("[[") {
        return text.to_string();
    }
    WIKILINK_RE
        .replace_all(text, |caps: &regex::Captures| {
            let target = caps.get(1).map_or("", |m| m.as_str().trim());
            if let Some(alias) = caps.get(3) {
                let alias_str = alias.as_str().trim();
                if alias_str.is_empty() {
                    target.to_string()
                } else {
                    format!("{target} {alias_str}")
                }
            } else if let Some(heading) = caps.get(2) {
                let heading_str = heading.as_str().trim();
                if heading_str.is_empty() {
                    target.to_string()
                } else {
                    format!("{target} {heading_str}")
                }
            } else {
                target.to_string()
            }
        })
        .to_string()
}

fn rank_v1_from_env() -> bool {
    std::env::var("MEM_RANK_V1")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Default tokenizer dispatcher.
///
/// If `MEM_RANK_V1` environment variable is set to "1" or "true",
/// uses legacy v1 tokenizer. Otherwise uses v2 tokenizer.
pub fn tokenize(text: &str) -> Vec<String> {
    if rank_v1_from_env() {
        tokenize_v1(text)
    } else {
        tokenize_v2(text)
    }
}

/// Legacy v1 tokenizer that preserves exact identifiers, compound tokens, and code symbols.
pub fn tokenize_v1(text: &str) -> Vec<String> {
    let unbracketed = strip_wikilink_brackets(text);
    let mut tokens = Vec::new();
    let text_lower = unbracketed.to_lowercase();

    // Standard word splitter (splits on whitespace, quotes, parens, brackets, etc.)
    for raw in text_lower.split(|c: char| {
        c.is_whitespace()
            || c == '"'
            || c == '\''
            || c == '`'
            || c == '('
            || c == ')'
            || c == '['
            || c == ']'
            || c == '{'
            || c == '}'
            || c == '<'
            || c == '>'
            || c == ','
            || c == ';'
            || c == '!'
            || c == '?'
    }) {
        let trimmed = raw.trim_matches(|c: char| c == '.' || c == ':' || c == '*' || c == '~');
        if trimmed.is_empty() {
            continue;
        }

        // Add the whole token (e.g. "mem_xxxxxxxx", "#520", "task-parent", "aops_gpu", "1.4s")
        tokens.push(trimmed.to_string());

        // Also add without leading '#' if present (e.g. "#520" -> "520")
        if let Some(stripped) = trimmed.strip_prefix('#') {
            if !stripped.is_empty() {
                tokens.push(stripped.to_string());
            }
        }

        // Sub-token splitting on punctuation: '_', '-', '.', '/', ':', '@'
        let has_subsplit = trimmed.contains('_')
            || trimmed.contains('-')
            || trimmed.contains('.')
            || trimmed.contains('/')
            || trimmed.contains(':')
            || trimmed.contains('@');

        if has_subsplit {
            for sub in trimmed.split(|c: char| {
                c == '_' || c == '-' || c == '.' || c == '/' || c == ':' || c == '@'
            }) {
                let sub_trimmed = sub.trim();
                if !sub_trimmed.is_empty() && sub_trimmed.len() != trimmed.len() {
                    tokens.push(sub_trimmed.to_string());
                }
            }
        }
    }

    tokens
}

/// BM25 v2 tokenizer with NFKD folding, Unicode lowercasing, apostrophe preservation,
/// English stopword filtering, and Porter stemming.
pub fn tokenize_v2(text: &str) -> Vec<String> {
    let unbracketed = strip_wikilink_brackets(text);
    let folded = nfkd_fold(&unbracketed);
    let lower = folded.to_lowercase();
    let stemmer = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English);
    let mut tokens = Vec::new();

    // Word splitter on whitespace, quotes, brackets, and punctuation (excluding apostrophes)
    for raw in lower.split(|c: char| {
        c.is_whitespace()
            || c == '"'
            || c == '`'
            || c == '('
            || c == ')'
            || c == '['
            || c == ']'
            || c == '{'
            || c == '}'
            || c == '<'
            || c == '>'
            || c == ','
            || c == ';'
            || c == '!'
            || c == '?'
            || c == '*'
            || c == '~'
    }) {
        let trimmed = raw.trim_matches(|c: char| {
            c == '.' || c == ':' || c == '*' || c == '~' || c == '\'' || c == '\u{2019}'
        });
        if trimmed.is_empty() {
            continue;
        }

        // Handle internal apostrophes: clean out apostrophes without treating them as word delimiters
        // e.g., "user's" -> "users" (stems to "user"), "don't" -> "dont" (stopword), "o'connor" -> "oconnor"
        let clean_token: String = trimmed
            .chars()
            .filter(|&c| c != '\'' && c != '\u{2019}')
            .collect();
        if clean_token.is_empty() {
            continue;
        }

        add_v2_token(&clean_token, &stemmer, &mut tokens);

        if let Some(stripped) = clean_token.strip_prefix('#') {
            if !stripped.is_empty() {
                add_v2_token(stripped, &stemmer, &mut tokens);
            }
        }

        // Sub-token splitting on punctuation: '_', '-', '.', '/', ':', '@'
        let has_subsplit = clean_token.contains('_')
            || clean_token.contains('-')
            || clean_token.contains('.')
            || clean_token.contains('/')
            || clean_token.contains(':')
            || clean_token.contains('@');

        if has_subsplit {
            for sub in clean_token.split(|c: char| {
                c == '_' || c == '-' || c == '.' || c == '/' || c == ':' || c == '@'
            }) {
                let sub_trimmed = sub.trim();
                if !sub_trimmed.is_empty() && sub_trimmed.len() != clean_token.len() {
                    add_v2_token(sub_trimmed, &stemmer, &mut tokens);
                }
            }
        }
    }

    tokens
}

fn add_v2_token(token: &str, stemmer: &rust_stemmers::Stemmer, out: &mut Vec<String>) {
    if is_stopword(token) {
        return;
    }
    out.push(token.to_string());
    let stemmed = stemmer.stem(token).to_string();
    if stemmed != token && !is_stopword(&stemmed) {
        out.push(stemmed);
    }
}

/// Canonical Porter-stemmed v2 term matching [`add_v2_token`] + [`Bm25Index::search`]
/// deduplication, so every returned term is guaranteed to be a key in `q_freqs`.
fn canonical_v2_term(token: &str, stemmer: &rust_stemmers::Stemmer) -> Option<String> {
    if is_stopword(token) {
        return None;
    }
    let stemmed = stemmer.stem(token);
    if stemmed != token && !is_stopword(&stemmed) {
        Some(stemmed.into_owned())
    } else {
        Some(token.to_string())
    }
}

/// Query lexical analysis for dense-silent gating: non-double-counted coverage terms
/// and specific lexical anchors (§5.1 identifiers excluding all-stopword slash tokens,
/// `#`/`PR`/`issue` numeric references, and multi-hyphen kebab-case slugs matching a
/// candidate's document `id`). Ordinary hyphenated prose compounds are not anchors.
#[derive(Debug, Clone, Default)]
pub(crate) struct QueryLexicalPlan {
    pub(crate) coverage_terms: HashSet<String>,
    pub(crate) exact_anchor_terms: HashSet<String>,
    pub(crate) anchor_phrases: Vec<Vec<String>>,
    pub(crate) id_slug_anchors: HashSet<String>,
}

/// Build the v2 [`QueryLexicalPlan`] for `text` using the exact same token preprocessing
/// as [`tokenize_v2`].
pub(crate) fn query_lexical_plan_v2(text: &str) -> QueryLexicalPlan {
    let unbracketed = strip_wikilink_brackets(text);
    let folded = nfkd_fold(&unbracketed);
    let lower = folded.to_lowercase();
    let stemmer = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English);
    let mut plan = QueryLexicalPlan::default();
    let mut prev_clean: Option<String> = None;

    for raw in lower.split(|c: char| {
        c.is_whitespace()
            || c == '"'
            || c == '`'
            || c == '('
            || c == ')'
            || c == '['
            || c == ']'
            || c == '{'
            || c == '}'
            || c == '<'
            || c == '>'
            || c == ','
            || c == ';'
            || c == '!'
            || c == '?'
            || c == '*'
            || c == '~'
    }) {
        let trimmed = raw.trim_matches(|c: char| {
            c == '.' || c == ':' || c == '*' || c == '~' || c == '\'' || c == '\u{2019}'
        });
        if trimmed.is_empty() {
            continue;
        }
        let clean_token: String = trimmed
            .chars()
            .filter(|&c| c != '\'' && c != '\u{2019}')
            .collect();
        if clean_token.is_empty() {
            continue;
        }

        let has_subsplit = clean_token.contains('_')
            || clean_token.contains('-')
            || clean_token.contains('.')
            || clean_token.contains('/')
            || clean_token.contains(':')
            || clean_token.contains('@');

        // (a) Coverage terms: count sub-tokens of compounds or stripped `#` tokens
        // rather than double-counting both the compound and its parts.
        if has_subsplit {
            let mut added_sub = false;
            for sub in clean_token.split(|c: char| {
                c == '_' || c == '-' || c == '.' || c == '/' || c == ':' || c == '@'
            }) {
                let sub_trimmed = sub.trim();
                if !sub_trimmed.is_empty() && sub_trimmed.len() != clean_token.len() {
                    if let Some(term) = canonical_v2_term(sub_trimmed, &stemmer) {
                        plan.coverage_terms.insert(term);
                        added_sub = true;
                    }
                }
            }
            if !added_sub {
                if let Some(term) = canonical_v2_term(&clean_token, &stemmer) {
                    plan.coverage_terms.insert(term);
                }
            }
        } else if let Some(stripped) = clean_token.strip_prefix('#').filter(|s| !s.is_empty()) {
            if let Some(term) = canonical_v2_term(stripped, &stemmer) {
                plan.coverage_terms.insert(term);
            } else if let Some(term) = canonical_v2_term(&clean_token, &stemmer) {
                plan.coverage_terms.insert(term);
            }
        } else if let Some(term) = canonical_v2_term(&clean_token, &stemmer) {
            plan.coverage_terms.insert(term);
        }

        // (b) Specific lexical anchors
        let is_slash_path = clean_token.contains('/')
            && clean_token
                .split('/')
                .any(|part| !part.is_empty() && !is_stopword(part));
        let is_id_token = clean_token.contains('_')
            || is_slash_path
            || clean_token.contains('\\')
            || (clean_token.chars().any(|c| c.is_ascii_alphabetic())
                && clean_token.chars().any(|c| c.is_ascii_digit()));
        if is_id_token {
            if let Some(term) = canonical_v2_term(&clean_token, &stemmer) {
                plan.exact_anchor_terms.insert(term);
            }
        }

        let is_hash_num = clean_token.starts_with('#')
            && clean_token.len() > 1
            && clean_token[1..].chars().all(|c| c.is_ascii_digit());
        if is_hash_num {
            plan.exact_anchor_terms.insert(clean_token.clone());
            if let Some(prev) = prev_clean.as_deref() {
                if matches!(prev, "pr" | "issue" | "issues") {
                    if let Some(prev_term) = canonical_v2_term(prev, &stemmer) {
                        plan.anchor_phrases
                            .push(vec![prev_term, clean_token[1..].to_string()]);
                    }
                }
            }
        } else if clean_token.chars().all(|c| c.is_ascii_digit()) {
            if let Some(prev) = prev_clean.as_deref() {
                if matches!(prev, "pr" | "issue" | "issues") {
                    if let Some(prev_term) = canonical_v2_term(prev, &stemmer) {
                        plan.anchor_phrases
                            .push(vec![prev_term, clean_token.clone()]);
                    }
                }
            }
        }

        if !is_id_token && clean_token.matches('-').count() >= 2 {
            let distinct: HashSet<String> = clean_token
                .split('-')
                .filter(|p| !p.is_empty())
                .filter_map(|p| canonical_v2_term(p, &stemmer))
                .collect();
            if distinct.len() >= 2 {
                plan.id_slug_anchors.insert(clean_token.clone());
            }
        }

        prev_clean = Some(clean_token);
    }

    plan
}

/// Extract the deduplicated set of non-double-counted Porter-stemmed v2 coverage terms
/// from text, counting sub-tokens of compound or `#`-prefixed tokens instead of both the
/// compound and its parts.
pub fn coverage_terms_v2(text: &str) -> HashSet<String> {
    query_lexical_plan_v2(text).coverage_terms
}

/// Extract the deduplicated set of Porter-stemmed v2 content terms from text.
///
/// Mirrors the query-term deduplication used by [`Bm25Index::search`] so raw
/// surface forms are collapsed onto their Porter stem when present.
pub fn content_terms_v2(text: &str) -> HashSet<String> {
    let mut terms: HashSet<String> = tokenize_v2(text).into_iter().collect();
    let raw_with_stem: Vec<String> = terms
        .iter()
        .filter(|t| {
            let s = stem_word(t);
            s != **t && terms.contains(&s)
        })
        .cloned()
        .collect();
    for raw in raw_with_stem {
        terms.remove(&raw);
    }
    terms
}

/// A stored chunk entry in the BM25 index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bm25Chunk {
    pub id: String,
    pub chunk_id: usize,
    pub path: PathBuf,
    pub title: String,
    pub doc_type: Option<String>,
    pub status: Option<String>,
    pub tags: Vec<String>,
    pub modified: Option<String>,
    pub date: Option<String>,
    pub confidence: Option<f64>,
    pub snippet: String,
    pub chunk_text: String,
    pub heading: Option<String>,
    pub length: usize,
    /// Term frequencies: term -> weighted frequency
    pub term_freqs: HashMap<String, f32>,
    /// Ordered stemmed content tokens (title + body) for positional proximity scoring
    #[serde(default)]
    pub ordered_tokens: Vec<String>,
}

/// BM25 inverted index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bm25Index {
    /// Inverted index: term -> list of (doc_id, chunk_id, term_frequency)
    postings: HashMap<String, Vec<(String, usize, f32)>>,
    /// Chunks indexed by (doc_id, chunk_id)
    chunks: HashMap<(String, usize), Bm25Chunk>,
    /// Total document length across corpus
    total_length: usize,
    /// When true, use the legacy v1 tokenizer and scoring pipeline
    #[serde(default)]
    pub rank_v1: bool,
}

impl Default for Bm25Index {
    fn default() -> Self {
        Self::new()
    }
}

impl Bm25Index {
    pub fn new() -> Self {
        Self::new_with_rank_v1(rank_v1_from_env())
    }

    pub fn new_with_rank_v1(rank_v1: bool) -> Self {
        Self {
            postings: HashMap::new(),
            chunks: HashMap::new(),
            total_length: 0,
            rank_v1,
        }
    }

    pub fn with_rank_v1(mut self, rank_v1: bool) -> Self {
        self.rank_v1 = rank_v1;
        self
    }

    pub fn set_rank_v1(&mut self, rank_v1: bool) {
        self.rank_v1 = rank_v1;
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn clear(&mut self) {
        self.postings.clear();
        self.chunks.clear();
        self.total_length = 0;
    }

    /// Index a document chunk.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_chunk(
        &mut self,
        id: &str,
        chunk_id: usize,
        path: PathBuf,
        title: &str,
        doc_type: Option<String>,
        status: Option<String>,
        tags: Vec<String>,
        modified: Option<String>,
        date: Option<String>,
        confidence: Option<f64>,
        snippet: String,
        chunk_text: String,
        heading: Option<&str>,
        aliases: &[String],
        body_text: &str,
    ) {
        self.upsert_chunk_with_anchors(
            id,
            chunk_id,
            path,
            title,
            doc_type,
            status,
            tags,
            modified,
            date,
            confidence,
            snippet,
            chunk_text,
            heading,
            aliases,
            &[],
            body_text,
        );
    }

    /// Index a document chunk with optional inbound wikilink anchor texts.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_chunk_with_anchors(
        &mut self,
        id: &str,
        chunk_id: usize,
        path: PathBuf,
        title: &str,
        doc_type: Option<String>,
        status: Option<String>,
        tags: Vec<String>,
        modified: Option<String>,
        date: Option<String>,
        confidence: Option<f64>,
        snippet: String,
        chunk_text: String,
        heading: Option<&str>,
        aliases: &[String],
        inbound_anchors: &[String],
        body_text: &str,
    ) {
        // Remove prior chunk entry if it exists to maintain posting list integrity
        self.remove_chunk(id, chunk_id);

        let mut term_freqs: HashMap<String, f32> = HashMap::new();
        let mut doc_len = 0usize;

        let tokenizer = |text: &str| -> Vec<String> {
            if self.rank_v1 {
                tokenize_v1(text)
            } else {
                tokenize_v2(text)
            }
        };

        // 1. Exact ID token (highest weight)
        let id_clean = if self.rank_v1 {
            id.to_lowercase()
        } else {
            nfkd_fold(id).to_lowercase()
        };
        doc_len += 1;
        *term_freqs.entry(id_clean.clone()).or_insert(0.0) += WEIGHT_ID;
        // In v2, search() collapses an inflected query token onto its Porter stem.
        // Mirror WEIGHT_ID on id_clean's stem (when distinct) so single-token IDs
        // that stem (e.g. short acronyms ending in 's') retain full WEIGHT_ID.
        let id_stem = if self.rank_v1 {
            None
        } else {
            let s = stem_word(&id_clean);
            if s != id_clean && !is_stopword(&s) {
                doc_len += 1;
                *term_freqs.entry(s.clone()).or_insert(0.0) += WEIGHT_ID;
                Some(s)
            } else {
                None
            }
        };

        // 2. ID sub-tokens (at body weight in v2; WEIGHT_ID in v1)
        let id_tokens = tokenizer(id);
        let id_token_weight = if self.rank_v1 {
            WEIGHT_ID
        } else {
            WEIGHT_ID_TOKENS
        };
        for t in id_tokens {
            if t != id_clean && id_stem.as_deref() != Some(t.as_str()) {
                doc_len += 1;
                *term_freqs.entry(t).or_insert(0.0) += id_token_weight;
            }
        }

        // 3. Title tokens
        let title_tokens = tokenizer(title);
        doc_len += title_tokens.len();
        for t in title_tokens {
            *term_freqs.entry(t).or_insert(0.0) += WEIGHT_TITLE;
        }

        // 4. Aliases tokens
        for alias in aliases {
            let alias_tokens = tokenizer(alias);
            doc_len += alias_tokens.len();
            for t in alias_tokens {
                *term_freqs.entry(t).or_insert(0.0) += WEIGHT_ALIASES;
            }
        }

        // 5. Tags tokens
        for tag in &tags {
            let tag_tokens = tokenizer(tag);
            doc_len += tag_tokens.len();
            for t in tag_tokens {
                *term_freqs.entry(t).or_insert(0.0) += WEIGHT_TAGS;
            }
        }

        // 6. Heading tokens
        if let Some(h) = heading {
            let heading_tokens = tokenizer(h);
            doc_len += heading_tokens.len();
            for t in heading_tokens {
                *term_freqs.entry(t).or_insert(0.0) += WEIGHT_HEADING;
            }
        }

        // 7. Body / chunk tokens
        let body_tokens = tokenizer(body_text);
        doc_len += body_tokens.len();
        for t in body_tokens {
            *term_freqs.entry(t).or_insert(0.0) += WEIGHT_BODY;
        }

        // 8. Inbound wikilink anchor text (chunk 0 only, deduplicated per term)
        if chunk_id == 0 && !inbound_anchors.is_empty() {
            let mut anchor_seen = HashSet::new();
            for anchor in inbound_anchors {
                let anchor_tokens = tokenizer(anchor);
                for t in anchor_tokens {
                    if anchor_seen.insert(t.clone()) {
                        doc_len += 1;
                        *term_freqs.entry(t).or_insert(0.0) += WEIGHT_INBOUND_ANCHOR;
                    }
                }
            }
        }

        let mut ordered_tokens = ordered_content_tokens(title);
        ordered_tokens.extend(ordered_content_tokens(body_text));

        self.total_length += doc_len;

        // Update postings
        for (term, tf) in &term_freqs {
            self.postings
                .entry(term.clone())
                .or_default()
                .push((id.to_string(), chunk_id, *tf));
        }

        let chunk = Bm25Chunk {
            id: id.to_string(),
            chunk_id,
            path,
            title: title.to_string(),
            doc_type,
            status,
            tags,
            modified,
            date,
            confidence,
            snippet,
            chunk_text,
            heading: heading.map(String::from),
            length: doc_len.max(1),
            term_freqs,
            ordered_tokens,
        };

        self.chunks.insert((id.to_string(), chunk_id), chunk);
    }

    /// Document-level upsert: convenience wrapper that removes any prior chunks for `id`
    /// and indexes as chunk 0.
    pub fn upsert(
        &mut self,
        id: &str,
        path: PathBuf,
        title: &str,
        doc_type: Option<String>,
        status: Option<String>,
        tags: Vec<String>,
        modified: Option<String>,
        date: Option<String>,
        confidence: Option<f64>,
        snippet: String,
        chunk_text: String,
        body_text: &str,
    ) {
        self.remove(id);
        self.upsert_chunk(
            id,
            0,
            path,
            title,
            doc_type,
            status,
            tags,
            modified,
            date,
            confidence,
            snippet,
            chunk_text,
            None,
            &[],
            body_text,
        );
    }

    /// Update metadata across all chunks of a document without re-indexing text.
    pub fn update_metadata(
        &mut self,
        id: &str,
        title: &str,
        doc_type: Option<String>,
        status: Option<String>,
        tags: Vec<String>,
        modified: Option<String>,
        date: Option<String>,
        confidence: Option<f64>,
    ) {
        for ((doc_id, _), chunk) in self.chunks.iter_mut() {
            if doc_id == id {
                chunk.title = title.to_string();
                chunk.doc_type = doc_type.clone();
                chunk.status = status.clone();
                chunk.tags = tags.clone();
                chunk.modified = modified.clone();
                chunk.date = date.clone();
                chunk.confidence = confidence;
            }
        }
    }

    /// Remove all chunks for a given document ID.
    pub fn remove(&mut self, id: &str) -> bool {
        let keys_to_remove: Vec<(String, usize)> = self
            .chunks
            .keys()
            .filter(|(doc_id, _)| doc_id == id)
            .cloned()
            .collect();

        if keys_to_remove.is_empty() {
            return false;
        }

        for key in keys_to_remove {
            self.remove_chunk(&key.0, key.1);
        }
        true
    }

    /// Remove a specific chunk by document ID and chunk ID.
    pub fn remove_chunk(&mut self, id: &str, chunk_id: usize) -> bool {
        if let Some(old_chunk) = self.chunks.remove(&(id.to_string(), chunk_id)) {
            self.total_length = self.total_length.saturating_sub(old_chunk.length);
            for term in old_chunk.term_freqs.keys() {
                if let Some(list) = self.postings.get_mut(term) {
                    list.retain(|(doc_id, cid, _)| !(doc_id == id && *cid == chunk_id));
                }
            }
            true
        } else {
            false
        }
    }

    /// Compute BM25 scores for a query across all matching chunks.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        predicate: Option<&dyn Fn(&crate::vectordb::GateCandidate) -> bool>,
    ) -> Vec<crate::vectordb::SearchResult> {
        let n_chunks = self.chunks.len();
        if n_chunks == 0 {
            return Vec::new();
        }

        let clean_query = strip_wikilink_brackets(query);
        let avg_dl = (self.total_length as f32) / (n_chunks as f32);
        let query_tokens = if self.rank_v1 {
            tokenize_v1(&clean_query)
        } else {
            tokenize_v2(&clean_query)
        };
        if query_tokens.is_empty() {
            return Vec::new();
        }

        // Deduplicate query tokens while keeping counts
        let mut q_freqs: HashMap<String, usize> = HashMap::new();
        for t in query_tokens {
            *q_freqs.entry(t).or_insert(0) += 1;
        }
        if !self.rank_v1 {
            // In v2, tokenize_v2 emits both the raw token and its Porter stem when they differ.
            // Remove any raw token whose Porter stem is already present in q_freqs so inflected
            // query terms do not double-score across both the raw and stemmed postings lists.
            let raw_with_stem: Vec<String> = q_freqs
                .keys()
                .filter(|t| {
                    let s = stem_word(t);
                    s != **t && q_freqs.contains_key(&s)
                })
                .cloned()
                .collect();
            for raw in raw_with_stem {
                q_freqs.remove(&raw);
            }
        }

        let lex_plan = if self.rank_v1 {
            None
        } else {
            Some(query_lexical_plan_v2(&clean_query))
        };

        // Accumulate scores, distinct matched coverage terms, and lexical anchor hits per (doc_id, chunk_id)
        let mut scores: HashMap<(String, usize), f32> = HashMap::new();
        let mut matched_terms: HashMap<(String, usize), usize> = HashMap::new();
        let mut matched_anchors: HashMap<(String, usize), bool> = HashMap::new();

        for (term, q_count) in q_freqs {
            if let Some(postings) = self.postings.get(&term) {
                let n_t = postings.len();
                // Standard smoothed BM25 IDF: ln(1 + (N - n_t + 0.5) / (n_t + 0.5))
                let idf = ((n_chunks as f32 - n_t as f32 + 0.5) / (n_t as f32 + 0.5) + 1.0).ln();
                if idf <= 0.0 {
                    continue;
                }

                let q_multiplier = if self.rank_v1 { q_count as f32 } else { 1.0 };
                let counts_coverage = lex_plan
                    .as_ref()
                    .is_none_or(|p| p.coverage_terms.contains(&term));
                let is_anchor_term = lex_plan
                    .as_ref()
                    .is_some_and(|p| p.exact_anchor_terms.contains(&term));

                for (doc_id, chunk_id, tf) in postings {
                    if let Some(chunk) = self.chunks.get(&(doc_id.clone(), *chunk_id)) {
                        let dl = chunk.length as f32;
                        let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avg_dl));
                        let term_score = idf * ((tf * (BM25_K1 + 1.0)) / denom) * q_multiplier;
                        let key = (doc_id.clone(), *chunk_id);
                        *scores.entry(key.clone()).or_insert(0.0) += term_score;
                        if counts_coverage {
                            *matched_terms.entry(key.clone()).or_insert(0) += 1;
                        }
                        if is_anchor_term {
                            *matched_anchors.entry(key).or_insert(false) = true;
                        }
                    }
                }
            }
        }

        let ord_q = if self.rank_v1 {
            Vec::new()
        } else {
            ordered_content_tokens(&clean_query)
        };

        let mut best_by_doc: HashMap<String, crate::vectordb::SearchResult> = HashMap::new();

        let date_filter = match crate::date_filter::DateFilter::parse(since, before) {
            Ok(df) => df,
            Err(_) => return Vec::new(),
        };

        for ((doc_id, chunk_id), mut score) in scores {
            let m_terms = matched_terms
                .get(&(doc_id.clone(), chunk_id))
                .copied()
                .unwrap_or(0);
            let mut m_anchor = matched_anchors
                .get(&(doc_id.clone(), chunk_id))
                .copied()
                .unwrap_or(false);
            let chunk = match self.chunks.get(&(doc_id, chunk_id)) {
                Some(c) => c,
                None => continue,
            };

            if !m_anchor {
                m_anchor = lex_plan.as_ref().is_some_and(|p| {
                    p.id_slug_anchors
                        .iter()
                        .any(|slug| chunk.id.eq_ignore_ascii_case(slug))
                        || p.anchor_phrases.iter().any(|phrase| {
                            !phrase.is_empty()
                                && chunk
                                    .ordered_tokens
                                    .windows(phrase.len())
                                    .any(|w| w == phrase.as_slice())
                        })
                });
            }

            if !self.rank_v1 && m_terms >= 2 && ord_q.len() >= 2 {
                let ratio = proximity_ratio(&ord_q, &chunk.ordered_tokens);
                if ratio > 0.0 {
                    score *= 1.0 + PHRASE_PROXIMITY_WEIGHT * ratio;
                }
            }

            // Filter by document type
            if !crate::vectordb::matches_type_filter(chunk.doc_type.as_deref(), type_filter) {
                continue;
            }

            // Filter by modified date
            if date_filter.is_active() && !date_filter.matches(chunk.modified.as_deref()) {
                continue;
            }

            let abs_path = if chunk.path.is_absolute() {
                chunk.path.clone()
            } else {
                pkb_root.join(&chunk.path)
            };

            // Pre-pool gate predicate
            if let Some(pred) = predicate {
                let cand = crate::vectordb::GateCandidate {
                    id: &chunk.id,
                    path: &abs_path,
                    title: &chunk.title,
                    doc_type: chunk.doc_type.as_deref(),
                    status: chunk.status.as_deref(),
                    tags: &chunk.tags,
                    tier: crate::graph::derive_tier(
                        chunk.doc_type.as_deref(),
                        chunk.status.as_deref(),
                    ),
                    superseded: crate::graph::is_superseded_status(chunk.status.as_deref()),
                    date: chunk.date.as_deref(),
                    chunk_id: Some(chunk.chunk_id),
                };
                if !pred(&cand) {
                    continue;
                }
            }

            let mut candidate_result = crate::vectordb::SearchResult {
                path: abs_path,
                title: chunk.title.clone(),
                score,
                snippet: chunk.snippet.clone(),
                chunk_text: chunk.chunk_text.clone(),
                id: chunk.id.clone(),
                date: chunk.date.clone(),
                doc_type: chunk.doc_type.clone(),
                status: chunk.status.clone(),
                tags: chunk.tags.clone(),
                confidence: chunk.confidence,
                chunk_id: Some(chunk.chunk_id),
                matched_terms: m_terms,
                matched_lexical_anchor: m_anchor,
                modified: chunk.modified.clone(),
            };

            match best_by_doc.entry(chunk.id.clone()) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(candidate_result);
                }
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    let existing = e.get();
                    let best_matched_terms =
                        existing.matched_terms.max(candidate_result.matched_terms);
                    let best_matched_anchor =
                        existing.matched_lexical_anchor || candidate_result.matched_lexical_anchor;
                    let is_better = ordered_float::OrderedFloat(candidate_result.score)
                        .cmp(&ordered_float::OrderedFloat(existing.score))
                        .then_with(|| existing.chunk_id.cmp(&candidate_result.chunk_id))
                        .is_gt();
                    if is_better {
                        candidate_result.matched_terms = best_matched_terms;
                        candidate_result.matched_lexical_anchor = best_matched_anchor;
                        e.insert(candidate_result);
                    } else {
                        let entry = e.get_mut();
                        entry.matched_terms = best_matched_terms;
                        entry.matched_lexical_anchor = best_matched_anchor;
                    }
                }
            }
        }

        let mut results: Vec<crate::vectordb::SearchResult> = best_by_doc.into_values().collect();

        // Sort descending by BM25 score with deterministic tie-breaking by ID then chunk ID
        results.sort_by(|a, b| {
            ordered_float::OrderedFloat(b.score)
                .cmp(&ordered_float::OrderedFloat(a.score))
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.chunk_id.cmp(&b.chunk_id))
        });

        results.truncate(limit);
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tokenizer_preserves_identifiers_and_splits() {
        let tokens = tokenize("PR #520 fix(pkb): doc_11112222 AOPS_GPU task-parent");
        assert!(tokens.contains(&"pr".to_string()));
        assert!(tokens.contains(&"#520".to_string()) || tokens.contains(&"520".to_string()));
        assert!(tokens.contains(&"doc_11112222".to_string()));
        assert!(tokens.contains(&"doc".to_string()));
        assert!(tokens.contains(&"11112222".to_string()));
        assert!(tokens.contains(&"aops_gpu".to_string()));
        assert!(tokens.contains(&"aops".to_string()));
        assert!(tokens.contains(&"gpu".to_string()));
        assert!(tokens.contains(&"task-parent".to_string()));
    }

    #[test]
    fn test_bm25_exact_match_retrieval() {
        let mut idx = Bm25Index::new();
        idx.upsert(
            "doc_11112222",
            PathBuf::from("tasks/doc_11112222.md"),
            "PKB search: add a lexical (BM25) layer",
            Some("task".to_string()),
            Some("in_progress".to_string()),
            vec!["bm25".to_string(), "rrf".to_string()],
            Some("2026-08-31".to_string()),
            None,
            None,
            "Add a lexical (BM25) retrieval layer to PKB search".to_string(),
            "Add a lexical (BM25) retrieval layer to PKB search".to_string(),
            "Add a lexical (BM25) retrieval layer to PKB search and fuse with vector scan via RRF. PR #520.",
        );

        idx.upsert(
            "other_entry",
            PathBuf::from("notes/other.md"),
            "General architectural thoughts",
            Some("note".to_string()),
            Some("active".to_string()),
            vec!["architecture".to_string()],
            Some("2026-08-30".to_string()),
            None,
            None,
            "General note about system design".to_string(),
            "General note about system design".to_string(),
            "Nothing related to the specific query here.",
        );

        // Query by task id
        let results = idx.search("doc_11112222", 5, Path::new("/pkb"), None, None, None, None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "doc_11112222");

        // Query by PR number
        let results_pr = idx.search("PR #520", 5, Path::new("/pkb"), None, None, None, None);
        assert_eq!(results_pr.len(), 1);
        assert_eq!(results_pr[0].id, "doc_11112222");
    }

    #[test]
    fn test_bm25_type_filter() {
        let mut idx = Bm25Index::new();
        idx.upsert(
            "doc1",
            PathBuf::from("tasks/task1.md"),
            "Search optimization",
            Some("task".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "".to_string(),
            "".to_string(),
            "content",
        );
        idx.upsert(
            "doc2",
            PathBuf::from("notes/note1.md"),
            "Search optimization note",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "".to_string(),
            "".to_string(),
            "content",
        );

        let tasks = idx.search(
            "optimization",
            5,
            Path::new("/pkb"),
            None,
            None,
            Some("task"),
            None,
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "doc1");

        let notes = idx.search(
            "optimization",
            5,
            Path::new("/pkb"),
            None,
            None,
            Some("!task"),
            None,
        );
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].id, "doc2");
    }

    #[test]
    fn test_strip_wikilink_brackets() {
        assert_eq!(strip_wikilink_brackets("[[doc_33334444]]"), "doc_33334444");
        assert_eq!(
            strip_wikilink_brackets("[[doc_33334444|My Title]]"),
            "doc_33334444 My Title"
        );
        assert_eq!(
            strip_wikilink_brackets("[[doc_33334444#section]]"),
            "doc_33334444 section"
        );
        assert_eq!(
            strip_wikilink_brackets("[[doc_33334444#section|My Title]]"),
            "doc_33334444 My Title"
        );
        assert_eq!(
            strip_wikilink_brackets("See [[doc_33334444]] and [[item_55556666]] for details"),
            "See doc_33334444 and item_55556666 for details"
        );
        assert_eq!(
            strip_wikilink_brackets("plain text without brackets"),
            "plain text without brackets"
        );
    }

    #[test]
    fn test_tokenizer_strips_wikilink_brackets() {
        let tokens_v2 = tokenize_v2("[[doc_33334444]]");
        assert_eq!(tokens_v2[0], "doc_33334444");
        assert!(tokens_v2.contains(&"doc".to_string()));
        assert!(tokens_v2.contains(&"33334444".to_string()));
        assert!(!tokens_v2.iter().any(|t| t.contains('[') || t.contains(']')));

        let tokens_v1 = tokenize_v1("[[doc_33334444]]");
        assert_eq!(tokens_v1[0], "doc_33334444");
        assert!(!tokens_v1.iter().any(|t| t.contains('[') || t.contains(']')));
    }

    #[test]
    fn test_bm25_wikilink_bracketed_query_ranks_target_first() {
        let mut idx = Bm25Index::new();
        // Target document doc_33334444
        idx.upsert(
            "doc_33334444",
            PathBuf::from("docs/doc_33334444.md"),
            "System Architecture Guide",
            Some("doc".to_string()),
            Some("active".to_string()),
            vec!["architecture".to_string()],
            None,
            None,
            None,
            "Architecture principles".to_string(),
            "Architecture principles".to_string(),
            "Core principles and standards for system design.",
        );

        // Competitor document mentioning academicops and tools multiple times
        idx.upsert(
            "academicops_guide",
            PathBuf::from("docs/academicops_guide.md"),
            "academicops operations overview",
            Some("doc".to_string()),
            Some("active".to_string()),
            vec!["academicops".to_string()],
            None,
            None,
            None,
            "academicops operations".to_string(),
            "academicops operations".to_string(),
            "academicops academicops academicops tools and workflows for research teams.",
        );

        let results = idx.search(
            "[[doc_33334444]]",
            5,
            Path::new("/pkb"),
            None,
            None,
            None,
            None,
        );
        assert!(!results.is_empty());
        assert_eq!(
            results[0].id, "doc_33334444",
            "Bracketed ID query [[doc_33334444]] must rank target document #1"
        );
        assert!(
            results[0].score > 0.0 && results[0].score < 100.0,
            "BM25 must return pure Okapi BM25 scores without +1000 inflation; got {}",
            results[0].score
        );
        assert!(results[0].matched_terms >= 1);
    }

    #[test]
    fn test_bm25_pure_scoring_and_matched_terms() {
        let mut idx = Bm25Index::new();
        // Task whose title does NOT repeat the ID slug
        idx.upsert(
            "item_55556666",
            PathBuf::from("tasks/item_55556666.md"),
            "Framework basics: Ida follow-ups, follow-through and the three fixes",
            Some("task".to_string()),
            Some("ready".to_string()),
            vec!["framework".to_string()],
            None,
            None,
            None,
            "Task snippet".to_string(),
            "Task chunk text".to_string(),
            "Detailed instructions on Ida follow-ups and three core fixes.",
        );

        // Competitor document that mentions item_55556666 repeatedly in its body
        idx.upsert(
            "backlog_index",
            PathBuf::from("indexes/backlog.md"),
            "Backlog task tracking",
            Some("index".to_string()),
            Some("active".to_string()),
            vec!["index".to_string()],
            None,
            None,
            None,
            "Task list".to_string(),
            "Task list".to_string(),
            "Referenced tasks: item_55556666, item_55556666, item_55556666 in sprint review.",
        );

        let results = idx.search(
            "item_55556666",
            5,
            Path::new("/pkb"),
            None,
            None,
            None,
            None,
        );
        assert_eq!(results.len(), 2);
        for r in &results {
            assert!(
                r.score > 0.0 && r.score < 100.0,
                "Pure BM25 must not add +1000 inflation; got {} for {}",
                r.score,
                r.id
            );
            assert!(r.matched_terms >= 1, "matched_terms must be populated");
        }
    }

    #[test]
    fn test_short_acronyms_and_alphanumeric_case_variants() {
        for tok in ["lfs", "LFS", "2026J", "2026j", "2026N", "2026n"] {
            let tokens = tokenize_v2(tok);
            assert!(
                tokens.contains(&tok.to_lowercase()),
                "tokenize_v2({tok:?}) must preserve lowercased raw token; got {tokens:?}"
            );
            let terms = content_terms_v2(tok);
            assert!(
                !terms.is_empty(),
                "content_terms_v2({tok:?}) must not drop token as stopword"
            );
        }

        let mut idx = Bm25Index::new();
        let root = Path::new("/pkb");

        idx.upsert_chunk(
            "doc_lfs",
            0,
            PathBuf::from("notes/lfs.md"),
            "Large File Storage Guide",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Git LFS details".to_string(),
            "Git LFS details".to_string(),
            Some("LFS Configuration"),
            &["lfs".to_string()],
            "Configure git LFS tracking for binary assets.",
        );
        idx.upsert_chunk(
            "doc_2026j",
            0,
            PathBuf::from("notes/2026j.md"),
            "Cohort 2026J Plan",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Cohort 2026J".to_string(),
            "Cohort 2026J".to_string(),
            Some("Schedule 2026J"),
            &["2026j".to_string()],
            "Milestones for 2026J release.",
        );
        idx.upsert_chunk(
            "doc_2026n",
            0,
            PathBuf::from("notes/2026n.md"),
            "Cohort 2026N Overview",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Cohort 2026N".to_string(),
            "Cohort 2026N".to_string(),
            Some("Schedule 2026N"),
            &["2026n".to_string()],
            "Notes for 2026N intake.",
        );

        for (query, expected_id) in [
            ("lfs", "doc_lfs"),
            ("LFS", "doc_lfs"),
            ("2026J", "doc_2026j"),
            ("2026j", "doc_2026j"),
            ("2026N", "doc_2026n"),
            ("2026n", "doc_2026n"),
        ] {
            let hits = idx.search(query, 5, root, None, None, None, None);
            assert!(
                !hits.is_empty() && hits[0].id == expected_id,
                "Query {query:?} must match {expected_id} #1; got {hits:?}"
            );
        }
    }

    #[test]
    fn test_bm25_inbound_anchor_text_boosts_target() {
        let mut idx = Bm25Index::new();
        let root = Path::new("/pkb");

        idx.upsert_chunk_with_anchors(
            "target_doc",
            0,
            PathBuf::from("notes/target.md"),
            "Storage Architecture",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Architecture overview.".to_string(),
            "Architecture overview.".to_string(),
            None,
            &[],
            &["object store replication guide".to_string()],
            "Architecture overview for durable blobs.",
        );
        idx.upsert_chunk_with_anchors(
            "distractor",
            0,
            PathBuf::from("notes/other.md"),
            "Unrelated Note",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Mentioned replication once.".to_string(),
            "Mentioned replication once.".to_string(),
            None,
            &[],
            &[],
            "Mentioned replication once in passing.",
        );

        let hits = idx.search(
            "object store replication guide",
            5,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(
            !hits.is_empty() && hits[0].id == "target_doc",
            "Inbound wikilink anchor text must rank target_doc #1; got {hits:?}"
        );
    }

    #[test]
    fn test_bm25_positional_phrase_proximity_prefers_adjacent_names() {
        let mut idx = Bm25Index::new();
        let root = Path::new("/pkb");

        idx.upsert_chunk(
            "doc_scattered",
            0,
            PathBuf::from("notes/scattered.md"),
            "Supervision Notes",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Scattered words".to_string(),
            "Scattered words".to_string(),
            None,
            &[],
            "Ada attended a seminar. Several paragraphs later, after many unrelated topics about budgets and schedules, Lovelace sent an email.",
        );
        idx.upsert_chunk(
            "doc_adjacent",
            0,
            PathBuf::from("notes/adjacent.md"),
            "Supervision Notes",
            Some("note".to_string()),
            None,
            vec![],
            None,
            None,
            None,
            "Adjacent name".to_string(),
            "Adjacent name".to_string(),
            None,
            &[],
            "Ada Lovelace submitted a research proposal.",
        );

        let hits = idx.search("Ada Lovelace", 5, root, None, None, None, None);
        assert!(
            hits.len() == 2 && hits[0].id == "doc_adjacent" && hits[0].score > hits[1].score,
            "Positional phrase proximity must rank adjacent 'Ada Lovelace' above scattered terms; got {hits:?}"
        );
    }

    #[test]
    fn test_coverage_terms_v2_no_double_counting() {
        let cross = coverage_terms_v2("cross-encoder");
        assert_eq!(cross.len(), 2, "cross-encoder coverage: {cross:?}");
        assert!(cross.contains("cross"));
        assert!(cross.contains("encod"));

        let pr = coverage_terms_v2("PR #520");
        assert_eq!(pr.len(), 2, "PR #520 coverage: {pr:?}");
        assert!(pr.contains("pr"));
        assert!(pr.contains("520"));

        let env = coverage_terms_v2("AOPS_MODEL_PATH");
        assert_eq!(env.len(), 3, "AOPS_MODEL_PATH coverage: {env:?}");
        assert!(env.contains(&stem_word("aops")), "env coverage: {env:?}");
        assert!(env.contains("model"), "env coverage: {env:?}");
        assert!(env.contains("path"), "env coverage: {env:?}");

        let tcp = coverage_terms_v2("Explain the TCP three-way handshake");
        assert_eq!(tcp.len(), 5, "TCP query coverage: {tcp:?}");
    }

    #[test]
    fn test_lexical_anchor_matching_and_false_positive_exclusion() {
        let mut idx = Bm25Index::new_with_rank_v1(false);
        let root = Path::new("/pkb");

        let seed = |idx: &mut Bm25Index, id: &str, title: &str, body: &str| {
            idx.upsert(
                id,
                PathBuf::from(format!("notes/{id}.md")),
                title,
                Some("knowledge".to_string()),
                Some("active".to_string()),
                vec![],
                None,
                None,
                None,
                body.to_string(),
                body.to_string(),
                body,
            );
        };

        seed(
            &mut idx,
            "doc_hyphen",
            "Cross-encoder Setup",
            "Configure cross-encoder reranking locally.",
        );
        seed(
            &mut idx,
            "doc_unhyphen",
            "Reranker Notes",
            "The cross encoder scores candidate pairs locally.",
        );
        seed(
            &mut idx,
            "doc_cross_only",
            "Cross Team",
            "Cross team coordination checklist.",
        );
        seed(
            &mut idx,
            "doc_env_pr",
            "Search Config",
            "Set AOPS_MODEL_PATH in src/ranking.rs after reverting PR #520 in staging.",
        );
        seed(
            &mut idx,
            "doc_model_only",
            "Model Note",
            "Model weights are cached on disk.",
        );
        seed(
            &mut idx,
            "doc_tcp_way",
            "Device Playbook",
            "Controllers connect over TCP on the way up.",
        );
        seed(
            &mut idx,
            "doc_pr_unprefixed",
            "Revert Summary",
            "We reverted PR 520 after benchmark regression.",
        );
        seed(
            &mut idx,
            "doc_filler_hyphen",
            "Checklist",
            "Follow-up notes using a step-by-step template.",
        );
        seed(
            &mut idx,
            "doc_three_way_hyphen",
            "Three-Way Funding Split",
            "The lab uses a three-way split across compute, storage, and travel grants.",
        );
        seed(
            &mut idx,
            "doc_three_way_unhyphen",
            "Department Funding Split",
            "The lab uses a three way funding split across departments.",
        );
        seed(
            &mut idx,
            "doc_and_or",
            "Submission Policy",
            "Attach notes and/or checklists before closing milestones.",
        );
        seed(
            &mut idx,
            "old-review-task",
            "Audit Legacy Checklist",
            "Completed legacy checklist audit.",
        );
        seed(
            &mut idx,
            "doc_prose_slug",
            "Mention Notes",
            "Compare old-review-task and state-of-the-art designs.",
        );

        // Bare "cross-encoder": both hyphenated and unhyphenated match 2/2 with no anchor;
        // "cross"-only gets 1 term and no anchor.
        let cross_hits = idx.search("cross-encoder", 10, root, None, None, None, None);
        fn find_hit<'a>(
            hits: &'a [crate::vectordb::SearchResult],
            id: &str,
        ) -> &'a crate::vectordb::SearchResult {
            hits.iter()
                .find(|h| h.id == id)
                .unwrap_or_else(|| panic!("missing {id} in {hits:?}"))
        }
        let h_hy = find_hit(&cross_hits, "doc_hyphen");
        assert_eq!(h_hy.matched_terms, 2);
        assert!(!h_hy.matched_lexical_anchor);
        let h_un = find_hit(&cross_hits, "doc_unhyphen");
        assert_eq!(h_un.matched_terms, 2);
        assert!(!h_un.matched_lexical_anchor);
        let h_co = find_hit(&cross_hits, "doc_cross_only");
        assert_eq!(h_co.matched_terms, 1);
        assert!(!h_co.matched_lexical_anchor);

        // Wrapped-in-prose queries set anchor on matching records, false on partial overlaps.
        let env_hits = idx.search(
            "Where is AOPS_MODEL_PATH set in staging deployment?",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(find_hit(&env_hits, "doc_env_pr").matched_lexical_anchor);
        assert!(!find_hit(&env_hits, "doc_model_only").matched_lexical_anchor);

        let pr_hash_hits = idx.search(
            "Why did we revert PR #520 last week?",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(find_hit(&pr_hash_hits, "doc_env_pr").matched_lexical_anchor);
        assert!(find_hit(&pr_hash_hits, "doc_pr_unprefixed").matched_lexical_anchor);

        let pr_plain_hits = idx.search(
            "Why did we revert PR 520 last week?",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(find_hit(&pr_plain_hits, "doc_env_pr").matched_lexical_anchor);
        assert!(find_hit(&pr_plain_hits, "doc_pr_unprefixed").matched_lexical_anchor);

        let slash_hits = idx.search(
            "Check src/ranking.rs for the floor constant",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(find_hit(&slash_hits, "doc_env_pr").matched_lexical_anchor);

        let cross_wrapped = idx.search(
            "Where is cross-encoder configured in staging?",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(!find_hit(&cross_wrapped, "doc_hyphen").matched_lexical_anchor);
        assert!(!find_hit(&cross_wrapped, "doc_unhyphen").matched_lexical_anchor);
        assert!(!find_hit(&cross_wrapped, "doc_cross_only").matched_lexical_anchor);

        // Plain acronym TCP + "way" and hyphenated/unhyphenated "three-way" do not trigger anchors.
        let tcp_hits = idx.search(
            "Explain the TCP three-way handshake",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(!find_hit(&tcp_hits, "doc_tcp_way").matched_lexical_anchor);
        assert!(!find_hit(&tcp_hits, "doc_three_way_hyphen").matched_lexical_anchor);
        assert!(!find_hit(&tcp_hits, "doc_three_way_unhyphen").matched_lexical_anchor);

        // All-stopword slash token ("and/or") does not trigger an anchor.
        let and_or_hits = idx.search(
            "Give me a chocolate cake recipe and/or frosting",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(!find_hit(&and_or_hits, "doc_and_or").matched_lexical_anchor);

        // Multi-hyphen kebab-case slug matches only its own document id, never prose mentions.
        let slug_hits = idx.search(
            "Check old-review-task for legacy checklist history",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(find_hit(&slug_hits, "old-review-task").matched_lexical_anchor);
        assert!(!find_hit(&slug_hits, "doc_prose_slug").matched_lexical_anchor);

        let sota_hits = idx.search(
            "Suggest a state-of-the-art yoga routine",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        assert!(!find_hit(&sota_hits, "doc_prose_slug").matched_lexical_anchor);

        // Plain hyphenated compounds, stopword/repeated multi-hyphen fillers, and all-stopword slash tokens produce no anchors.
        for non_anchor in [
            "follow-up",
            "step-by-step",
            "end-to-end",
            "up-to-date",
            "three-way",
            "long-term",
            "real-time",
            "well-known",
            "cross-encoder",
            "and/or",
        ] {
            let plan = query_lexical_plan_v2(non_anchor);
            assert!(
                plan.exact_anchor_terms.is_empty()
                    && plan.anchor_phrases.is_empty()
                    && plan.id_slug_anchors.is_empty(),
                "{non_anchor} must not produce lexical anchors: {plan:?}"
            );
        }
    }

    #[test]
    fn test_multi_chunk_preserves_best_single_chunk_coverage_and_anchor() {
        let mut idx = Bm25Index::new_with_rank_v1(false);
        let root = Path::new("/tmp/pkb");

        // Seed several filler docs containing "v2" (and not "meridian") so IDF("meridian")
        // exceeds IDF("v2") enough for Chunk 0's short meridian-heavy overview to win raw BM25.
        for i in 0..8 {
            idx.upsert_chunk(
                &format!("v2-filler-{i}"),
                0,
                PathBuf::from(format!("knowledge/v2-filler-{i}.md")),
                &format!("Release Notes {i}"),
                Some("knowledge".to_string()),
                Some("ready".to_string()),
                vec![],
                None,
                None,
                None,
                "v2 snippet".to_string(),
                "Notes on v2 release checklists.".to_string(),
                None,
                &[],
                "Notes on v2 release checklists.",
            );
        }
        // Chunk 0 wins raw BM25 via inbound anchors and repeated "meridian" (m=1, anchor=false).
        idx.upsert_chunk_with_anchors(
            "meridian-guide",
            0,
            PathBuf::from("knowledge/meridian-guide.md"),
            "Meridian",
            Some("knowledge".to_string()),
            Some("ready".to_string()),
            vec![],
            None,
            None,
            None,
            "Overview snippet".to_string(),
            "Meridian overview of meridian workflows and meridian design.".to_string(),
            None,
            &[],
            &["meridian".to_string(), "meridian guide".to_string()],
            "Meridian overview of meridian workflows and meridian design.",
        );
        // Chunk 1 has lower raw BM25 than chunk 0 (no inbound anchors, longer body), but matches
        // both "meridian" and the lexical anchor "v2" (m=2, anchor=true).
        let long_bg = "unrelated background coordination notes ".repeat(80);
        let c1_body = format!(
            "The meridian architecture removes manual steering. Later notes mention v2. {long_bg}"
        );
        idx.upsert_chunk_with_anchors(
            "meridian-guide",
            1,
            PathBuf::from("knowledge/meridian-guide.md"),
            "Meridian",
            Some("knowledge".to_string()),
            Some("ready".to_string()),
            vec![],
            None,
            None,
            None,
            "Version two snippet".to_string(),
            c1_body.clone(),
            None,
            &[],
            &[],
            &c1_body,
        );

        let hits = idx.search(
            "meridian v2",
            10,
            root,
            None,
            None,
            None,
            None,
        );
        let hit = hits
            .iter()
            .find(|h| h.id == "meridian-guide")
            .expect("meridian-guide hit");
        assert_eq!(hit.chunk_id, Some(0), "chunk 0 should still win raw BM25 score");
        assert_eq!(
            hit.matched_terms, 2,
            "winning chunk must preserve highest single-chunk matched_terms"
        );
        assert!(
            hit.matched_lexical_anchor,
            "winning chunk must preserve matched_lexical_anchor from sibling chunk"
        );

        // Disjoint single-term matches across sibling chunks must NOT union across chunks.
        idx.upsert_chunk(
            "scattered-doc",
            0,
            PathBuf::from("knowledge/scattered-doc.md"),
            "Scattered Doc",
            Some("knowledge".to_string()),
            Some("ready".to_string()),
            vec![],
            None,
            None,
            None,
            "Alpha snippet".to_string(),
            "Only alpha appears here.".to_string(),
            None,
            &[],
            "Only alpha appears here.",
        );
        idx.upsert_chunk(
            "scattered-doc",
            1,
            PathBuf::from("knowledge/scattered-doc.md"),
            "Scattered Doc",
            Some("knowledge".to_string()),
            Some("ready".to_string()),
            vec![],
            None,
            None,
            None,
            "Beta snippet".to_string(),
            "Only beta appears here.".to_string(),
            None,
            &[],
            "Only beta appears here.",
        );
        let scatter_hits = idx.search("alpha beta", 10, root, None, None, None, None);
        let scatter_hit = scatter_hits
            .iter()
            .find(|h| h.id == "scattered-doc")
            .expect("scattered-doc hit");
        assert_eq!(
            scatter_hit.matched_terms, 1,
            "matched_terms must stay per-chunk max (1), never unioned across chunks"
        );
        assert!(!scatter_hit.matched_lexical_anchor);
    }
}
