//! Per-dimension linear (min/max) scalar quantization from `f32` embeddings
//! down to `i8`, used only by [`crate::vector::hnsw_backend::HnswBackend`]
//! (the `QdrantBackend` path performs its own quantization server-side and
//! never touches this module — see `PLAN.md`'s "Vector compression" row).
//!
//! # Algorithm
//!
//! For an embedding space of dimension `d`, [`QuantizationCodebook::fit`]
//! observes a calibration sample of `n` raw `Vec<f32>` embeddings
//! (`PLAN.md`: "first 256 embeddings buffered raw in `PENDING_VECTORS`;
//! codebook fit once calibration sample size reached") and, independently
//! for each dimension `j in 0..d`, records:
//!
//! ```text
//! min[j] = min over all samples of sample[j]
//! max[j] = max over all samples of sample[j]
//! ```
//!
//! [`QuantizationCodebook::quantize`] then maps each raw component
//! `v[j] ∈ [min[j], max[j]]` linearly onto the signed 8-bit range
//! `[-127, 127]` (0 reserved so the mapping is symmetric and lossless at
//! the endpoints is not required — center is `(min[j]+max[j])/2`):
//!
//! ```text
//! scale[j]     = (max[j] - min[j]) / 254.0   // 254 = 127 - (-127)
//! quantized[j] = round((v[j] - min[j]) / scale[j]) - 127   // clamped to [-127, 127]
//! ```
//!
//! [`QuantizationCodebook::dequantize`] inverts this exactly:
//!
//! ```text
//! dequantized[j] = (quantized[j] + 127) * scale[j] + min[j]
//! ```
//!
//! This is the same per-dimension linear scalar quantization technique
//! used by Qdrant's and TurboVec's int8 quantization modes (see
//! `docs/agent-memory/references.md`), reimplemented here by hand since
//! `HnswBackend` is a fully embedded, dependency-free path — no client
//! library for a quantization scheme this simple is warranted.
//!
//! Degenerate dimensions where `max[j] == min[j]` (constant across the
//! calibration sample) must be handled without dividing by zero (documented
//! per-method below; left to the implementation of each `todo!()`).
//!
//! [`QuantizationCodebook::refit`] is invoked by
//! `consolidate.rs::consolidate` when `ConsolidateOptions::recalibrate_quantizer`
//! is `true`, using the current full corpus (or a fresh sample of it) as
//! the new calibration set — existing quantized vectors in the `VECTORS`
//! table are expected to be re-quantized against the new codebook by the
//! caller (see `consolidate.rs`).

// `result_large_err` is a crate-wide design concern (large Error variant from
// redb::TransactionError) deferred to a cross-cutting clean-up stage.
#![allow(clippy::result_large_err)]

use crate::error::Result;

/// Fitted per-dimension linear quantization parameters.
///
/// See the module-level doc comment for the full algorithm. A codebook is
/// only valid for the `dim` it was fit against; callers (chiefly
/// `HnswBackend`) are responsible for ensuring embeddings passed to
/// [`quantize`][QuantizationCodebook::quantize] /
/// [`dequantize`][QuantizationCodebook::dequantize] match `dim`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct QuantizationCodebook {
    /// Per-dimension minimum observed value from the calibration sample.
    /// Length == `dim`.
    min: Vec<f32>,
    /// Per-dimension maximum observed value from the calibration sample.
    /// Length == `dim`.
    max: Vec<f32>,
    /// Embedding dimensionality this codebook was fit for.
    dim: usize,
}

