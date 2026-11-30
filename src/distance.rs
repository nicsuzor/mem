//! SIMD-optimized distance functions for vector similarity search.
//! SIMD-accelerated cosine similarity and Euclidean distance.
//!
//! Adapted from shodh-memory's distance_inline.rs (Apache-2.0).
//! See: https://github.com/varun29ankuS/shodh-memory

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;

// =============================================================================
// DOT PRODUCT
// =============================================================================

/// Inline dot product with compile-time SIMD selection
#[inline]
pub fn dot_product_inline(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len(), "Vector lengths must match");

    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            return unsafe { dot_product_avx2_inline(a, b) };
        }
    }

    #[cfg(target_arch = "aarch64")]
    {
        return unsafe { dot_product_neon_inline(a, b) };
    }

    #[allow(unreachable_code)]
    dot_product_scalar_inline(a, b)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn dot_product_avx2_inline(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len();
    let chunks = n / 8;
    let remainder = n % 8;

    let mut sum = _mm256_setzero_ps();

    let a_ptr = a.as_ptr();
    let b_ptr = b.as_ptr();

    for i in 0..chunks {
        let offset = i * 8;
        let va = _mm256_loadu_ps(a_ptr.add(offset));
        let vb = _mm256_loadu_ps(b_ptr.add(offset));
        sum = _mm256_fmadd_ps(va, vb, sum);
    }

    // Horizontal sum
    let hi = _mm256_extractf128_ps(sum, 1);
    let lo = _mm256_castps256_ps128(sum);
    let sum128 = _mm_add_ps(lo, hi);
    let sum64 = _mm_add_ps(sum128, _mm_movehl_ps(sum128, sum128));
    let sum32 = _mm_add_ss(sum64, _mm_shuffle_ps(sum64, sum64, 1));
    let mut result = _mm_cvtss_f32(sum32);

    // Handle remainder
    let start = chunks * 8;
    for i in 0..remainder {
        result += a[start + i] * b[start + i];
    }

    result
}

#[cfg(target_arch = "aarch64")]
unsafe fn dot_product_neon_inline(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len();
    let chunks = n / 4;
    let remainder = n % 4;

    let mut sum = vdupq_n_f32(0.0);

    let a_ptr = a.as_ptr();
    let b_ptr = b.as_ptr();

    for i in 0..chunks {
        let offset = i * 4;
        let va = vld1q_f32(a_ptr.add(offset));
        let vb = vld1q_f32(b_ptr.add(offset));
        sum = vfmaq_f32(sum, va, vb);
    }

    let mut result = vaddvq_f32(sum);

    let start = chunks * 4;
    for i in 0..remainder {
        result += a[start + i] * b[start + i];
    }

    result
}

fn dot_product_scalar_inline(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len();
    let chunks = n / 4;
    let mut sum0 = 0.0f32;
    let mut sum1 = 0.0f32;
    let mut sum2 = 0.0f32;
    let mut sum3 = 0.0f32;

    for i in 0..chunks {
        let base = i * 4;
        sum0 += a[base] * b[base];
        sum1 += a[base + 1] * b[base + 1];
        sum2 += a[base + 2] * b[base + 2];
        sum3 += a[base + 3] * b[base + 3];
    }

    let mut result = sum0 + sum1 + sum2 + sum3;

    for i in (chunks * 4)..n {
        result += a[i] * b[i];
    }

    result
}

// =============================================================================
// COSINE SIMILARITY
// =============================================================================

/// Compute cosine similarity between two vectors
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }

    let dot = dot_product_inline(a, b);
    let norm_a = dot_product_inline(a, a).sqrt();
    let norm_b = dot_product_inline(b, b).sqrt();

    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }

    dot / (norm_a * norm_b)
}

/// L2 normalize a vector in-place
#[allow(dead_code)]
pub fn normalize_inplace(a: &mut [f32]) {
    let norm_sq = dot_product_inline(a, a);
    let norm = norm_sq.sqrt();

    if norm > f32::EPSILON && !norm.is_nan() {
        for val in a.iter_mut() {
            *val /= norm;
        }
    }
}

