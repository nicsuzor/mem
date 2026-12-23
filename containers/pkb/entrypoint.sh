#!/bin/bash
set -eo pipefail

# XDG_CACHE_HOME is set as an ENV in the Dockerfile so it applies to
# `docker exec` sessions too (the earlier shell export only covered
# entrypoint children, causing every exec to re-download BGE-M3).

# All git operations against the PKB data volume are owned by the pkb-sync
# sidecar (git-sync-loop.sh). The server only reads the volume — it
# never clones, commits, pulls, or pushes. Wait for the sidecar to
# initialise the volume before starting.
while [ ! -d "$ACA_DATA/.git" ]; do
    echo "Waiting for pkb-sync sidecar to initialise $ACA_DATA ..."
    sleep 5
done

# Note on locking and indexing: `pkb mcp` acquires an exclusive flock on
# `pkb_vectors.lock` continuously while running (`src/cli.rs`) and reconciles
# empty embeddings on startup (and periodically every 60s). Do not spawn a
# concurrent `pkb reindex` in the background here — it would collide with the
# server's exclusive lock and fail immediately. To run an offline reindex
# (for example, GPU fp16), stop the server first.

# Start PKB
#
# --allowed-hosts: rmcp 1.5.0 default allowlists loopback only and 403s
# anything else. Setting --allowed-hosts REPLACES the default, so the
# list must include every name the server is reached as.
#
# Base list (always included): loopback + container DNS — covers
# healthchecks (curl localhost) and inter-container Docker DNS
# (service -> pkb:8026).
#
# Deployment-specific hostnames come in via PKB_EXTRA_HOSTS —
# comma-separated, set by the deployment environment. Bare hostnames match
# any port (rmcp's parse_allowed_authority).
ALLOWED_HOSTS="localhost,127.0.0.1,::1,pkb"
if [ -n "${PKB_EXTRA_HOSTS:-}" ]; then
    ALLOWED_HOSTS="${ALLOWED_HOSTS},${PKB_EXTRA_HOSTS}"
fi

exec pkb mcp --http --port 8026 --host 0.0.0.0 \
  --allowed-hosts "$ALLOWED_HOSTS"
