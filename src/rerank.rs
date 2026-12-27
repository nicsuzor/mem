//! Local Cross-Encoder Reranker for PKB Search.
//!
//! Evaluates fused candidate pairs (query, title_heading_chunk) using a local transformer
//! model to reorder top results for maximal precision.

use crate::vectordb::SearchResult;
use ort::value::TensorRef;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_RERANK_TOP_N: usize = 40;
pub const DEFAULT_QUERY_TOKEN_CAP: usize = 160;
pub const DEFAULT_CHUNK_TOKEN_CAP: usize = 352;
pub const DEFAULT_MAX_PAIR_TOKENS: usize = 512;
pub const DEFAULT_TAU_H: f32 = 0.50;
pub const DEFAULT_TAU_COS: f32 = 0.65;
pub const DEFAULT_TAU_S: f32 = 0.35;
pub const DEFAULT_RERANK_WAIT_TIMEOUT: Duration = Duration::from_millis(2500);

/// Errors produced during reranking.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RerankerError {
    #[error("reranker_unavailable")]
    Unavailable(String),
    #[error("reranker_contended: {0}")]
    Contended(String),
    #[error("inference error: {0}")]
    Inference(String),
}

/// Errors produced during threshold selection.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ThresholdError {
    #[error("empty dataset: {0}")]
    EmptyDataset(String),
    #[error("parse error: {0}")]
    ParseError(String),
}

/// Model manifest file entry describing expected model artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFileEntry {
    pub filename: &'static str,
    pub required: bool,
    pub min_bytes: u64,
}

/// Verification manifest for cross-encoder model files.
#[derive(Debug, Clone)]
pub struct ModelManifest {
    pub name: &'static str,
    pub files: &'static [ModelFileEntry],
}

pub static DEFAULT_RERANKER_MANIFEST: ModelManifest = ModelManifest {
    name: "cross-encoder-reranker",
    files: &[
        ModelFileEntry {
            filename: "model.onnx",
            required: true,
            min_bytes: 1024,
        },
        ModelFileEntry {
            filename: "tokenizer.json",
            required: true,
            min_bytes: 1024,
        },
    ],
};

/// Verify that model files meet the manifest requirements via the canonical model_manifest engine.
pub fn verify_manifest(dir: &Path, manifest: &ModelManifest) -> Result<(), RerankerError> {
    for entry in manifest.files {
        let file_path = dir.join(entry.filename);
        crate::model_manifest::verify_file_integrity(
            &file_path,
            entry.filename,
            entry.required,
            Some(entry.min_bytes),
            None,
            None,
        )
        .map_err(|e| RerankerError::Unavailable(format!("manifest verification failed: {e}")))?;
    }
    Ok(())
}

/// Reranker configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct RerankerConfig {
    pub model_path: Option<PathBuf>,
    pub tokenizer_path: Option<PathBuf>,
    pub top_n_candidates: usize,
    pub query_token_cap: usize,
    pub chunk_token_cap: usize,
    pub enabled: bool,
    pub tau_h: f32,
    pub tau_cos: f32,
    pub tau_s: f32,
}

impl Default for RerankerConfig {
    fn default() -> Self {
        let base_dir = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from(".cache"))
            .join("aops/models/reranker");

        let model_path = std::env::var("AOPS_RERANKER_MODEL")
            .map(PathBuf::from)
            .ok()
            .or_else(|| {
                let p = base_dir.join("model.onnx");
                if p.exists() {
                    Some(p)
                } else {
                    None
                }
            });

        let tokenizer_path = std::env::var("AOPS_RERANKER_TOKENIZER")
            .map(PathBuf::from)
            .ok()
            .or_else(|| {
                let p = base_dir.join("tokenizer.json");
                if p.exists() {
                    Some(p)
                } else {
                    None
                }
            });

        let explicit_mode = std::env::var("AOPS_RERANKER").ok();

        let enabled = match explicit_mode.as_deref() {
            Some("off") | Some("false") | Some("0") => false,
            Some("on") | Some("true") | Some("1") => true,
            Some(_) => true,
            None => model_path.is_some() || std::env::var("AOPS_RERANKER_MODEL").is_ok(),
        };

        let top_n_candidates = std::env::var("AOPS_RERANKER_TOP_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_RERANK_TOP_N);

        let query_token_cap = std::env::var("AOPS_RERANKER_QUERY_TOKEN_CAP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_QUERY_TOKEN_CAP);

        let chunk_token_cap = std::env::var("AOPS_RERANKER_CHUNK_TOKEN_CAP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_CHUNK_TOKEN_CAP);

        let tau_h = std::env::var("AOPS_RERANKER_TAU_H")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_TAU_H);

        let tau_cos = std::env::var("AOPS_RERANKER_TAU_COS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_TAU_COS);

        let tau_s = std::env::var("AOPS_RERANKER_TAU_S")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_TAU_S);

        Self {
            model_path,
            tokenizer_path,
            top_n_candidates,
            query_token_cap,
            chunk_token_cap,
            enabled,
            tau_h,
            tau_cos,
            tau_s,
        }
    }
}

/// Sigmoid function mapping finite logits to (0, 1).
#[inline]
pub fn sigmoid(logit: f32) -> f32 {
    if logit < -80.0 {
        return 0.0000001;
    }
    if logit > 80.0 {
        return 0.9999999;
    }
    1.0 / (1.0 + (-logit).exp())
}

/// Formats candidate document as `title · heading · chunk` without redundant title duplication.
pub fn build_title_heading_chunk(title: &str, chunk: &str) -> String {
    let t = title.trim();
    let c = chunk.trim();
    if t.is_empty() {
        c.to_string()
    } else if c.is_empty() {
        t.to_string()
    } else if c.starts_with(t) {
        c.to_string()
    } else {
        format!("{t} · {c}")
    }
}

/// Truncate text to a maximum number of tokens using the given tokenizer.
pub fn truncate_to_tokens(
    tokenizer: &tokenizers::Tokenizer,
    text: &str,
    max_tokens: usize,
) -> String {
    if max_tokens == 0 {
        return String::new();
    }
    if let Ok(encoding) = tokenizer.encode(text, false) {
        let ids = encoding.get_ids();
        if ids.len() > max_tokens {
            if let Ok(decoded) = tokenizer.decode(&ids[..max_tokens], false) {
                return decoded;
            }
        }
    }
    text.to_string()
}

/// Load status of the reranker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RerankerLoadStatus {
    Off,
    Loaded,
    Failed(String),
}

