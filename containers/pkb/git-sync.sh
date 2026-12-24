#!/usr/bin/env bash
# git-sync.sh — Mechanical git sync for a single repo.
# Usage: git-sync.sh /path/to/repo
#
# Pulls remote commits and pushes local commits.
# Exits non-zero on failure (no fallbacks).

set -euo pipefail

REPO="${1:?Usage: git-sync.sh /path/to/repo}"
cd "$REPO"

# Recover from an interrupted rebase/merge (e.g., container killed mid-sync).
# Without this, a stuck .git/rebase-merge traps every subsequent run, the
# entrypoint exits non-zero under `set -e`, and Docker crash-loops the
# container — during which subsequent sync pulls fail until recovered.
# Safe: clearing an interrupted rebase leaves committed PKB writes intact;
# pull reconciles from remote HEAD.
if [ -d ".git/rebase-merge" ] || [ -d ".git/rebase-apply" ]; then
    echo "[git-sync] WARNING: interrupted rebase detected; aborting" >&2
    git rebase --abort 2>/dev/null || git reset --merge 2>/dev/null || true
    # Last-ditch: if metadata is corrupt (e.g. invalid 'onto'), `--abort`
    # refuses and the state dirs persist — trapping the next run. Removing
    # them manually is safe here: PKB writes are already committed at write
    # time, so the next pull reconciles with the remote branch.
    rm -rf ".git/rebase-merge" ".git/rebase-apply"
fi
if [ -f ".git/MERGE_HEAD" ]; then
    echo "[git-sync] WARNING: interrupted merge detected; aborting" >&2
    git merge --abort 2>/dev/null || git reset --merge 2>/dev/null || true
    rm -f ".git/MERGE_HEAD"
fi

# Pull remote commits and push local commits to keep hosts in sync.
# Commits are made atomically at the point of write by PKB tooling;
# git-sync no longer creates blanket "auto: sync" commits.
git pull --no-rebase --no-edit
git push
