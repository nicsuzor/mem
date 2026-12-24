# mem Internals: Locking, Quantized Vector Cache, and Container Build Limits

This note documents low-level runtime and build invariants for `mem`.

## Concurrency and Lock Ordering

- **Lock acquisition order (`src/mcp_server/`, `src/vectordb.rs`)**: Always acquire `self.graph.read()` **before** `self.acquire_store_read()` or `self.acquire_store_write()` (`parking_lot::RwLock`). Never hold `self.store.write()` inside a Rust 2021 `if let` scrutinee, where temporary drop order extends the write guard across the branch body.
- **Runtime side maps**: Auxiliary lookup maps (such as `doc_aliases` and `doc_inbound_anchors`) and warm-rebuild stat caches (`GraphNode.canonical_abs_path`) are marked `#[serde(skip)]` and rebuilt from the graph at startup so the serialized vector store stays backward-compatible.

## Exclusive Vector Lock and `Sq8Vector` Cache

- **Exclusive `flock` on `pkb_vectors.lock`**: `pkb mcp` and CLI writers (`pkb reindex`, `bench-reindex`, `add`, `forget`) acquire an exclusive advisory lock on `<db_stem>.lock` (e.g. `pkb_vectors.lock`, matching `path.with_extension("lock")` in `src/vectordb.rs`) at startup and fail fast if already held (`src/cli.rs`). Because `pkb mcp --http` holds the lock continuously while serving (and reconciles empty embeddings on startup and every 60s), running an offline `pkb reindex` (for example, a GPU `fp16` rebuild) requires stopping the server first.
- **Scalar-quantized (`Sq8Vector`) store**: Vectors serialize via positional `bincode 1.3` as `Sq8Vector` (~3.95× smaller than FP32). On startup, legacy FP32 stores auto-migrate; decode mismatches fall back to empty vectors. To force a clean rebuild, remove `pkb_vectors.bin`, `pkb_vectors.wal`, and `pkb_vectors.wal.compacting` and run `pkb reindex`.

## Build Dependencies and Container Cgroup Limits

- **ONNX Runtime and Cargo dependencies**: `src/embeddings.rs` fetches ONNX Runtime `1.23.2` NuGet `v3-flatcontainer` `.nupkg` archives via `zip`. Minimal containers that install `libsqlite3-0` without `-dev` headers or `pkg-config` require `rusqlite` with `features = ["bundled"]`. `axum = "0.8"` enables server-sent events under `features = ["http2"]`.
- **Running tests under container cgroup limits**: Inside containers constrained to `pids.max = 512` and 6 GiB RAM, bound build and thread pools so parallel Rust tests and ONNX/Rayon workers do not exhaust PIDs or memory:

  ```bash
  env -u PKB_DB_PATH -u PKB_MCP_URL \
    CARGO_BUILD_JOBS=2 RAYON_NUM_THREADS=2 ORT_NUM_THREADS=2 \
    cargo test --workspace -- --test-threads=4
  ```