struct WaiterGuard<'a>(&'a AtomicUsize);

impl<'a> WaiterGuard<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct HoldGuard<'a> {
    id: u64,
    started: Instant,
    active_holds: &'a Mutex<HashMap<u64, Instant>>,
    max_hold_ms: &'a AtomicU64,
}

impl<'a> HoldGuard<'a> {
    fn new(
        active_holds: &'a Mutex<HashMap<u64, Instant>>,
        max_hold_ms: &'a AtomicU64,
        next_id: &'a AtomicU64,
    ) -> Self {
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        active_holds.lock().insert(id, started);
        Self {
            id,
            started,
            active_holds,
            max_hold_ms,
        }
    }
}

impl Drop for HoldGuard<'_> {
    fn drop(&mut self) {
        self.active_holds.lock().remove(&self.id);
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        self.max_hold_ms.fetch_max(elapsed_ms, Ordering::Relaxed);
    }
}

fn default_wait_timeout() -> Duration {
    std::env::var("AOPS_RERANKER_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_RERANK_WAIT_TIMEOUT)
}

fn reranker_intra_threads() -> usize {
    std::env::var("ORT_NUM_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get().clamp(1, 4))
                .unwrap_or(2)
        })
}

fn detect_pair_special_tokens(tokenizer: &tokenizers::Tokenizer) -> usize {
    tokenizer
        .encode(("", ""), true)
        .map(|e| {
            let unpadded = e.get_attention_mask().iter().filter(|&&m| m != 0).count();
            if unpadded > 0 {
                unpadded
            } else {
                e.get_ids().len()
            }
        })
        .unwrap_or(3)
        .clamp(3, DEFAULT_MAX_PAIR_TOKENS.saturating_sub(2))
}

/// Cross-encoder reranker instance.
pub struct CrossEncoderReranker {
    config: RerankerConfig,
    session: Option<Arc<Mutex<ort::session::Session>>>,
    tokenizer: Option<tokenizers::Tokenizer>,
    uses_token_type_ids: bool,
    pair_special_tokens: usize,
    status: RerankerLoadStatus,
    dummy_session: Option<Arc<Mutex<()>>>,
    custom_scorer: Option<Arc<dyn Fn(&str, &str) -> f32 + Send + Sync>>,
    wait_timeout: Duration,
    active_waiters: AtomicUsize,
    active_holds: Mutex<HashMap<u64, Instant>>,
    max_hold_ms: AtomicU64,
    next_hold_id: AtomicU64,
}

impl CrossEncoderReranker {
    fn empty_with_status(config: RerankerConfig, status: RerankerLoadStatus) -> Self {
        Self {
            config,
            session: None,
            tokenizer: None,
            uses_token_type_ids: false,
            pair_special_tokens: 3,
            status,
            dummy_session: None,
            custom_scorer: None,
            wait_timeout: default_wait_timeout(),
            active_waiters: AtomicUsize::new(0),
            active_holds: Mutex::new(HashMap::new()),
            max_hold_ms: AtomicU64::new(0),
            next_hold_id: AtomicU64::new(1),
        }
    }

    pub fn new(config: RerankerConfig) -> Self {
        if let Ok(mode) = std::env::var("AOPS_RERANKER") {
            if !matches!(mode.as_str(), "off" | "false" | "0" | "on" | "true" | "1") {
                return Self::empty_with_status(
                    config,
                    RerankerLoadStatus::Failed(format!("Invalid AOPS_RERANKER mode: {mode}")),
                );
            }
        }

        if !config.enabled {
            return Self::empty_with_status(config, RerankerLoadStatus::Off);
        }

        let (m_path, t_path) = match (&config.model_path, &config.tokenizer_path) {
            (Some(m), Some(t)) => (m, t),
            _ => {
                return Self::empty_with_status(
                    config,
                    RerankerLoadStatus::Failed("Missing model or tokenizer path".to_string()),
                );
            }
        };

        if !m_path.exists() || !t_path.exists() {
            return Self::empty_with_status(
                config,
                RerankerLoadStatus::Failed("Model or tokenizer path does not exist".to_string()),
            );
        }

        if let (Some(m_dir), Some(t_dir)) = (m_path.parent(), t_path.parent()) {
            if m_dir == t_dir
                && m_path.file_name().and_then(|n| n.to_str()) == Some("model.onnx")
                && t_path.file_name().and_then(|n| n.to_str()) == Some("tokenizer.json")
            {
                if let Err(e) = verify_manifest(m_dir, &DEFAULT_RERANKER_MANIFEST) {
                    return Self::empty_with_status(
                        config,
                        RerankerLoadStatus::Failed(e.to_string()),
                    );
                }
            }
        }
        if let Err(e) = crate::model_manifest::verify_asset(m_path, "reranker.onnx") {
            return Self::empty_with_status(config, RerankerLoadStatus::Failed(e.to_string()));
        }

        if let Ok(metadata) = std::fs::metadata(m_path) {
            if metadata.len() == 0 {
                return Self::empty_with_status(
                    config,
                    RerankerLoadStatus::Failed("Model file is empty".to_string()),
                );
            }
        }

        let tokenizer = match tokenizers::Tokenizer::from_file(t_path) {
            Ok(tok) => tok,
            Err(e) => {
                return Self::empty_with_status(
                    config,
                    RerankerLoadStatus::Failed(format!("Failed to load tokenizer: {e}")),
                );
            }
        };

        let pair_special_tokens = detect_pair_special_tokens(&tokenizer);

        if let Err(e) = crate::embeddings::ensure_ort_from_env() {
            let mut r = Self::empty_with_status(
                config,
                RerankerLoadStatus::Failed(format!("Failed to initialize ONNX Runtime: {e}")),
            );
            r.tokenizer = Some(tokenizer);
            r.pair_special_tokens = pair_special_tokens;
            return r;
        }

        let intra_threads = reranker_intra_threads();
        let session = match ort::session::Session::builder()
            .and_then(|b| {
                b.with_optimization_level(
                    ort::session::builder::GraphOptimizationLevel::Level3,
                )
            })
            .and_then(|b| b.with_intra_threads(intra_threads))
            .and_then(|b| b.with_inter_threads(1))
            .and_then(|b| b.commit_from_file(m_path))
        {
            Ok(sess) => sess,
            Err(e) => {
                let mut r = Self::empty_with_status(
                    config,
                    RerankerLoadStatus::Failed(format!("Failed to load session: {e}")),
                );
                r.tokenizer = Some(tokenizer);
                r.pair_special_tokens = pair_special_tokens;
                return r;
            }
        };

        let uses_token_type_ids = session
            .inputs()
            .iter()
            .any(|i| i.name() == "token_type_ids");

        Self {
            config,
            session: Some(Arc::new(Mutex::new(session))),
            tokenizer: Some(tokenizer),
            uses_token_type_ids,
            pair_special_tokens,
            status: RerankerLoadStatus::Loaded,
            dummy_session: None,
            custom_scorer: None,
            wait_timeout: default_wait_timeout(),
            active_waiters: AtomicUsize::new(0),
            active_holds: Mutex::new(HashMap::new()),
            max_hold_ms: AtomicU64::new(0),
            next_hold_id: AtomicU64::new(1),
        }
    }

