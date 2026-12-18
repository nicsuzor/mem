---
id: excalidraw-tooling
title: Excalidraw tooling (pkb-excalidraw)
type: spec
status: approved
tags: [spec, excalidraw, tooling, cli, rust]
created: 2026-08-17
---

# Excalidraw tooling (`pkb-excalidraw`)

Implementation: `src/bin/pkb_excalidraw.rs`. Tests: `tests/pkb_excalidraw_test.rs`. Usage, flags, the batch JSON schema, layout and colour roles are in the binary's own help: `pkb-excalidraw --help`, or `pkb-excalidraw help <command>`. This spec does not copy them, so they cannot drift. It records what the help cannot: the invariants, and why they exist.

## 1. Purpose

`pkb-excalidraw` is a companion binary that never reads the PKB. It lets agents read and edit Excalidraw whiteboards (`.excalidraw`, `.excalidraw.md`, `.excalidrawlib`) without handling raw scene JSON.

Raw scene JSON costs tens of thousands of tokens for a moderate diagram, and it carries fragile invariants (§3) that hand edits routinely break. So agents never read or edit scene JSON directly. They use the CLI, which gives:

- cheap projections of a scene (`summary`, `map`, `nodes`, `edges`, `inspect`), a few dozen to a few hundred tokens each;
- a structural diff (`struct-diff`) that ignores coordinate noise;
- edit commands and transactional batches (`add-node`, `connect`, `set-text`, `fit`, `batch` and others) that keep the invariants;
- spatial checks (`overlap`, `arrows-check`) and role-based theming.

## 2. File formats

- **Scene** (`.excalidraw`): a JSON object with an `elements` array, `appState` and `files`. Elements with `isDeleted: true` are ignored by every projection and check. Render order is array order, which must equal `index` order (§3.1).
- **Library** (`.excalidrawlib`): both the v1 form (`library`: array of arrays of elements) and the v2 form (`libraryItems`: named items) are read.
- **Obsidian** (`.excalidraw.md`): YAML frontmatter containing `excalidraw-plugin:`, a `## Text Elements` list with `^<id>` block references, and the scene in a fenced `json` block. The tool detects this from the frontmatter, edits the JSON, and on save regenerates the text list and keeps the frontmatter and surrounding markdown. The text list is regenerated because the plugin reads it, and a stale list would show text the scene no longer holds.

## 3. Invariants

A mutation that would break one of these is refused before anything is written. Each exists because Excalidraw (or the plugin) misbehaves when it is broken, and hand-editing JSON breaks them silently.

1. **Array order equals index order.** Elements are sorted by `index` (byte-wise). An element out of sequence or without an index can make Excalidraw crash, drop elements or refuse to open the file. `check` reports out-of-order and duplicate keys.
2. **Valid fractional index keys.** Keys follow the `fractional-indexing` 3.2.0 scheme Excalidraw uses, over the base-62 alphabet (`generate_key_between` is a port that reproduces its test vectors). New keys are minted after the highest key in the scene, deleted elements included, because Excalidraw orders deleted elements in the same sequence. Save does not quietly rewrite a bad key; it refuses to write a document that has one. `reindex` or `check --fix` repairs bad keys in place, keeping z-order (`check --fix` also recomputes stale `width`/`height` of linear elements from `points`).
3. **`text` and `originalText` carry the same words.** After rejoining soft line wraps (`-\n`) and splitting on whitespace, the two must match. If they differ, the editor overwrites `text` with `originalText` on the next interaction and silently erases the edit.
4. **Container and text point at each other.** Text inside a shape (or labelling an arrow) has `containerId`, and the container lists the text in `boundElements`. A dangling pointer in either direction fails `check`.
5. **An arrow has two bindings or none.** Connected arrows have valid `startBinding` and `endBinding`, and both end shapes list the arrow in `boundElements`. A decorative arrow has both bindings `null`. A half-bound arrow corrupts Excalidraw's drag handles, so `check` rejects it.

## 4. Atomic save

Every mutating command saves the same way, so a failure never leaves a half-written or invalid file:

1. Sort elements by index.
2. Run `check` on the result. If it fails, stop; the target file is untouched.
3. Write to `.tmp.<pid>.<rand>` in the same directory as the target (same filesystem, so the rename in step 4 is atomic). For `.excalidraw.md`, regenerate the text list and JSON block as described in §2.
4. Rename the temp file over the target. On error, remove the temp file.

Exit code 0 means success or a clean check. Exit code 1 means any error: bad arguments, parse failure, a failed invariant, a collision found by `overlap` or `arrows-check`, or an I/O failure.

## 5. How agents should work

**Find your way in with the cheapest view first:** `summary` (counts, extents, index health), then `map` (one line per element: position, size, colour, label, arrow ends), then `nodes` / `edges` for the logical graph, then `inspect <id>` for one element. Read the whole scene only if these cannot answer.

**After a `fit` or a text change, run `check`, then `overlap`, then `arrows-check`.** A fit grows the box about its centre, so it can collide with neighbours or push an arrow across a box it used to clear. Each check catches a different problem. If they report collisions, shift the downstream nodes and run them again.

**Use colour roles, not hex values,** so a theme change restyles the diagram. The roles are `emphasis`, `success`, `info`, `warning`, `error`, `surface` and `muted`; `pkb-excalidraw help theme` says what each is for.

## 6. Layout

Text is measured with fixed font metrics (the default Virgil font), boxes get padding around their text, and arrow endpoints are trimmed to the shape outline plus Excalidraw's binding gap. The formulas live in the code (`compute_text_dimensions`, `trimmed_arrow_endpoints`, `center_to_outline`). The behaviours that matter to a caller:

- `fit` and `set-text` grow a box about its centre and never shrink it, so the visual centre does not jump.
- `overlap` ignores a box that fully encloses another, so grouping containers are allowed.
- `arrows-check` ignores background zones (boxes enclosing three or more shapes) and tests each arrow segment against the other boxes.