/// Find top-k most similar vectors by cosine similarity
#[allow(dead_code)]
pub fn top_k_similar<T: Clone>(
    query: &[f32],
    candidates: &[(Vec<f32>, T)],
    k: usize,
) -> Vec<(f32, T)> {
    let mut scored: Vec<(ordered_float::OrderedFloat<f32>, T)> = candidates
        .iter()
        .map(|(vec, item)| {
            let score = cosine_similarity(query, vec);
            (ordered_float::OrderedFloat(score), item.clone())
        })
        .collect();

    scored.sort_by_key(|b| std::cmp::Reverse(b.0));

    scored
        .into_iter()
        .take(k)
        .map(|(score, item)| (score.0, item))
        .collect()
}

// =============================================================================
// SQ8 SCALAR QUANTIZATION (8-BIT UNIFORM)
// =============================================================================

/// 8-bit uniform scalar-quantized vector (`x ≈ min + scale * q`).
///
/// Reduces storage from 4 bytes/dim (FP32) to ~1 byte/dim + 12 bytes metadata
/// (~3.95x reduction at 1024 dims) while preserving cosine similarity within
/// ~0.001–0.002 max error.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sq8Vector {
    pub data: Vec<u8>,
    pub min: f32,
    pub scale: f32,
    pub norm: f32,
}

impl Sq8Vector {
    /// Quantize an FP32 vector into 8-bit uniform scalar representation.
    pub fn quantize(v: &[f32]) -> Self {
        if v.is_empty() {
            return Self {
                data: Vec::new(),
                min: 0.0,
                scale: 1.0,
                norm: 0.0,
            };
        }

        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for &raw in v {
            let x = if raw.is_finite() { raw } else { 0.0 };
            if x < min_v {
                min_v = x;
            }
            if x > max_v {
                max_v = x;
            }
        }

        let range_f64 = max_v as f64 - min_v as f64;
        let scale = if range_f64 > 1e-12 {
            (range_f64 / 255.0) as f32
        } else {
            1.0
        };
        let inv_scale = 1.0 / (scale as f64);

        let mut data = Vec::with_capacity(v.len());
        let mut norm_sq = 0.0f64;
        for &raw in v {
            let x = if raw.is_finite() { raw } else { 0.0 };
            let q = (((x as f64) - (min_v as f64)) * inv_scale)
                .round()
                .clamp(0.0, 255.0) as u8;
            let dq = (min_v as f64) + (scale as f64) * (q as f64);
            norm_sq += dq * dq;
            data.push(q);
        }

        Self {
            data,
            min: min_v,
            scale,
            norm: norm_sq.sqrt() as f32,
        }
    }

    /// Reconstruct an approximate FP32 vector.
    pub fn dequantize(&self) -> Vec<f32> {
        self.data
            .iter()
            .map(|&q| self.min + self.scale * (q as f32))
            .collect()
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

/// Precomputed query state for fast SQ8 cosine similarity scans.
pub struct Sq8Query<'a> {
    pub vec: &'a [f32],
    pub sum: f32,
    pub norm: f32,
}

impl<'a> Sq8Query<'a> {
    /// Precompute query sum and L2 norm once per query.
    pub fn new(vec: &'a [f32]) -> Self {
        let mut sum = 0.0f32;
        let mut norm_sq = 0.0f32;
        for &x in vec {
            sum += x;
            norm_sq += x * x;
        }
        Self {
            vec,
            sum,
            norm: norm_sq.sqrt(),
        }
    }