    /// Create an enabled, loaded dummy reranker for hermetic concurrency/degradation tests.
    #[doc(hidden)]
    pub fn new_dummy_loaded() -> Self {
        let config = RerankerConfig {
            model_path: None,
            tokenizer_path: None,
            enabled: true,
            ..Default::default()
        };
        Self {
            config,
            session: None,
            tokenizer: None,
            uses_token_type_ids: false,
            pair_special_tokens: 3,
            status: RerankerLoadStatus::Loaded,
            dummy_session: Some(Arc::new(Mutex::new(()))),
            custom_scorer: None,
            wait_timeout: default_wait_timeout(),
            active_waiters: AtomicUsize::new(0),
            active_holds: Mutex::new(HashMap::new()),
            max_hold_ms: AtomicU64::new(0),
            next_hold_id: AtomicU64::new(1),
        }
    }

    /// Create an enabled, loaded reranker backed by a deterministic `(query, doc) -> logit`
    /// scorer for hermetic evaluation of the reranked search and hydration pipelines.
    #[doc(hidden)]
    pub fn new_with_scorer<F>(scorer: F) -> Self
    where
        F: Fn(&str, &str) -> f32 + Send + Sync + 'static,
    {
        let config = RerankerConfig {
            model_path: None,
            tokenizer_path: None,
            enabled: true,
            ..Default::default()
        };
        Self {
            config,
            session: None,
            tokenizer: None,
            uses_token_type_ids: false,
            pair_special_tokens: 3,
            status: RerankerLoadStatus::Loaded,
            dummy_session: Some(Arc::new(Mutex::new(()))),
            custom_scorer: Some(Arc::new(scorer)),
            wait_timeout: default_wait_timeout(),
            active_waiters: AtomicUsize::new(0),
            active_holds: Mutex::new(HashMap::new()),
            max_hold_ms: AtomicU64::new(0),
            next_hold_id: AtomicU64::new(1),
        }
    }

    /// Override `top_n_candidates` for hermetic deadline-ladder tests.
    #[doc(hidden)]
    pub fn with_top_n(mut self, top_n: usize) -> Self {
        self.config.top_n_candidates = top_n;
        self
    }

    pub fn with_wait_timeout(mut self, timeout: Duration) -> Self {
        self.wait_timeout = timeout;
        self
    }

    pub fn active_waiters(&self) -> usize {
        self.active_waiters.load(Ordering::Relaxed)
    }

    pub fn max_mutex_hold_ms(&self) -> u64 {
        let mut max_ms = self.max_hold_ms.load(Ordering::Relaxed);
        let holds = self.active_holds.lock();
        for started in holds.values() {
            max_ms = max_ms.max(started.elapsed().as_millis() as u64);
        }
        max_ms
    }

    /// Return the dummy session mutex for hermetic contention tests.
    #[doc(hidden)]
    pub fn dummy_session_lock(&self) -> Option<Arc<Mutex<()>>> {
        self.dummy_session.as_ref().map(Arc::clone)
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn is_model_loaded(&self) -> bool {
        matches!(self.status, RerankerLoadStatus::Loaded)
    }

    pub fn status(&self) -> &RerankerLoadStatus {
        &self.status
    }

    pub fn config(&self) -> &RerankerConfig {
        &self.config
    }

    pub fn absent_reason(&self) -> Option<&'static str> {
        if self.is_model_loaded() {
            None
        } else if !self.config.enabled {
            Some("disabled by configuration")
        } else {
            Some("model absent")
        }
    }

    /// Rerank a slice of SearchResult candidates for the given query.
    ///
    /// Encodes `(query, title_heading_chunk)` pairs via single-pass `OnlySecond` pair encoding,
    /// scores each pair individually (`batch_size = 1`), and applies sigmoid so scores live in `(0, 1)`.
    ///
    /// If configured off: does no work and returns Ok(()).
    /// If configured on and model failed to load: returns Err(RerankerError::Unavailable).
    pub fn rerank(
        &self,
        query: &str,
        candidates: &mut [SearchResult],
        top_k: usize,
    ) -> Result<(), RerankerError> {
        self.rerank_with_deadline(query, candidates, top_k, None)
    }

    /// Cooperative deadline-bounded variant of [`Self::rerank`].
    ///
    /// When `deadline` is provided, session mutex waits are clamped to `min(wait_timeout, remaining)`
    /// and scoring checks `deadline` before each candidate pair, returning `Err(RerankerError::Contended(_))`
    /// without mutating candidate scores if the deadline expires.
    pub fn rerank_with_deadline(
        &self,
        query: &str,
        candidates: &mut [SearchResult],
        top_k: usize,
        deadline: Option<Instant>,
    ) -> Result<(), RerankerError> {
        if candidates.is_empty() || !self.config.enabled || top_k == 0 {
            return Ok(());
        }

        if !self.is_model_loaded() {
            return Err(RerankerError::Unavailable(
                "reranker_unavailable".to_string(),
            ));
        }

        let bounded_wait = || -> Result<Duration, RerankerError> {
            match deadline {
                Some(dl) => {
                    let rem = dl.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        Err(RerankerError::Contended(
                            "reranker deadline exhausted".to_string(),
                        ))
                    } else {
                        Ok(self.wait_timeout.min(rem))
                    }
                }
                None => Ok(self.wait_timeout),
            }
        };

