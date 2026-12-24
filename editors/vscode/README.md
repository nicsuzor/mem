# Mem PKB VS Code Extension

Extension for VS Code and VS Code-based IDEs (such as Antigravity IDE) for the Personal Knowledge Base (PKB), backed by `pkb lsp` and supporting both the Markdown text editor and **Markdown Preview windows**.

## Features

- **Mouseover Preview (Editor & Markdown Preview Windows)**:
  - Hovering over a PKB reference in the Markdown editor or in a **Markdown Preview window** (`[[id]]`, `[[id|alias]]`, `[label](target)`, or bare task/node ID such as `task-123` or `mem_xxxxxxxx`) displays a rich preview card of the referenced node (Title, ID, Type, Status, Intent, Tags, Parent, and 12-line body excerpt).
  - Unresolved wikilinks (`[[missing-id]]`) are highlighted in Markdown Preview with a diagnostic warning card showing the unresolved target and active `pkbRoot`.
- **Markdown PKB Link Translation (Editor & Markdown Preview Windows)**:
  - Translates markdown PKB links into links that open the referenced PKB node directly in a permanent new editor tab (`preview: false`) in remote and local sessions without requiring separate third-party extensions.
  - Supported link formats:
    - Wikilinks: `[[node-id]]` and aliased wikilinks `[[node-id|Custom Label]]`
    - Markdown links: `[label](node-id)` and `[label](path/to/note.md)`
    - Obsidian URIs: `[label](obsidian://open?vault=...&file=...)` and raw `obsidian://open?...` in text
    - Bare PKB node IDs: `task-123`, `mem_xxxxxxxx`
  - In the Markdown editor, links are provided as clickable document links (`PkbDocumentLinkProvider`) with descriptive tooltips (`Open PKB note: <Title> (<id>)`).
  - In Markdown Preview windows, links render with rich hover preview cards and direct file links that open in a new tab upon click.
- **Open in New Tab (Editor & Markdown Preview Windows)**:
  - Clicking on a reference in a **Markdown Preview window** opens the whole referenced file in a permanent new editor tab (`preview: false`).
  - Clicking on a reference via Go to Definition (`F12`, `Ctrl+Click` / `Cmd+Click`) or document links in the Markdown editor opens the whole referenced file in a new editor tab.
  - Clicking `[Open in editor tab](...)` directly from the LSP hover preview opens the target file.
  - Invoking `Mem: Open Reference at Cursor in New Tab` from the command palette opens the referenced node under the cursor.
- **Debugging & Error Logging**:
  - Dedicated **`Mem PKB LSP`** and **`Mem PKB LSP Trace`** OutputChannels with ISO-8601 timestamped structured logs (`[INFO]`, `[WARN]`, `[ERROR]`, `[DEBUG]`).
  - Detailed startup diagnostics logging candidate `pkb` binary resolution and `pkbRoot` discovery (`mem.lsp.pkbRoot`, workspace PKB markers, `$ACA_DATA`, default home-directory candidates, or workspace fallback).
  - Status bar indicator showing live server state (`Starting`, `Running`, or `Error`) with one-click access to status diagnostics and logs.

## Requirements

Requires the `pkb` CLI binary built with LSP support (`cargo install --path .` from the `mem` repository root).

## Install

From `editors/vscode/`, build and install into VS Code, Antigravity IDE, or another detected VS Code-based editor:

```bash
npm run install-extension
```

Or install a packaged `.vsix` directly:

```bash
code --install-extension mem-vscode-<version>.vsix
antigravity-ide --install-extension mem-vscode-<version>.vsix
```

Note: Antigravity CLI (`agy`) and the Antigravity App do not support custom LSP servers; connect them to the PKB via `pkb mcp` instead.

## Extension Settings

- `mem.lsp.executable`: Path to the `pkb` executable (default: `"pkb"`).
- `mem.lsp.pkbRoot`: Path to the PKB root directory (defaults to a workspace folder containing PKB markers, `$ACA_DATA`, default home-directory candidates, or the workspace fallback). Supports `~` and `$VAR` expansion.
- `mem.lsp.debug`: Enable verbose debug logging in the `Mem PKB LSP` OutputChannel (default: `false`).
- `mem.lsp.trace.server`: Language server communication trace level (`"off"`, `"messages"`, `"verbose"`).

## Commands

- `mem.openReference`: Open a specific PKB reference URI, path, or ID in a permanent editor tab.
- `mem.openReferenceAtCursor`: Open the referenced node under the cursor in a new editor tab.
- `mem.restartServer`: Restart the `pkb lsp` language server process and reload the Markdown Preview index.
- `mem.showVersion`: Display extension version, server status, binary version & path, resolved `pkbRoot`, indexed node count, and last error.
- `mem.showLogs`: Reveal the `Mem PKB LSP` OutputChannel logs.

## Builds & Releases

Extension packaging uses dynamic build-time versioning derived from git commit depth (`git rev-list --count HEAD`) and the base major.minor prefix declared in `package.json`. On every commit to `main` impacting the extension or the Rust language server (`src/**`), GitHub Actions CI automatically compiles and packages `mem-vscode-${BASE_PREFIX}.${REV_COUNT}.vsix` and updates the latest release asset.