    /// Compute cosine similarity between this FP32 query and an [`Sq8Vector`].
    #[inline]
    pub fn cosine_similarity(&self, target: &Sq8Vector) -> f32 {
        if self.vec.len() != target.data.len()
            || self.norm == 0.0
            || target.norm == 0.0
            || !self.norm.is_finite()
            || !self.sum.is_finite()
        {
            return 0.0;
        }

        let mut s0 = 0.0f32;
        let mut s1 = 0.0f32;
        let mut s2 = 0.0f32;
        let mut s3 = 0.0f32;
        let mut s4 = 0.0f32;
        let mut s5 = 0.0f32;
        let mut s6 = 0.0f32;
        let mut s7 = 0.0f32;

        let (q_chunks, q_rem) = self.vec.as_chunks::<8>();
        let (d_chunks, d_rem) = target.data.as_chunks::<8>();

        for (qc, dc) in q_chunks.iter().zip(d_chunks.iter()) {
            s0 += qc[0] * (dc[0] as f32);
            s1 += qc[1] * (dc[1] as f32);
            s2 += qc[2] * (dc[2] as f32);
            s3 += qc[3] * (dc[3] as f32);
            s4 += qc[4] * (dc[4] as f32);
            s5 += qc[5] * (dc[5] as f32);
            s6 += qc[6] * (dc[6] as f32);
            s7 += qc[7] * (dc[7] as f32);
        }

        let mut acc = (s0 + s1) + (s2 + s3) + (s4 + s5) + (s6 + s7);
        for (&qf, &qb) in q_rem.iter().zip(d_rem.iter()) {
            acc += qf * (qb as f32);
        }

        let dot = target.min * self.sum + target.scale * acc;
        dot / (self.norm * target.norm)
    }
}

/// Convenience one-shot cosine similarity between an FP32 query and an [`Sq8Vector`].
pub fn sq8_cosine_similarity(query: &[f32], target: &Sq8Vector) -> f32 {
    Sq8Query::new(query).cosine_similarity(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cosine_similarity() {
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![1.0, 0.0, 0.0];
        assert!((cosine_similarity(&a, &b) - 1.0).abs() < 0.001);

        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        assert!(cosine_similarity(&a, &b).abs() < 0.001);
    }

    #[test]
    fn test_sq8_quantize_and_cosine_accuracy() {
        let mut a = Vec::with_capacity(1024);
        let mut b = Vec::with_capacity(1024);
        for i in 0..1024 {
            a.push(((i as f32) * 0.017).sin());
            b.push(((i as f32) * 0.013 + 0.5).cos());
        }
        let sq_b = Sq8Vector::quantize(&b);
        assert_eq!(sq_b.len(), 1024);

        let exact = cosine_similarity(&a, &b);
        let approx = sq8_cosine_similarity(&a, &sq_b);
        assert!(
            (exact - approx).abs() < 0.005,
            "exact={exact}, approx={approx}"
        );

        let dq = sq_b.dequantize();
        assert_eq!(dq.len(), 1024);
        assert!((cosine_similarity(&b, &dq) - 1.0).abs() < 0.002);
    }

    #[test]
    fn test_sq8_edge_cases() {
        let empty = Sq8Vector::quantize(&[]);
        assert!(empty.is_empty());
        assert_eq!(sq8_cosine_similarity(&[], &empty), 0.0);

        let zeros = Sq8Vector::quantize(&[0.0, 0.0, 0.0, 0.0]);
        assert_eq!(sq8_cosine_similarity(&[1.0, 2.0, 3.0, 4.0], &zeros), 0.0);

        let constant = Sq8Vector::quantize(&[0.5; 16]);
        let q = vec![0.5; 16];
        assert!((sq8_cosine_similarity(&q, &constant) - 1.0).abs() < 1e-4);

        let with_nan = Sq8Vector::quantize(&[1.0, f32::NAN, 0.0, f32::INFINITY]);
        assert!(with_nan.norm.is_finite());
        assert!((sq8_cosine_similarity(&[1.0, 0.0, 0.0, 0.0], &with_nan) - 1.0).abs() < 0.01);

        // Non-multiple-of-8 dimension (> 8) exercises as_chunks::<8>() + remainder
        let q11: Vec<f32> = (0..11).map(|i| (i as f32) * 0.7 - 2.0).collect();
        let t11: Vec<f32> = (0..11).map(|i| -((i as f32) * 0.5 + 1.0)).collect();
        let sq11 = Sq8Vector::quantize(&t11);
        let exact11 = cosine_similarity(&q11, &t11);
        let approx11 = sq8_cosine_similarity(&q11, &sq11);
        assert!(
            (exact11 - approx11).abs() < 0.01,
            "exact11={exact11}, approx11={approx11}"
        );

        // Non-finite query values return 0.0 rather than NaN
        assert_eq!(
            sq8_cosine_similarity(&[f32::NAN, 1.0, 0.0, 0.0], &with_nan),
            0.0
        );
        assert_eq!(
            sq8_cosine_similarity(&[f32::INFINITY, 1.0, 0.0, 0.0], &with_nan),
            0.0
        );

        // Extreme opposite-sign finite values do not overflow f32 range into NaN
        let extreme = Sq8Vector::quantize(&[-2.0e38, 2.0e38, 0.0, 0.0]);
        assert!(extreme.scale.is_finite());
        assert!(extreme.norm.is_finite());
    }
}