        if let Some(ref scorer) = self.custom_scorer {
            let n = candidates
                .len()
                .min(self.config.top_n_candidates)
                .min(top_k);
            let (to_rerank, _remainder) = candidates.split_at_mut(n);
            let wait = bounded_wait()?;
            let _session_guard = if let Some(ref dummy_lock) = self.dummy_session {
                let _waiter = WaiterGuard::new(&self.active_waiters);
                Some(dummy_lock.try_lock_for(wait).ok_or_else(|| {
                    RerankerError::Contended("reranker session contended".to_string())
                })?)
            } else {
                None
            };
            let _hold = HoldGuard::new(&self.active_holds, &self.max_hold_ms, &self.next_hold_id);
            let mut scores = Vec::with_capacity(to_rerank.len());
            for r in to_rerank.iter() {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return Err(RerankerError::Contended(
                        "reranker deadline exhausted".to_string(),
                    ));
                }
                let body_chunk = if !r.chunk_text.is_empty() {
                    &r.chunk_text
                } else {
                    &r.snippet
                };
                let doc_text = build_title_heading_chunk(&r.title, body_chunk);
                let logit = scorer(query, &doc_text);
                if logit.is_nan() {
                    return Err(RerankerError::Inference(
                        "model produced NaN logit".to_string(),
                    ));
                }
                scores.push(sigmoid(logit));
            }
            for (r, score) in to_rerank.iter_mut().zip(scores) {
                r.score = score;
            }
            to_rerank.sort_by(|a, b| {
                ordered_float::OrderedFloat(b.score)
                    .cmp(&ordered_float::OrderedFloat(a.score))
                    .then_with(|| a.id.cmp(&b.id))
                    .then_with(|| a.chunk_id.cmp(&b.chunk_id))
            });
            return Ok(());
        }

        if let Some(ref dummy_lock) = self.dummy_session {
            let wait = bounded_wait()?;
            let _waiter = WaiterGuard::new(&self.active_waiters);
            let _guard = dummy_lock.try_lock_for(wait).ok_or_else(|| {
                RerankerError::Contended("reranker session contended".to_string())
            })?;
            drop(_waiter);
            let _hold = HoldGuard::new(&self.active_holds, &self.max_hold_ms, &self.next_hold_id);
            return Ok(());
        }

        let (Some(sess_mutex), Some(ref tokenizer)) = (&self.session, &self.tokenizer) else {
            return Err(RerankerError::Unavailable(
                "reranker_unavailable".to_string(),
            ));
        };

        let n = candidates
            .len()
            .min(self.config.top_n_candidates)
            .min(top_k);
        let (to_rerank, _remainder) = candidates.split_at_mut(n);
        if to_rerank.is_empty() {
            return Ok(());
        }

        // Cap query tokens and reserve room for the tokenizer's pair special tokens
        // (3 for BERT, 4 for RoBERTa/XLM-R) so combined sequences never exceed 512.
        let special_tokens = self.pair_special_tokens;
        let max_query_tokens = self
            .config
            .query_token_cap
            .min(DEFAULT_MAX_PAIR_TOKENS.saturating_sub(special_tokens));
        let query_truncated = truncate_to_tokens(tokenizer, query, max_query_tokens);
        let query_tok_len = tokenizer
            .encode(query_truncated.as_str(), false)
            .map(|e| e.get_ids().len())
            .unwrap_or(0)
            .min(DEFAULT_MAX_PAIR_TOKENS.saturating_sub(special_tokens));
        let effective_chunk_cap = self.config.chunk_token_cap.min(
            DEFAULT_MAX_PAIR_TOKENS
                .saturating_sub(special_tokens)
                .saturating_sub(query_tok_len),
        );
        let max_pair_len = (query_tok_len + effective_chunk_cap + special_tokens)
            .min(DEFAULT_MAX_PAIR_TOKENS)
            .max(special_tokens);

        let mut pair_tokenizer = tokenizer.clone();
        let _ = pair_tokenizer.with_padding(None);
        let single_pass_trunc = pair_tokenizer
            .with_truncation(Some(tokenizers::TruncationParams {
                max_length: max_pair_len,
                strategy: tokenizers::TruncationStrategy::OnlySecond,
                ..Default::default()
            }))
            .is_ok();

        // Native single-pass pair encoding for each candidate in to_rerank
        let mut encodings = Vec::with_capacity(to_rerank.len());
        for r in to_rerank.iter() {
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                return Err(RerankerError::Contended(
                    "reranker deadline exhausted".to_string(),
                ));
            }
            let body_chunk = if !r.chunk_text.is_empty() {
                &r.chunk_text
            } else {
                &r.snippet
            };
            let doc_text = build_title_heading_chunk(&r.title, body_chunk);
            let encoding = if effective_chunk_cap == 0 {
                pair_tokenizer
                    .encode((query_truncated.as_str(), ""), true)
                    .map_err(|e| RerankerError::Inference(format!("pair encoding failed: {e}")))?
            } else if single_pass_trunc {
                pair_tokenizer
                    .encode((query_truncated.as_str(), doc_text.as_str()), true)
                    .map_err(|e| RerankerError::Inference(format!("pair encoding failed: {e}")))?
            } else {
                let doc_truncated = truncate_to_tokens(tokenizer, &doc_text, effective_chunk_cap);
                tokenizer
                    .encode((query_truncated.as_str(), doc_truncated.as_str()), true)
                    .map_err(|e| RerankerError::Inference(format!("pair encoding failed: {e}")))?
            };
            encodings.push(encoding);
        }

        let wait = bounded_wait()?;
        let mut logits = Vec::with_capacity(encodings.len());
        {
            let mut sess = {
                let _waiter = WaiterGuard::new(&self.active_waiters);
                sess_mutex.try_lock_for(wait).ok_or_else(|| {
                    RerankerError::Contended("reranker session contended".to_string())
                })?
            };
            let _hold = HoldGuard::new(&self.active_holds, &self.max_hold_ms, &self.next_hold_id);

            let mut input_ids = Vec::with_capacity(DEFAULT_MAX_PAIR_TOKENS);
            let mut attention_mask = Vec::with_capacity(DEFAULT_MAX_PAIR_TOKENS);
            let mut token_type_ids = Vec::with_capacity(DEFAULT_MAX_PAIR_TOKENS);

            // Score one pair at a time (`batch_size = 1`): eliminates cross-candidate
            // padding overhead, keeps quantized activations L2-resident, checks deadlines
            // at per-candidate granularity, and guarantees identical batch-independent
            // scores between `search` and `hydrate`.
            for enc in &encodings {
                if deadline.is_some_and(|dl| Instant::now() >= dl) {
                    return Err(RerankerError::Contended(
                        "reranker deadline exhausted".to_string(),
                    ));
                }
                let ids = enc.get_ids();
                let mask = enc.get_attention_mask();
                let type_ids = enc.get_type_ids();
                let seq_len = ids.len().min(DEFAULT_MAX_PAIR_TOKENS);
                if seq_len == 0 {
                    logits.push(0.0f32);
                    continue;
                }

                input_ids.clear();
                attention_mask.clear();
                token_type_ids.clear();
                input_ids.extend(ids.iter().take(seq_len).map(|&id| id as i64));
                attention_mask.extend(mask.iter().take(seq_len).map(|&m| m as i64));
                token_type_ids.extend(type_ids.iter().take(seq_len).map(|&t| t as i64));

                let shape = [1usize, seq_len];
                let input_ids_tensor = TensorRef::from_array_view((shape, input_ids.as_slice()))
                    .map_err(|e| {
                        RerankerError::Inference(format!("tensor input_ids failed: {e}"))
                    })?;
                let attention_tensor =
                    TensorRef::from_array_view((shape, attention_mask.as_slice())).map_err(
                        |e| RerankerError::Inference(format!("tensor attention_mask failed: {e}")),
                    )?;

                let outputs = if self.uses_token_type_ids {
                    let token_types_tensor = TensorRef::from_array_view((
                        shape,
                        token_type_ids.as_slice(),
                    ))
                    .map_err(|e| {
                        RerankerError::Inference(format!("tensor token_type_ids failed: {e}"))
                    })?;
                    sess.run(ort::inputs![
                        input_ids_tensor,
                        attention_tensor,
                        token_types_tensor
                    ])
                    .map_err(|e| RerankerError::Inference(format!("session run failed: {e}")))?
                } else {
                    sess.run(ort::inputs![input_ids_tensor, attention_tensor])
                        .map_err(|e| RerankerError::Inference(format!("session run failed: {e}")))?
                };

                let tensor = outputs
                    .get("logits")
                    .or_else(|| outputs.get("output"))
                    .ok_or_else(|| {
                        RerankerError::Inference(
                            "model output has no logits or output tensor".to_string(),
                        )
                    })?;

                let (extracted_shape, extracted_data) =
                    tensor.try_extract_tensor::<f32>().map_err(|e| {
                        RerankerError::Inference(format!("tensor extraction failed: {e}"))
                    })?;

                if let Some(&first_logit) = extracted_data.first() {
                    logits.push(first_logit);
                } else {
                    return Err(RerankerError::Inference(format!(
                        "unexpected empty output shape {:?} for batch_size 1",
                        extracted_shape
                    )));
                }
            }
        }

        // Apply sigmoid transformation: 1 / (1 + exp(-logit)) into (0, 1)
        for (r, &logit) in to_rerank.iter_mut().zip(logits.iter()) {
            if logit.is_nan() {
                return Err(RerankerError::Inference(
                    "model produced NaN logit".to_string(),
                ));
            }
            r.score = sigmoid(logit);
        }

        // Sort reranked top-N candidates by sigmoid score descending;
        // preserve _remainder in its fused order after to_rerank.
        to_rerank.sort_by(|a, b| {
            ordered_float::OrderedFloat(b.score)
                .cmp(&ordered_float::OrderedFloat(a.score))
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.chunk_id.cmp(&b.chunk_id))
        });

        Ok(())
    }
}

