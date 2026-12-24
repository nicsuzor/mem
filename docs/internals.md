# mem Internals: Locking, Quantized Vector Cache, and Container Build Limits

This note documents low-level runtime and build invariants for `mem`.

## Concurrency and Lock Ordering

- **Lock acquisition order (`src/mcp_server/`, `src/vectordb.rs`)**: Always acquire `self.graph.read()` **before** `self.acquire_store_read()` or `self.acquire_store_write()` (`parking_lot::RwLock`). Never hold `self.store.write()` inside a Rust 2021 `if let` scrutinee, where temporary drop order extends the write guard across the branch body.
- **Runtime side maps**: Auxiliary lookup maps (such as `doc_aliases`) and warm-rebuild stat caches (`GraphNode.canonical_abs_path`) are marked `#[serde(skip)]` and rebuilt from the graph at startup so the serialized vector store stays backward-compatible (`< 0.2 ms` p99 read waits).

## Exclusive Vector Lock and `Sq8Vector` Cache

- **Exclusive `flock` on `pkb_vectors.lock`**: While `pkb mcp --http` is running, it holds `flock(<index_dir>/pkb_vectors.lock)` continuously. Any offline `pkb reindex` (such as an offline GPU `fp16` rebuild) cannot acquire the lock while the server is up and requires stopping the server first. Similarly, a background `sleep 5 && pkb reindex` in a container entrypoint will collide with the lock once the server has started.
- **Scalar-quantized (`Sq8Vector`) store (`PR #888`)**: Vectors serialize via positional `bincode 1.3` as `Sq8Vector` (~3.95x smaller than FP32, `Recall@100 = 0.995`). On startup, legacy FP32 stores auto-migrate, and any decode mismatch falls back to empty vectors. To roll back or force a clean rebuild, delete `pkb_vectors.bin`, `pkb_vectors.wal`, and `pkb_vectors.wal.compacting` and run `pkb reindex`.

## Build Dependencies and Container Cgroup Limits

- **ONNX Runtime and Cargo dependencies**: `src/embeddings.rs` (PR #866) fetches ONNX Runtime `1.23.2` NuGet `v3-flatcontainer` `.nupkg` archives via `zip`. Minimal containers that install `libsqlite3-0` without `-dev` headers or `pkg-config` require `rusqlite` with `features = ["bundled"]`. `axum = "0.8"` enables server-sent events under `features = ["http2"]`.
- **Running tests under container cgroup limits**: Inside containers constrained to `pids.max = 512` and 6 GiB RAM, bound build and thread pools so parallel Rust tests and ONNX/Rayon workers do not exhaust PIDs or memory:

  ```bash
  env -u PKB_DB_PATH -u PKB_MCP_URL \
    CARGO_BUILD_JOBS=2 RAYON_NUM_THREADS=2 ORT_NUM_THREADS=2 \
    cargo test --workspace -- --test-threads=4
  ```

- **Known test timing sensitivity**: `src/mcp_server/tests/stale_read_tests.rs:274-288` omits the `25ms` notify sleep present at lines 222 and 301, which can cause occasional flakes under heavy CPU load.
