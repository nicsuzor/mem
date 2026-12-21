# Mem PKB Claude Code LSP Plugin

Connects Claude Code's `LSP` tool on Markdown files (`.md`, `.markdown`) to `pkb lsp --stdio`, giving Claude hover previews, go-to-definition, and document link resolution for PKB wikilinks (`[[id]]`, `[[id|alias]]`), markdown links, and bare node IDs.

## Requirements

- The `pkb` binary must be installed and available on `PATH` (for example via `cargo install --git https://github.com/nicsuzor/mem.git` or the repository's `install.sh`).
- Set `ACA_DATA` to your PKB root directory when running Claude Code outside the PKB folder. When `ACA_DATA` is unset, `pkb lsp` indexes the current working directory.

## Install

Add the repository as a Claude Code plugin marketplace and install `mem-lsp`:

```bash
claude plugin marketplace add nicsuzor/mem
claude plugin install mem-lsp@mem
```

## Local Session

To load the plugin for a single session from a local clone:

```bash
claude --plugin-dir ./editors/claude
```