/// Result of calibrating a single threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct ThresholdResult {
    pub tau: f32,
    pub false_abstain_rate: f32,
    pub quiet_rate: f32,
}

/// Selected thresholds across τ_h, τ_cos, and τ_s.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectedThresholds {
    pub tau_h: ThresholdResult,
    pub tau_cos: ThresholdResult,
    pub tau_s: ThresholdResult,
}

/// Compute threshold τ at false-abstain bound <= max_false_abstain (e.g. 0.15).
pub fn select_threshold(
    answerable_scores: &[f32],
    no_answer_scores: &[f32],
    max_false_abstain: f32,
) -> ThresholdResult {
    if answerable_scores.is_empty() {
        return ThresholdResult {
            tau: 0.5,
            false_abstain_rate: 0.0,
            quiet_rate: 1.0,
        };
    }

    let mut sorted_ans = answerable_scores.to_vec();
    sorted_ans.sort_by_key(|a| ordered_float::OrderedFloat(*a));

    let n_ans = sorted_ans.len();
    let max_k = ((n_ans as f32) * max_false_abstain).floor() as usize;
    let k = max_k.min(n_ans.saturating_sub(1));

    let tau = sorted_ans[k];
    let false_abstains = sorted_ans.iter().filter(|&&s| s < tau).count();
    let false_abstain_rate = false_abstains as f32 / n_ans as f32;

    let quiet_count = no_answer_scores.iter().filter(|&&s| s < tau).count();
    let quiet_rate = if no_answer_scores.is_empty() {
        1.0
    } else {
        quiet_count as f32 / no_answer_scores.len() as f32
    };

    ThresholdResult {
        tau,
        false_abstain_rate,
        quiet_rate,
    }
}

