# BGE-M3 Embeddings: Precision Variants and Pool Sizing

## Precision Interchangeability

BGE-M3 ONNX exports across precisions share one 1024-dimensional embedding space and a byte-identical `tokenizer.json` (SHA-256 recorded in [`models.toml`](../models.toml)):

- **`fp32`** (`BAAI/bge-m3`: `model.onnx`, `model.onnx_data`, `Constant_7_attr__value`, `tokenizer.json`, ~2.27 GB)
- **`quantized` / `int8`** (`BAAI/bge-m3`: `model_quantized.onnx`, `tokenizer.json`, ~569 MB)
- **`fp16`** (`Xenova/bge-m3`: `onnx/model_fp16.onnx`, `tokenizer.json`, ~1.08 GB)

A shared model cache directory can preserve an existing `tokenizer.json` across `fp32`, `int8`, and `fp16` without overwriting or tokenization drift.

The vector store (`pkb_vectors.bin`) records no model variant, and staleness checks ignore it. Switching variants never triggers a re-embed: an index built with one precision (for example, `pkb --model fp16 reindex -b 32` on GPU) can be queried and incrementally updated with another (such as `quantized` on CPU) without re-indexing.

## No Query Instruction Prefix

`BAAI/bge-m3` encodes queries and documents identically (`QUERY_PREFIX = ""` in `src/embeddings.rs`). Unlike earlier BGE v1.5 models, no `"Represent this sentence..."` prefix is prepended to queries.

## Choosing a Precision Variant

| Variant | Best for | Notes |
| --- | --- | --- |
| `fp16` | GPU (CUDA) indexing and serving | Highest throughput and lowest VRAM among GPU-friendly exports; numerically close to `fp32` (cosine similarity > 0.9999). Never chosen implicitly by `--model auto`. |
| `quantized` (`int8`) | CPU serving and incremental edits | ~4× smaller on disk than `fp32`, keeping pre-warmed CPU session memory low; avoid on CUDA where dynamic-quantisation ops run poorly. Cosine similarity > 0.98 vs `fp32`. |
| `fp32` | Baseline, verification, or rollback | Highest disk and RAM footprint; useful as a reference or fallback when debugging precision-specific issues. |

On GPU, moderate batch sizes (e.g. `-b 32`) generally outperform very large batches (`-b 256`).

## Variant Selection, Downloads, and Pool Sizing

- **Auto selection (`--model auto`, default)**: `EmbeddingConfig::find_model_variant` (`src/embeddings.rs`) checks `["model_quantized.onnx", "model.onnx"]` in order and never silently selects `model_fp16.onnx`. When downloading with no cached ONNX file, `auto` fetches `quantized` on CPU and `fp32` when GPU is available.
- **Explicit selection (`--model <quantized|fp16|fp32>` / `AOPS_MODEL_VARIANT`)**: Selects a single precision with no cross-variant fallback. `ModelVariant::try_from_env()` (used by `EmbeddingConfig::try_from_env()` and `Embedder::new()`) and CLI parsing fail fast on invalid or non-UTF-8 `AOPS_MODEL_VARIANT` strings; `ModelVariant::from_env()` (used by `EmbeddingConfig::from_env()`) falls back to `auto`.
- **Atomic model downloads**:
  - `fp16` downloads `onnx/model_fp16.onnx` and `tokenizer.json` from `Xenova/bge-m3`.
  - `quantized` (and `auto` on CPU) downloads `model_quantized.onnx` and `tokenizer.json` from `BAAI/bge-m3`.
  - `fp32` (and `auto` on GPU) downloads `model.onnx`, `model.onnx_data`, `Constant_7_attr__value`, and `tokenizer.json` from `BAAI/bge-m3`.
  - Existing files (including cached `tokenizer.json`) are preserved, and missing files stream through `.{filename}.{pid}.{nonce}.part` temporary files before atomic rename so concurrent processes sharing a cache directory do not collide.
- **CPU session pool sizing**: Sized as `min(max_sessions_cpu(cores), mem_limit / 2 / model_on_disk_bytes)` (GPU mode caps the pool at 1 session). `--sessions` and `--threads` in `src/cli.rs` apply only to `reindex` and `bench-reindex`, not the MCP server. Because `fp32` is ~4× larger on disk than `int8`, missing `model_quantized.onnx` under `--model auto` quarters the CPU session count; confirm `model_quantized.onnx` is present before attributing low CPU concurrency to memory limits.

## Manifest Integrity (`models.toml`)

[`models.toml`](../models.toml) is the single source of truth for expected asset filenames, repositories, and integrity pins (`model.onnx`, `model.onnx_data`, `model_fp16.onnx`, and `model_quantized.onnx` pin both `sha256` and `bytes`). Three exceptions apply:

- `tokenizer.json` pins `sha256` without `bytes` in `models.toml`.
- `Constant_7_attr__value` is downloaded alongside the `fp32` export from `BAAI/bge-m3` and is not listed in `models.toml`.
- `reranker.onnx` (`BAAI/bge-m3-reranker`) is optional and is listed in `models.toml` without a `sha256` or `bytes` pin.