impl QuantizationCodebook {
    /// Fit a new codebook from a calibration sample of raw embeddings.
    ///
    /// `samples` must be non-empty and every element the same length
    /// (`dim`, inferred from `samples[0].len()`). Computes per-dimension
    /// `min`/`max` as described in the module-level doc comment. Called
    /// once `PENDING_VECTORS` reaches `MemoryConfig::calibration_sample_size`
    /// entries.
    ///
    /// # Panics
    ///
    /// Panics if `samples` is empty — the caller (HnswBackend's pending-flush
    /// path) must only call this once the calibration buffer is non-empty.
    pub fn fit(samples: &[Vec<f32>]) -> Self {
        assert!(!samples.is_empty(), "QuantizationCodebook::fit called with empty samples");
        let dim = samples[0].len();

        let mut min = vec![f32::MAX; dim];
        let mut max = vec![f32::MIN; dim];

        for sample in samples {
            for (j, &val) in sample.iter().enumerate() {
                if val < min[j] {
                    min[j] = val;
                }
                if val > max[j] {
                    max[j] = val;
                }
            }
        }

        Self { min, max, dim }
    }

    /// Quantize a raw `f32` embedding to `i8` using this codebook's
    /// per-dimension linear scale, per the module-level doc comment.
    ///
    /// For degenerate dimensions where `max[j] == min[j]` (scale == 0),
    /// the quantized value is `0i8` (maps to the center of the i8 range).
    /// `v.len()` must equal `self.dim`; panics on mismatch.
    pub fn quantize(&self, v: &[f32]) -> Vec<i8> {
        assert_eq!(
            v.len(),
            self.dim,
            "quantize: input length {} != codebook dim {}",
            v.len(),
            self.dim
        );

        v.iter()
            .zip(self.min.iter().zip(self.max.iter()))
            .map(|(&val, (&min_j, &max_j))| {
                let scale = (max_j - min_j) / 254.0;
                if scale == 0.0 {
                    // Degenerate/constant dimension: map to centre (0i8).
                    0i8
                } else {
                    let raw = ((val - min_j) / scale).round() as i32 - 127;
                    raw.clamp(-127, 127) as i8
                }
            })
            .collect()
    }

    /// Inverse of [`quantize`][Self::quantize]: reconstruct an approximate
    /// `f32` embedding from quantized `i8` components, per the module-level
    /// doc comment. `q.len()` must equal `self.dim`; panics on mismatch.
    pub fn dequantize(&self, q: &[i8]) -> Vec<f32> {
        assert_eq!(
            q.len(),
            self.dim,
            "dequantize: input length {} != codebook dim {}",
            q.len(),
            self.dim
        );

        q.iter()
            .zip(self.min.iter().zip(self.max.iter()))
            .map(|(&qi, (&min_j, &max_j))| {
                let scale = (max_j - min_j) / 254.0;
                (qi as f32 + 127.0) * scale + min_j
            })
            .collect()
    }

    /// Re-fit this codebook in place from a fresh calibration sample,
    /// replacing `min`/`max` (and `dim`, if the embedder's dimensionality
    /// changed — though that should not happen mid-deployment). Invoked
    /// from `consolidate.rs` when `ConsolidateOptions::recalibrate_quantizer`
    /// is set.
    ///
    /// # Panics
    ///
    /// Panics if `samples` is empty.
    pub fn refit(&mut self, samples: &[Vec<f32>]) {
        let new = Self::fit(samples);
        self.min = new.min;
        self.max = new.max;
        self.dim = new.dim;
    }

    /// Embedding dimensionality this codebook was fit for.
    pub fn dim(&self) -> usize {
        self.dim
    }

    /// Per-dimension minimum values observed in the calibration sample.
    /// Length == `self.dim()`. Used by tests to verify per-dimension error bounds.
    pub fn min_values(&self) -> &[f32] {
        &self.min
    }

    /// Per-dimension maximum values observed in the calibration sample.
    /// Length == `self.dim()`. Used by tests to verify per-dimension error bounds.
    pub fn max_values(&self) -> &[f32] {
        &self.max
    }
}

/// Serialize a [`QuantizationCodebook`] for persistence in the `META` redb
/// table (see `store/schema.rs`). Kept as a free function rather than a
/// `Serialize` impl so the on-disk (bincode) representation can evolve
/// independently of any future in-memory representation changes.
pub fn serialize_codebook(codebook: &QuantizationCodebook) -> Result<Vec<u8>> {
    bincode::serialize(&(codebook.dim, &codebook.min, &codebook.max)).map_err(Into::into)
}