/// Parses TSV fixture and computes SelectedThresholds for τ_h, τ_cos, and τ_s.
pub fn select_thresholds_from_tsv(
    tsv_content: &str,
    max_false_abstain: f32,
) -> Result<SelectedThresholds, ThresholdError> {
    let mut ans_h = Vec::new();
    let mut noans_h = Vec::new();
    let mut ans_cos = Vec::new();
    let mut noans_cos = Vec::new();
    let mut ans_s = Vec::new();
    let mut noans_s = Vec::new();

    for line in tsv_content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let cols: Vec<&str> = trimmed.split('\t').collect();
        if cols.len() < 5 {
            return Err(ThresholdError::ParseError(format!(
                "expected at least 5 TSV columns, got {}: {trimmed}",
                cols.len()
            )));
        }

        // Skip header line
        if cols[0].eq_ignore_ascii_case("query_id") || cols[1].eq_ignore_ascii_case("is_answerable")
        {
            continue;
        }

        let is_answerable = match cols[1].trim().to_lowercase().as_str() {
            "true" | "1" | "yes" | "answerable" => true,
            "false" | "0" | "no" | "no_answer" | "noanswer" => false,
            other => {
                return Err(ThresholdError::ParseError(format!(
                    "unknown is_answerable value: {other}"
                )));
            }
        };

        let score_h: f32 = cols[2]
            .trim()
            .parse()
            .map_err(|e| ThresholdError::ParseError(format!("invalid score_h: {e}")))?;
        let score_cos: f32 = cols[3]
            .trim()
            .parse()
            .map_err(|e| ThresholdError::ParseError(format!("invalid score_cos: {e}")))?;
        let score_s: f32 = cols[4]
            .trim()
            .parse()
            .map_err(|e| ThresholdError::ParseError(format!("invalid score_s: {e}")))?;

        if is_answerable {
            ans_h.push(score_h);
            ans_cos.push(score_cos);
            ans_s.push(score_s);
        } else {
            noans_h.push(score_h);
            noans_cos.push(score_cos);
            noans_s.push(score_s);
        }
    }

    if ans_h.is_empty() {
        return Err(ThresholdError::EmptyDataset(
            "no answerable scores found in TSV".to_string(),
        ));
    }

    let tau_h = select_threshold(&ans_h, &noans_h, max_false_abstain);
    let tau_cos = select_threshold(&ans_cos, &noans_cos, max_false_abstain);
    let tau_s = select_threshold(&ans_s, &noans_s, max_false_abstain);

    Ok(SelectedThresholds {
        tau_h,
        tau_cos,
        tau_s,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sigmoid_bounds_in_0_1() {
        assert_eq!(sigmoid(0.0), 0.5);
        assert!(sigmoid(10.0) < 1.0);
        assert!(sigmoid(10.0) > 0.999);
        assert!(sigmoid(-10.0) > 0.0);
        assert!(sigmoid(-10.0) < 0.001);
        assert!(sigmoid(100.0) <= 1.0 && sigmoid(100.0) > 0.0);
        assert!(sigmoid(-100.0) >= 0.0 && sigmoid(-100.0) < 1.0);
    }

    #[test]
    fn test_build_title_heading_chunk() {
        assert_eq!(
            build_title_heading_chunk("My Title", "Some content"),
            "My Title · Some content"
        );
        assert_eq!(
            build_title_heading_chunk("My Title", "My Title · Already has title"),
            "My Title · Already has title"
        );
        assert_eq!(
            build_title_heading_chunk("", "Some content"),
            "Some content"
        );
        assert_eq!(build_title_heading_chunk("My Title", ""), "My Title");
    }

    #[test]
    fn test_reranker_missing_model_raises_unavailable() {
        let config = RerankerConfig {
            model_path: Some(PathBuf::from("/nonexistent/model.onnx")),
            tokenizer_path: Some(PathBuf::from("/nonexistent/tokenizer.json")),
            top_n_candidates: 10,
            query_token_cap: DEFAULT_QUERY_TOKEN_CAP,
            chunk_token_cap: DEFAULT_CHUNK_TOKEN_CAP,
            enabled: true,
            tau_h: DEFAULT_TAU_H,
            tau_cos: DEFAULT_TAU_COS,
            tau_s: DEFAULT_TAU_S,
        };
        let reranker = CrossEncoderReranker::new(config);
        assert!(!reranker.is_model_loaded());
        assert!(reranker.is_enabled());

        let mut results = vec![SearchResult {
            path: PathBuf::from("tasks/task-target.md"),
            title: "Fix bug in search".to_string(),
            score: 0.04,
            snippet: "found PR #520 in the codebase".to_string(),
            chunk_text: "found PR #520 in the codebase".to_string(),
            id: "task-target".to_string(),
            date: None,
            doc_type: Some("task".to_string()),
            status: Some("active".to_string()),
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: 0,
            matched_lexical_anchor: false,
            modified: None,
        }];

        let res = reranker.rerank("PR #520", &mut results, 10);
        assert!(
            res.is_err(),
            "must return error when configured on and model fails to load"
        );
        let err = res.unwrap_err();
        assert_eq!(
            err,
            RerankerError::Unavailable("reranker_unavailable".to_string())
        );
    }

    #[test]
    fn test_reranker_off_no_lexical_fallback() {
        let mut results = vec![
            SearchResult {
                path: PathBuf::from("tasks/task-generic.md"),
                title: "General note on databases".to_string(),
                score: 0.50,
                snippet: "general text".to_string(),
                chunk_text: "general text".to_string(),
                id: "task-generic".to_string(),
                date: None,
                doc_type: Some("task".to_string()),
                status: Some("active".to_string()),
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms: 0,
                matched_lexical_anchor: false,
                modified: None,
            },
            SearchResult {
                path: PathBuf::from("tasks/task-target.md"),
                title: "Fix bug in search".to_string(),
                score: 0.40,
                snippet: "found PR #520 in the codebase".to_string(),
                chunk_text: "found PR #520 in the codebase".to_string(),
                id: "task-target".to_string(),
                date: None,
                doc_type: Some("task".to_string()),
                status: Some("active".to_string()),
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms: 0,
                matched_lexical_anchor: false,
                modified: None,
            },
        ];

        let config = RerankerConfig {
            model_path: None,
            tokenizer_path: None,
            top_n_candidates: 10,
            query_token_cap: DEFAULT_QUERY_TOKEN_CAP,
            chunk_token_cap: DEFAULT_CHUNK_TOKEN_CAP,
            enabled: false,
            tau_h: DEFAULT_TAU_H,
            tau_cos: DEFAULT_TAU_COS,
            tau_s: DEFAULT_TAU_S,
        };
        let reranker = CrossEncoderReranker::new(config);
        assert!(!reranker.is_enabled());
        assert!(!reranker.is_model_loaded());

        let res = reranker.rerank("PR #520", &mut results, 10);
        assert!(res.is_ok());
        // Scores should remain unchanged (fused order preserved), lexical fallback must NOT boost task-target
        assert_eq!(results[0].id, "task-generic");
        assert_eq!(results[0].score, 0.50);
        assert_eq!(results[1].id, "task-target");
        assert_eq!(results[1].score, 0.40);
    }

    #[test]
    fn test_threshold_selection_synthetic_tsv() {
        let tsv_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic_scores.tsv");
        let content =
            std::fs::read_to_string(&tsv_path).expect("synthetic_scores.tsv fixture must exist");

        let thresholds =
            select_thresholds_from_tsv(&content, 0.15).expect("threshold selection must succeed");

        assert!(
            thresholds.tau_h.false_abstain_rate <= 0.15,
            "tau_h false abstain must be <= 0.15, got {}",
            thresholds.tau_h.false_abstain_rate
        );
        assert!(
            thresholds.tau_cos.false_abstain_rate <= 0.15,
            "tau_cos false abstain must be <= 0.15, got {}",
            thresholds.tau_cos.false_abstain_rate
        );
        assert!(
            thresholds.tau_s.false_abstain_rate <= 0.15,
            "tau_s false abstain must be <= 0.15, got {}",
            thresholds.tau_s.false_abstain_rate
        );

        // Quiet rate on no-answer queries should be high
        assert!(
            thresholds.tau_h.quiet_rate >= 0.80,
            "tau_h quiet rate must be >= 0.80, got {}",
            thresholds.tau_h.quiet_rate
        );
        assert!(
            thresholds.tau_cos.quiet_rate >= 0.80,
            "tau_cos quiet rate must be >= 0.80, got {}",
            thresholds.tau_cos.quiet_rate
        );
        assert!(
            thresholds.tau_s.quiet_rate >= 0.80,
            "tau_s quiet rate must be >= 0.80, got {}",
            thresholds.tau_s.quiet_rate
        );
    }

    #[test]
    fn test_manifest_verification() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();

        let manifest = ModelManifest {
            name: "test-manifest",
            files: &[
                ModelFileEntry {
                    filename: "model.onnx",
                    required: true,
                    min_bytes: 10,
                },
                ModelFileEntry {
                    filename: "tokenizer.json",
                    required: true,
                    min_bytes: 10,
                },
            ],
        };

        // Missing files
        assert!(verify_manifest(path, &manifest).is_err());

        // Create empty files (below min_bytes)
        std::fs::write(path.join("model.onnx"), b"").unwrap();
        std::fs::write(path.join("tokenizer.json"), b"").unwrap();
        assert!(verify_manifest(path, &manifest).is_err());

        // Create valid files (>= min_bytes)
        std::fs::write(path.join("model.onnx"), b"12345678901").unwrap();
        std::fs::write(path.join("tokenizer.json"), b"12345678901").unwrap();
        assert!(verify_manifest(path, &manifest).is_ok());
    }

    #[test]
    fn test_absent_reason() {
        let config_disabled = RerankerConfig {
            enabled: false,
            ..Default::default()
        };
        let reranker_disabled = CrossEncoderReranker::new(config_disabled);
        assert_eq!(
            reranker_disabled.absent_reason(),
            Some("disabled by configuration")
        );

        let config_absent = RerankerConfig {
            enabled: true,
            model_path: Some(PathBuf::from("/nonexistent/model.onnx")),
            tokenizer_path: Some(PathBuf::from("/nonexistent/tokenizer.json")),
            ..Default::default()
        };
        let reranker_absent = CrossEncoderReranker::new(config_absent);
        assert_eq!(reranker_absent.absent_reason(), Some("model absent"));
    }

    #[test]
    fn test_reranker_contended_times_out_within_bounded_window() {
        let reranker = Arc::new(
            CrossEncoderReranker::new_dummy_loaded().with_wait_timeout(Duration::from_millis(120)),
        );
        let lock = reranker.dummy_session_lock().expect("dummy lock");
        let (tx_locked, rx_locked) = std::sync::mpsc::channel();
        let hold_guard = std::thread::spawn(move || {
            let _g = lock.lock();
            let _ = tx_locked.send(());
            std::thread::sleep(std::time::Duration::from_millis(350));
        });
        rx_locked.recv().unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let rr = Arc::clone(&reranker);
        let handle = std::thread::spawn(move || {
            let mut results = vec![SearchResult {
                path: PathBuf::from("tasks/t1.md"),
                title: "Test".to_string(),
                score: 0.75,
                snippet: "body".to_string(),
                chunk_text: "body".to_string(),
                id: "t1".to_string(),
                date: None,
                doc_type: Some("task".to_string()),
                status: Some("ready".to_string()),
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms: 1,
                matched_lexical_anchor: false,
                modified: None,
            }];
            let t0 = std::time::Instant::now();
            let res = rr.rerank("query", &mut results, 10);
            let _ = tx.send((res, t0.elapsed(), results[0].score));
        });

        hold_guard.join().unwrap();
        handle.join().unwrap();

        let (res, elapsed, score) = rx.recv().unwrap();
        assert!(
            res.is_err(),
            "contended reranker must return Contended error instead of blocking indefinitely, got Ok in {elapsed:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(280),
            "contended reranker wait must be bounded (~120ms), took {elapsed:?}"
        );
        assert_eq!(
            score, 0.75,
            "fused score must remain untouched on contention"
        );
    }

    #[test]
    fn test_default_wait_timeout_absorbs_overlapping_rerank_hold() {
        assert_eq!(DEFAULT_RERANK_WAIT_TIMEOUT, Duration::from_millis(2500));
        let reranker = Arc::new(
            CrossEncoderReranker::new_with_scorer(|_q, _doc| 3.0)
                .with_wait_timeout(DEFAULT_RERANK_WAIT_TIMEOUT),
        );
        let lock = reranker.dummy_session_lock().expect("scorer session lock");
        let (tx_locked, rx_locked) = std::sync::mpsc::channel();
        let hold_guard = std::thread::spawn(move || {
            let _g = lock.lock();
            let _ = tx_locked.send(());
            std::thread::sleep(Duration::from_millis(350));
        });
        rx_locked.recv().unwrap();

        let mut results = vec![SearchResult {
            path: PathBuf::from("notes/n1.md"),
            title: "Overlap Test".to_string(),
            score: 0.40,
            snippet: "body".to_string(),
            chunk_text: "body".to_string(),
            id: "n1".to_string(),
            date: None,
            doc_type: Some("knowledge".to_string()),
            status: Some("ready".to_string()),
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: 1,
            matched_lexical_anchor: false,
            modified: None,
        }];
        let res = reranker.rerank("query", &mut results, 10);
        hold_guard.join().unwrap();
        assert!(
            res.is_ok(),
            "default wait timeout must absorb a 350ms overlapping hold, got {res:?}"
        );
        assert!(
            results[0].score > 0.9,
            "overlapping call must receive cross-encoder score after wait, got {}",
            results[0].score
        );
    }

    #[test]
    fn test_custom_scorer_reranks_and_applies_sigmoid() {
        let reranker = CrossEncoderReranker::new_with_scorer(|_q, doc| {
            if doc.contains("Canonical") {
                3.0
            } else {
                -3.0
            }
        });
        assert!(reranker.is_enabled());
        assert!(reranker.is_model_loaded());
        assert_eq!(reranker.absent_reason(), None);

        let mut results = vec![
            SearchResult {
                path: PathBuf::from("notes/noise.md"),
                title: "Noise".to_string(),
                score: 0.90,
                snippet: "unrelated".to_string(),
                chunk_text: "unrelated".to_string(),
                id: "noise".to_string(),
                date: None,
                doc_type: Some("note".to_string()),
                status: None,
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms: 1,
                matched_lexical_anchor: false,
                modified: None,
            },
            SearchResult {
                path: PathBuf::from("notes/canon.md"),
                title: "Canonical Guide".to_string(),
                score: 0.40,
                snippet: "target guide".to_string(),
                chunk_text: "target guide".to_string(),
                id: "canon".to_string(),
                date: None,
                doc_type: Some("knowledge".to_string()),
                status: None,
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms: 1,
                matched_lexical_anchor: false,
                modified: None,
            },
        ];

        reranker.rerank("guide", &mut results, 10).unwrap();
        assert_eq!(results[0].id, "canon");
        assert!(results[0].score > 0.9);
        assert_eq!(results[1].id, "noise");
        assert!(results[1].score < 0.1);
    }

    #[test]
    fn test_rerank_with_deadline_clamps_wait_and_preserves_scores_on_abort() {
        // 1. Dummy session lock wait is clamped to remaining deadline (< wait_timeout)
        let reranker = Arc::new(
            CrossEncoderReranker::new_dummy_loaded().with_wait_timeout(Duration::from_millis(800)),
        );
        let lock = reranker.dummy_session_lock().expect("dummy lock");
        let (tx, rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _g = lock.lock();
            let _ = tx.send(());
            std::thread::sleep(Duration::from_millis(400));
        });
        rx.recv().unwrap();

        let mut single = vec![SearchResult {
            path: PathBuf::from("notes/a.md"),
            title: "A".to_string(),
            score: 0.62,
            snippet: "body".to_string(),
            chunk_text: "body".to_string(),
            id: "a".to_string(),
            date: None,
            doc_type: Some("note".to_string()),
            status: None,
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: 1,
            matched_lexical_anchor: false,
            modified: None,
        }];
        let t0 = Instant::now();
        let err = reranker
            .rerank_with_deadline("q", &mut single, 10, Some(t0 + Duration::from_millis(60)))
            .expect_err("must abort before 800ms wait_timeout");
        let elapsed = t0.elapsed();
        holder.join().unwrap();
        assert!(matches!(err, RerankerError::Contended(_)));
        assert!(
            elapsed < Duration::from_millis(250),
            "wait exceeded deadline clamp: {elapsed:?}"
        );
        assert_eq!(single[0].score, 0.62);

        // 2. Cooperative abort during slow custom_scorer preserves all original fused scores
        let slow = CrossEncoderReranker::new_with_scorer(|_q, _doc| {
            std::thread::sleep(Duration::from_millis(45));
            5.0
        });
        let mut results: Vec<SearchResult> = (0..5)
            .map(|i| SearchResult {
                path: PathBuf::from(format!("notes/{i}.md")),
                title: format!("Doc {i}"),
                score: 0.50 - i as f32 * 0.05,
                snippet: "text".to_string(),
                chunk_text: "text".to_string(),
                id: format!("d{i}"),
                date: None,
                doc_type: Some("knowledge".to_string()),
                status: None,
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms: 1,
                matched_lexical_anchor: false,
                modified: None,
            })
            .collect();
        let expected_scores: Vec<f32> = results.iter().map(|r| r.score).collect();
        let t1 = Instant::now();
        let err2 = slow
            .rerank_with_deadline("q", &mut results, 5, Some(t1 + Duration::from_millis(80)))
            .expect_err("slow scorer must abort on deadline");
        assert!(matches!(err2, RerankerError::Contended(_)));
        assert!(t1.elapsed() < Duration::from_millis(220));
        let actual_scores: Vec<f32> = results.iter().map(|r| r.score).collect();
        assert_eq!(actual_scores, expected_scores);
    }

    #[test]
    fn test_reranker_intra_threads_is_bounded_and_positive() {
        let n = reranker_intra_threads();
        assert!(n >= 1, "intra-op thread count must be >= 1, got {n}");
    }

    #[test]
    fn test_default_chunk_token_cap_matches_chunker_budget() {
        const {
            assert!(DEFAULT_CHUNK_TOKEN_CAP == 352);
            // Combined default query cap + chunk cap + pair special tokens fits within 512
            assert!(DEFAULT_QUERY_TOKEN_CAP + DEFAULT_CHUNK_TOKEN_CAP <= DEFAULT_MAX_PAIR_TOKENS);
        }
        let cfg = RerankerConfig {
            model_path: None,
            tokenizer_path: None,
            enabled: false,
            ..Default::default()
        };
        assert_eq!(cfg.chunk_token_cap, DEFAULT_CHUNK_TOKEN_CAP);
    }
}
