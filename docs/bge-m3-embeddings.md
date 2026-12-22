# BGE-M3 Embeddings: Precision Variants, Pool Sizing, and Benchmarks

## Precision Interchangeability

BGE-M3 ONNX exports across precisions share a single 1024-dimensional embedding space and a byte-identical tokenizer:

- `BAAI/bge-m3` `fp32` (`model.onnx` + `model.onnx_data`, ~2.27 GB)
- `BAAI/bge-m3` `int8` (`model_quantized.onnx`, ~569 MB)
- `Xenova/bge-m3` `fp16` (`onnx/model_fp16.onnx`, ~1.08 GB)

`Xenova/bge-m3/resolve/main/tokenizer.json` and `BAAI/bge-m3/resolve/main/onnx/tokenizer.json` (17 MB) have the identical SHA-256 `6710678b12670bc442b99edc952c4d996ae309a7020c1fa0096dd245c2faf790` (verified in PR #858). A shared model cache directory can preserve an existing `tokenizer.json` across `fp32`, `int8`, and `fp16` without overwriting or tokenization drift.

The vector store (`pkb_vectors.bin`) records no model variant, and staleness checks ignore it. Switching variants never triggers a re-embed, and an index built with one precision (for example, `fp32` or `fp16` on GPU via `pkb --model fp32 reindex -b 32`) can be queried and incrementally updated with another (such as `int8` on CPU) without re-indexing.

## No Query Instruction Prefix

`BAAI/bge-m3` does not use a query instruction prefix for dense retrieval. Earlier `BGE` models (`bge-base-en-v1.5`, `bge-large-en-v1.5`) required prepending `"Represent this sentence for searching relevant passages: "` to queries, whereas BGE-M3 encodes queries and documents identically.

Removing the legacy prefix in `src/embeddings.rs` (`QUERY_PREFIX = ""`, PR #64) lifted `recall@10` from 80% to 100% on golden queries and increased average similarity scores by `+0.036`.

## Variant Selection and Session Pool Sizing

- **Auto selection (`--model auto`, default)**: `find_model_variant` (`src/embeddings.rs`) checks `["model_quantized.onnx", "model.onnx"]` in order, preferring `model_quantized.onnx` over `model.onnx`, logging no warning on fallback, and never silently selecting `model_fp16.onnx` even if present in the cache directory.
- **Explicit selection (`--model <quantized|fp16|fp32>` / `AOPS_MODEL_VARIANT`)**: Selects a single precision with no cross-variant fallback (PR #851, PR #858). `ModelVariant::from_env()` falls back to `auto` on unrecognized environment values, while `Embedder::new()` and CLI parsing fail fast on invalid non-empty `AOPS_MODEL_VARIANT` strings (PR #858).
- **Atomic model downloads**: On auto-download (`Xenova/bge-m3`), existing files (including cached `tokenizer.json`) are preserved, and missing files stream atomically through `.{filename}.{pid}.{nonce}.part` temporary files so concurrent processes or PID-1 containers sharing a model volume do not collide.
- **CPU session pool sizing**: Sized as `min(max_sessions_cpu(cores), mem_limit / 2 / model_on_disk_bytes)` (GPU mode caps the pool at 1 session). Neither CPU term has an environment-variable override; `--sessions` and `--threads` in `src/cli.rs` apply only to `reindex` and `bench-reindex`, not the MCP server path.
  - Because `fp32` is ~4x larger on disk than `int8`, a cache volume missing `model_quantized.onnx` under `--model auto` silently quarters the CPU session count and increases working-set pressure (e.g., ~0.6 GB/session for `int8` vs ~2.2 GB/session for `fp32`). Verify `model_quantized.onnx` is present in the cache directory before diagnosing a starved CPU server as a memory-limit issue.
- **Cross-precision similarity**:
  - `fp16` (`Xenova/bge-m3` `onnx/model_fp16.onnx`, CLS-pooled at token 0) matches `BAAI/bge-m3` `fp32` at `min = 0.99999976` cosine similarity (`max_abs_diff = 0.00007696`) across queries and multi-hundred-token contextual chunks.
  - `int8` stays `> 0.98` cosine similarity to `fp32` (near-tied results may occasionally swap, with recall unaffected in practice).
- **Device suitability**:
  - **CPU**: `int8` is preferred to keep pre-warmed session memory low while embedding short queries and incremental edits.
  - **GPU (CUDA)**: `fp16` or `fp32` is preferred because `int8` dynamic-quantisation ops perform poorly under the CUDA execution provider. Batch size `32` outperforms `256` on GPU (~59 vs ~19 chunks/s in earlier `fp32` testing).

## Three-Way GPU/CPU Benchmark (`mem v0.5.13`)

Measured on an RTX 3080 (10 GiB, CUDA 12 / cuDNN 9) and 8x8 CPU against a copy of `pkb_vectors.bin` containing 6,342 documents (50,329 chunks):

### Reindex Throughput & VRAM (`bench-reindex -f -n 50 -b 32`, 113 chunks)

| Variant | Device | Warmup | Embed (113 chunks) | Throughput | Latency / chunk | Peak VRAM delta |
| --- | --- | --- | --- | --- | --- | --- |
| `fp16` (`model_fp16.onnx`) | GPU (CUDA) | 3764.0 ms | 953.9 ms | 118.5 chunks/s (17.6 docs/s) | 8.4 ms/chunk | +2549 MiB |
| `fp32` (`model.onnx`) | GPU (CUDA) | 1884.3 ms | 2276.4 ms | 49.6 chunks/s (14.1 docs/s) | 20.1 ms/chunk | +3521 MiB |
| `int8` (`model_quantized.onnx`) | GPU (CUDA) | 2627.1 ms | 20089.9 ms | 5.6 chunks/s (2.3 docs/s) | 177.8 ms/chunk | +2286 MiB |
| `int8` (`model_quantized.onnx`) | CPU (8x8) | 5164.7 ms | 27035.1 ms | 4.2 chunks/s (1.7 docs/s) | 239.2 ms/chunk | +0 MiB |

Full forced reindex (`pkb reindex --force -b 32 --model fp16`): 50,329 chunks across 6,349 documents completed in `10m36.453s` (~79.1 chunks/s end-to-end including tokenization and store save), peak VRAM delta `+2307 MiB`.

### Query Latency & Top-10 Agreement

- **Cold CLI (`pkb search --local -n 10`, 5 queries)** (dominated by ~11s process startup / 316 MB index load / OTel flush): `fp32` GPU 11.3–11.8s, `fp16` GPU 12.1–18.1s, `int8` GPU 11.8–12.4s, `int8` CPU 13.4–14.9s.
- **Multi-query (`pkb eval`, 32 queries in one process)**: `fp32` GPU 13.62s, `fp16` GPU 13.88s, `int8` GPU 14.01s, `int8` CPU 15.70s.
- **Top-10 agreement vs `fp32` GPU (5 queries, 50 slots)**:
  - `fp16` GPU: **50/50 exact position match**, 50/50 top-10 overlap, max score diff `0.001` (`pkb eval` MRR `0.031 -> 0.062`, Recall@k `0.062`, identical to 4 d.p.).
  - `int8` GPU: 32/50 exact position match, 45/50 top-10 overlap, max score diff `0.019` (`pkb eval` MRR `0.031 -> 0.062`).
  - `int8` CPU: 27/50 exact position match, 46/50 top-10 overlap, max score diff `0.026` (`pkb eval` hybrid MRR `0.031`).

## ONNX File Hashes (`models.toml`)

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `model.onnx` | 724923 | `f84251230831afb359ab26d9fd37d5936d4d9bb5d1d5410e66442f630f24435b` |
| `model.onnx_data` | 2266820608 | `1eebfb28493f67bba03ce0ef64bfdc7fc5a3bd9d7493f818bb1d78cd798416b4` |
| `model_fp16.onnx` | 1133992936 | `4f1a646a3d4f39985589e9991a717044ede8278617fe55e3d246838bc05055e9` |
| `model_quantized.onnx` | 568765709 | `26bef76f749434be144f2144fc148fac1bf5b58e16ec2c23fe315125bf98d14c` |
| `tokenizer.json` | 17082821 | `6710678b12670bc442b99edc952c4d996ae309a7020c1fa0096dd245c2faf790` |
| `Constant_7_attr__value` | 65552 | `cdf16f72c5d07b36484056e601ed9687f78477e5d85cee85a34f2406b7fb906` |