/// Inverse of [`serialize_codebook`]; deserializes a codebook previously
/// persisted to the `META` redb table.
pub fn deserialize_codebook(bytes: &[u8]) -> Result<QuantizationCodebook> {
    let (dim, min, max): (usize, Vec<f32>, Vec<f32>) = bincode::deserialize(bytes)?;
    Ok(QuantizationCodebook { dim, min, max })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quantize_roundtrip_error() {
        // 8-dim, 10 calibration samples.
        let samples: Vec<Vec<f32>> = (0..10)
            .map(|i| (0..8).map(|j| (i * 8 + j) as f32 / 80.0).collect())
            .collect();
        let cb = QuantizationCodebook::fit(&samples);
        let original = vec![0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
        let q = cb.quantize(&original);
        let recon = cb.dequantize(&q);
        for (o, r) in original.iter().zip(recon.iter()) {
            assert!(
                (o - r).abs() < 0.01,
                "round-trip error too large: {o} vs {r}"
            );
        }
    }

    #[test]
    fn test_degenerate_dimension() {
        // All samples have the same value in dim 0 — must not panic.
        let samples = vec![
            vec![5.0f32, 1.0],
            vec![5.0f32, 2.0],
            vec![5.0f32, 3.0],
        ];
        let cb = QuantizationCodebook::fit(&samples);
        let _ = cb.quantize(&[5.0, 2.0]);
        // Just verify it doesn't panic.
    }

    #[test]
    fn test_serialize_deserialize_roundtrip() {
        let samples: Vec<Vec<f32>> = (0..5)
            .map(|i| vec![i as f32, i as f32 * 2.0, i as f32 * 3.0])
            .collect();
        let cb = QuantizationCodebook::fit(&samples);
        let bytes = serialize_codebook(&cb).expect("serialize");
        let cb2 = deserialize_codebook(&bytes).expect("deserialize");
        assert_eq!(cb, cb2);
    }

    #[test]
    fn test_refit_updates_in_place() {
        let samples1: Vec<Vec<f32>> = vec![vec![0.0f32, 0.0], vec![1.0, 1.0]];
        let mut cb = QuantizationCodebook::fit(&samples1);
        assert_eq!(cb.dim(), 2);

        let samples2: Vec<Vec<f32>> = vec![vec![-1.0f32, -1.0], vec![2.0, 2.0]];
        cb.refit(&samples2);
        // After refit, min should be -1.0 and max should be 2.0.
        let q = cb.quantize(&[-1.0, 2.0]);
        let recon = cb.dequantize(&q);
        assert!((recon[0] - (-1.0)).abs() < 0.05);
        assert!((recon[1] - 2.0).abs() < 0.05);
    }

    #[test]
    fn test_quantize_dequantize_idempotence() {
        // Verify that quantize(dequantize(q)) == q for valid quantized values.
        // This ensures the rebuild path (which dequantizes then re-quantizes)
        // does not introduce drift through double-quantization.
        let samples: Vec<Vec<f32>> = (0..20)
            .map(|i| (0..384).map(|j| ((i * 384 + j) as f32 / 7680.0).sin()).collect())
            .collect();
        let cb = QuantizationCodebook::fit(&samples);

        // Test a vector within the calibration range.
        let original: Vec<f32> = (0..384)
            .map(|j| ((j as f32 / 384.0) * std::f32::consts::PI).sin())
            .collect();

        let quantized = cb.quantize(&original);
        let dequantized = cb.dequantize(&quantized);
        let re_quantized = cb.quantize(&dequantized);

        // re_quantized should equal quantized (idempotence).
        for (i, (q_orig, q_re)) in quantized.iter().zip(re_quantized.iter()).enumerate() {
            assert_eq!(
                q_orig, q_re,
                "idempotence check failed at dim {}: quantize(dequantize(q)) != q; {} != {}",
                i, q_orig, q_re
            );
        }
    }
}
