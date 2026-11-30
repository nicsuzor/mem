import * as path from 'path';
import * as fs from 'fs';
import * as os from 'os';
import * as vscode from 'vscode';
import {
  CloseAction,
  ErrorAction,
  ErrorHandlerResult,
  CloseHandlerResult,
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  State,
  TransportKind,
} from 'vscode-languageclient/node';

let client: LanguageClient | undefined;
let outputChannel: vscode.LogOutputChannel | undefined;
let traceOutputChannel: vscode.LogOutputChannel | undefined;
let statusBarItem: vscode.StatusBarItem | undefined;
let previewIndex: PkbPreviewIndex | undefined;
let currentPkbRoot: string = '.';
let currentExecutable: string = 'pkb';
function readLocalPackageVersion(): string {
  try {
    const pkgPath = path.resolve(__dirname, '..', 'package.json');
    if (fs.existsSync(pkgPath)) {
      const data = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
      if (data.version) {
        return String(data.version);
      }
    }
  } catch {
    // fallback
  }
  return '0.1.13';
}
let currentExtVersion: string = readLocalPackageVersion();
let serverStatus: 'stopped' | 'starting' | 'running' | 'error' = 'stopped';
let lastServerError: string | undefined;

const IGNORED_DIRS = new Set([
  '.git',
  'node_modules',
  '.obsidian',
  '.venv',
  'target',
  '.claude',
  '.aops',
]);

function formatLogLine(level: 'INFO' | 'WARN' | 'ERROR' | 'DEBUG', message: string): string {
  return `[${new Date().toISOString()}] [${level}] ${message}`;
}

/**
 * Ensure an OutputChannel implements the LogOutputChannel interface expected by LanguageClient.
 */
function ensureLogOutputChannel(channel: vscode.OutputChannel): vscode.LogOutputChannel {
  const logChan = channel as vscode.LogOutputChannel;
  if (typeof logChan.error !== 'function') {
    logChan.error = (msg: string | Error, ..._args: any[]) => {
      const text = msg instanceof Error ? (msg.message || String(msg)) : String(msg);
      channel.appendLine(formatLogLine('ERROR', text));
    };
  }
  if (typeof logChan.warn !== 'function') {
    logChan.warn = (msg: string, ..._args: any[]) => {
      channel.appendLine(formatLogLine('WARN', String(msg)));
    };
  }
  if (typeof logChan.info !== 'function') {
    logChan.info = (msg: string, ..._args: any[]) => {
      channel.appendLine(formatLogLine('INFO', String(msg)));
    };
  }
  if (typeof logChan.debug !== 'function') {
    logChan.debug = (msg: string, ..._args: any[]) => {
      channel.appendLine(formatLogLine('DEBUG', String(msg)));
    };
  }
  if (typeof logChan.trace !== 'function') {
    logChan.trace = (msg: string, ..._args: any[]) => {
      channel.appendLine(formatLogLine('DEBUG', String(msg)));
    };
  }
  if (logChan.logLevel === undefined) {
    (logChan as any).logLevel = (vscode.LogLevel as any)?.Info ?? 3;
  }
  if (typeof logChan.onDidChangeLogLevel !== 'function') {
    (logChan as any).onDidChangeLogLevel = () => ({ dispose: () => {} });
  }
  return logChan;
}

/**
 * Get or create the primary "Mem PKB LSP" OutputChannel.
 */
export function getOutputChannel(windowObj: typeof vscode.window = vscode.window): vscode.LogOutputChannel {
  if (!outputChannel && typeof windowObj?.createOutputChannel === 'function') {
    try {
      outputChannel = (windowObj as any).createOutputChannel('Mem PKB LSP', { log: true });
    } catch {
      outputChannel = (windowObj as any).createOutputChannel('Mem PKB LSP');
    }
  }
  if (outputChannel) {
    outputChannel = ensureLogOutputChannel(outputChannel);
  } else {
    // Fallback no-op channel if window.createOutputChannel is unavailable
    const lines: string[] = [];
    const fallback = {
      name: 'Mem PKB LSP',
      append: (val: string) => {
        lines.push(val);
      },
      appendLine: (val: string) => {
        lines.push(val);
      },
      replace: (val: string) => {
        lines.length = 0;
        lines.push(val);
      },
      clear: () => {
        lines.length = 0;
      },
      show: () => {},
      hide: () => {},
      dispose: () => {},
    } as unknown as vscode.OutputChannel;
    outputChannel = ensureLogOutputChannel(fallback);
  }
  return outputChannel;
}

/**
 * Get or create the "Mem PKB LSP Trace" OutputChannel.
 */
export function getTraceOutputChannel(
  windowObj: typeof vscode.window = vscode.window
): vscode.LogOutputChannel {
  if (!traceOutputChannel && typeof windowObj?.createOutputChannel === 'function') {
    try {
      traceOutputChannel = (windowObj as any).createOutputChannel('Mem PKB LSP Trace', { log: true });
    } catch {
      traceOutputChannel = (windowObj as any).createOutputChannel('Mem PKB LSP Trace');
    }
  }
  if (traceOutputChannel) {
    traceOutputChannel = ensureLogOutputChannel(traceOutputChannel);
  } else {
    traceOutputChannel = getOutputChannel(windowObj);
  }
  return traceOutputChannel;
}

/**
 * Reset cached OutputChannels (used in unit tests).
 */
export function resetOutputChannelsForTesting(): void {
  outputChannel = undefined;
  traceOutputChannel = undefined;
  lastServerError = undefined;
  serverStatus = 'stopped';
}

export function logInfo(message: string): string {
  const line = formatLogLine('INFO', message);
  getOutputChannel().appendLine(line);
  return line;
}

export function logWarn(message: string): string {
  const line = formatLogLine('WARN', message);
  getOutputChannel().appendLine(line);
  return line;
}

export function logError(message: string, err?: unknown): string {
  let details = message;
  if (err !== undefined && err !== null) {
    if (err instanceof Error) {
      details += `: ${err.message}`;
      if (err.stack) {
        details += `\n${err.stack}`;
      }
    } else {
      details += `: ${String(err)}`;
    }
  }
  const line = formatLogLine('ERROR', details);
  getOutputChannel().appendLine(line);
  return line;
}

export function logDebug(message: string): string {
  const line = formatLogLine('DEBUG', message);
  const debugEnabled = vscode.workspace
    ?.getConfiguration?.('mem.lsp')
    ?.get<boolean>('debug', false);
  if (debugEnabled === true) {
    getOutputChannel().appendLine(line);
  }
  return line;
}

/**
 * Expand `~`, `$VAR`, and `${VAR}` in path strings.
 */
export function expandPathVariables(
  rawPath: string,
  env: NodeJS.ProcessEnv = process.env
): string {
  const home = env.HOME || env.USERPROFILE || os.homedir() || '';
  let expanded = rawPath.trim();
  if (expanded === '~') {
    expanded = home;
  } else if (expanded.startsWith('~/') || expanded.startsWith('~\\')) {
    expanded = path.join(home, expanded.slice(2));
  }
  expanded = expanded.replace(/\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)/g, (_m, g1, g2) => {
    const varName = g1 || g2;
    return env[varName] ?? '';
  });
  return expanded;
}

/**
 * Resolve the `pkb` binary path, logging PATH checks.
 */
export function resolvePkbExecutable(
  configured: string,
  log: (msg: string) => void = logInfo
): string {
  if (configured && configured.trim() !== '' && configured.trim() !== 'pkb') {
    const expanded = expandPathVariables(configured);
    log(`Using configured mem.lsp.executable: ${expanded}`);
    if (!fs.existsSync(expanded)) {
      logWarn(`Configured mem.lsp.executable does not exist on disk: ${expanded}`);
    }
    return expanded;
  }

  const pathEnv = process.env.PATH || '';
  const pathDirs = pathEnv
    .split(path.delimiter)
    .map((d) => d.trim())
    .filter(Boolean);
  const binNames = process.platform === 'win32' ? ['pkb.exe', 'pkb'] : ['pkb'];

  for (const dir of pathDirs) {
    for (const binName of binNames) {
      const candidate = path.join(dir, binName);
      log(`Checking pkb executable candidate on PATH: ${candidate}`);
      if (fs.existsSync(candidate)) {
        log(`Resolved pkb executable on PATH: ${candidate}`);
        return candidate;
      }
    }
  }

  const warnMsg = `Could not find pkb binary on PATH (${pathEnv}); falling back to bare 'pkb'`;
  logWarn(warnMsg);
  if (log !== logInfo) {
    log(`[WARN] ${warnMsg}`);
  }
  return 'pkb';
}

/**
 * Check whether a directory contains standard PKB markers.
 */
export function isLikelyPkbDirectory(dirPath: string): boolean {
  if (!dirPath || !fs.existsSync(dirPath)) {
    return false;
  }
  const markers = ['pkb_vectors.bin', 'tasks', 'notes', 'memories'];
  for (const marker of markers) {
    if (fs.existsSync(path.join(dirPath, marker))) {
      return true;
    }
  }
  return false;
}

/**
 * Resolve the PKB root directory with full diagnostic logging:
 * 1. Configured `mem.lsp.pkbRoot` (expanding `~` and `$VAR` / `${VAR}`)
 * 2. Any workspaceFolder that looks like a PKB root (`pkb_vectors.bin`, `tasks`, `notes`, `memories`)
 * 3. `env.ACA_DATA` (expanding `~` and `$VAR` / `${VAR}`)
 * 4. Default candidate directories (`~/brain`, `~/aca-data`) if they exist on disk
 * 5. First workspaceFolder or `.`
 */
export function resolvePkbRoot(
  configured?: string,
  workspaceFolders?: readonly { uri: { fsPath: string } }[],
  env: NodeJS.ProcessEnv = process.env,
  log: (msg: string) => void = logInfo
): string {
  const emitLog = (msg: string) => {
    log(msg);
    if (log !== logInfo) {
      logInfo(msg);
    }
  };

  const validateResolvedRoot = (resolved: string, source: string): string => {
    emitLog(`Resolved pkbRoot (${source}): ${resolved}`);
    if (!fs.existsSync(resolved)) {
      const msg = `Resolved pkbRoot (${source}) does not exist on disk: ${resolved}`;
      logWarn(msg);
      logError(msg);
      if (log !== logInfo) {
        log(`[WARN] ${msg}`);
      }
    }
    return resolved;
  };

  // 1. Configured mem.lsp.pkbRoot
  if (configured && configured.trim().length > 0) {
    const expanded = expandPathVariables(configured, env);
    return validateResolvedRoot(expanded, 'mem.lsp.pkbRoot');
  }

  // 2. Any workspace folder that contains PKB markers
  if (workspaceFolders && workspaceFolders.length > 0) {
    for (const folder of workspaceFolders) {
      const folderPath = folder?.uri?.fsPath;
      if (folderPath && isLikelyPkbDirectory(folderPath)) {
        return validateResolvedRoot(folderPath, 'workspaceFolder PKB marker');
      }
    }
  }

  // 3. ACA_DATA environment variable
  if (env.ACA_DATA && env.ACA_DATA.trim().length > 0) {
    const expanded = expandPathVariables(env.ACA_DATA, env);
    return validateResolvedRoot(expanded, 'ACA_DATA');
  }

  // 4. Default candidate directories (~/brain, ~/aca-data)
  const home = env.HOME || env.USERPROFILE || os.homedir() || '';
  if (home) {
    const candidates = [path.join(home, 'brain'), path.join(home, 'aca-data')];
    for (const cand of candidates) {
      emitLog(`Checking default pkbRoot candidate: ${cand}`);
      if (fs.existsSync(cand)) {
        return validateResolvedRoot(cand, 'default candidate');
      }
    }
  }

  // 5. Fallback to first workspaceFolder or '.'
  const fallback = workspaceFolders?.[0]?.uri?.fsPath || '.';
  return validateResolvedRoot(fallback, 'fallback');
}

export interface PkbPreviewNode {
  id: string;
  label: string;
  type?: string;
  status?: string;
  intent?: string | number;
  weight?: string | number;
  downstreamWeight?: number;
  backlinkCount?: number;
  children?: string[];
  subtasks?: string[];
  tags: string[];
  parent?: string;
  aliases: string[];
  outgoingLinks?: string[];
  bodyExcerpt: string;
  hasMoreBody: boolean;
  absPath: string;
  relPath: string;
}

/**
 * Parse YAML frontmatter and body excerpt from a Markdown file's text.
 */
export function parseMarkdownNode(
  content: string,
  absPath: string,
  pkbRoot: string
): PkbPreviewNode {
  const normalized = content.replace(/\r\n/g, '\n');
  const stem = path.basename(absPath, path.extname(absPath));
  const relPath = path
    .relative(pkbRoot, absPath)
    .split(path.sep)
    .join('/');

  let fmText = '';
  let body = normalized;

  if (normalized.startsWith('---\n')) {
    const endIdx = normalized.indexOf('\n---', 4);
    if (endIdx !== -1) {
      fmText = normalized.slice(4, endIdx);
      const afterFence = normalized.indexOf('\n', endIdx + 4);
      body = afterFence !== -1 ? normalized.slice(afterFence + 1) : '';
    }
  }

  const fields: Record<string, any> = {};
  if (fmText) {
    const lines = fmText.split('\n');
    let currentListKey: string | null = null;
    for (const rawLine of lines) {
      const listMatch = /^\s*-\s+(.+)$/.exec(rawLine);
      if (listMatch && currentListKey) {
        if (!Array.isArray(fields[currentListKey])) {
          fields[currentListKey] = [];
        }
        fields[currentListKey].push(stripYamlQuotes(listMatch[1].trim()));
        continue;
      }

      const kvMatch = /^([A-Za-z0-9_-]+)\s*:\s*(.*)$/.exec(rawLine);
      if (kvMatch) {
        const key = kvMatch[1].trim();
        const valRaw = kvMatch[2].trim();
        if (valRaw === '') {
          currentListKey = key;
          fields[key] = [];
        } else if (valRaw.startsWith('[') && valRaw.endsWith(']') && !valRaw.startsWith('[[')) {
          currentListKey = null;
          const inner = valRaw.slice(1, -1).trim();
          fields[key] = inner
            ? inner
                .split(',')
                .map((s) => stripYamlQuotes(s.trim()))
                .filter(Boolean)
            : [];
        } else {
          currentListKey = null;
          fields[key] = stripYamlQuotes(valRaw);
        }
      }
    }
  }

  const id = String(fields.id || stem).trim();
  const label = String(fields.title || fields.label || stem).trim();
  const type = fields.type ? String(fields.type).trim() : undefined;
  const status = fields.status ? String(fields.status).trim() : undefined;
  const intent =
    fields.intent !== undefined && fields.intent !== ''
      ? fields.intent
      : undefined;
  const weight =
    fields.weight !== undefined && fields.weight !== ''
      ? fields.weight
      : (fields.downstream_weight !== undefined && fields.downstream_weight !== ''
          ? fields.downstream_weight
          : undefined);

  let tags: string[] = [];
  if (Array.isArray(fields.tags)) {
    tags = fields.tags.map((t: any) => String(t).trim().replace(/^#/, '')).filter(Boolean);
  } else if (typeof fields.tags === 'string' && fields.tags.trim()) {
    tags = fields.tags
      .split(/[,\s]+/)
      .map((t: string) => t.trim().replace(/^#/, ''))
      .filter(Boolean);
  }

  let aliases: string[] = [];
  for (const aliasKey of ['aliases', 'alias']) {
    const rawAlias = fields[aliasKey];
    if (Array.isArray(rawAlias)) {
      aliases.push(...rawAlias.map((a: any) => String(a).trim()).filter(Boolean));
    } else if (typeof rawAlias === 'string' && rawAlias.trim()) {
      aliases.push(rawAlias.trim());
    }
  }

  let parent: string | undefined;
  if (fields.parent) {
    parent = String(fields.parent)
      .trim()
      .replace(/^\[\[/, '')
      .replace(/\]\]$/, '')
      .trim();
  }

  const bodyTrimmed = body.trim();
  const bodyLines = bodyTrimmed ? bodyTrimmed.split('\n') : [];
  const bodyExcerpt = bodyLines.slice(0, 12).join('\n');
  const hasMoreBody = bodyLines.length > 12;

  const wikiLinkRe = /\[\[([a-zA-Z0-9_\-\.\/]+)(?:\|[^\]]+)?\]\]/g;
  const outgoingLinks: string[] = [];
  let linkMatch: RegExpExecArray | null;
  while ((linkMatch = wikiLinkRe.exec(body)) !== null) {
    outgoingLinks.push(linkMatch[1].trim());
  }

  return {
    id,
    label,
    type,
    status,
    intent,
    weight,
    tags,
    parent,
    aliases,
    outgoingLinks,
    bodyExcerpt,
    hasMoreBody,
    absPath,
    relPath,
  };
}

function stripYamlQuotes(val: string): string {
  if (val.startsWith("'") && val.endsWith("'") && val.length >= 2) {
    return val.slice(1, -1).replace(/''/g, "'");
  }
  if (val.startsWith('"') && val.endsWith('"') && val.length >= 2) {
    return val.slice(1, -1).replace(/\\([\\"])/g, '$1');
  }
  return val;
}

/**
 * Synchronous in-memory index of PKB Markdown nodes for Markdown Preview rendering.
 */
export class PkbPreviewIndex {
  public pkbRoot: string;
  private nodes: PkbPreviewNode[] = [];
  private byId = new Map<string, PkbPreviewNode>();
  private byLowerKey = new Map<string, PkbPreviewNode>();
  private byAbsPath = new Map<string, PkbPreviewNode>();
  private bareIds = new Set<string>();

  constructor(pkbRoot?: string) {
    this.pkbRoot = pkbRoot || '.';
    if (pkbRoot) {
      this.loadFromDirectory(pkbRoot);
    }
  }

  public get size(): number {
    return this.nodes.length;
  }

  public getNodes(): readonly PkbPreviewNode[] {
    return this.nodes;
  }

  public loadFromDirectory(pkbRoot: string): number {
    this.pkbRoot = pkbRoot;
    this.nodes = [];
    this.byId.clear();
    this.byLowerKey.clear();
    this.byAbsPath.clear();
    this.bareIds.clear();

    if (!pkbRoot || !fs.existsSync(pkbRoot)) {
      logWarn(`PKB preview index skipped: pkbRoot does not exist on disk: ${pkbRoot}`);
      return 0;
    }

    const scanDir = (dir: string) => {
      let entries: fs.Dirent[];
      try {
        entries = fs.readdirSync(dir, { withFileTypes: true });
      } catch (err) {
        logWarn(`Failed reading directory during PKB scan (${dir}): ${err instanceof Error ? err.message : String(err)}`);
        return;
      }

      for (const entry of entries) {
        if (entry.isDirectory()) {
          if (IGNORED_DIRS.has(entry.name)) {
            continue;
          }
          scanDir(path.join(dir, entry.name));
        } else if (entry.isFile() && entry.name.endsWith('.md')) {
          const fullPath = path.join(dir, entry.name);
          try {
            const text = fs.readFileSync(fullPath, 'utf8');
            const node = parseMarkdownNode(text, fullPath, pkbRoot);
            this.indexNode(node);
          } catch (err) {
            logWarn(`Failed indexing markdown file ${fullPath}: ${err instanceof Error ? err.message : String(err)}`);
          }
        }
      }
    };

    scanDir(pkbRoot);
    this.computeGraphRelationships();

    if (this.nodes.length === 0) {
      logWarn(`PKB preview index found 0 markdown nodes in pkbRoot: ${pkbRoot}`);
    } else {
      logInfo(`PKB preview index loaded ${this.nodes.length} nodes from ${pkbRoot}`);
    }

    return this.nodes.length;
  }

  public computeGraphRelationships(): void {
    for (const node of this.nodes) {
      node.backlinkCount = 0;
      node.children = [];
      node.subtasks = [];
    }

    const wikiRe = /\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g;
    for (const node of this.nodes) {
      if (node.parent) {
        const pnode = this.resolve(node.parent);
        if (pnode) {
          if (!pnode.children) pnode.children = [];
          if (!pnode.children.includes(node.id)) {
            pnode.children.push(node.id);
          }
          if (node.type === 'subtask') {
            if (!pnode.subtasks) pnode.subtasks = [];
            if (!pnode.subtasks.includes(node.id)) {
              pnode.subtasks.push(node.id);
            }
          }
        }
      }

      // Count backlinks across full document body
      const links = node.outgoingLinks || [];
      for (const target of links) {
        const targetNode = this.resolve(target);
        if (targetNode) {
          targetNode.backlinkCount = (targetNode.backlinkCount || 0) + 1;
        }
      }
    }
  }

  public indexNode(node: PkbPreviewNode): void {
    this.nodes.push(node);
    this.byAbsPath.set(path.resolve(node.absPath), node);

    const stem = path.basename(node.absPath, '.md');
    const relNoExt = node.relPath.replace(/\.md$/i, '');

    this.byId.set(node.id, node);
    this.byLowerKey.set(node.id.toLowerCase(), node);
    this.bareIds.add(node.id);

    for (const alias of node.aliases) {
      if (!this.byId.has(alias)) {
        this.byId.set(alias, node);
      }
      if (!this.byLowerKey.has(alias.toLowerCase())) {
        this.byLowerKey.set(alias.toLowerCase(), node);
      }
      this.bareIds.add(alias);
    }

    if (!this.byId.has(stem)) {
      this.byId.set(stem, node);
    }
    if (!this.byLowerKey.has(stem.toLowerCase())) {
      this.byLowerKey.set(stem.toLowerCase(), node);
    }
    if (stem.includes('-') || stem.includes('_')) {
      this.bareIds.add(stem);
    }

    this.byId.set(node.relPath, node);
    this.byId.set(relNoExt, node);
    this.byLowerKey.set(node.relPath.toLowerCase(), node);
    this.byLowerKey.set(relNoExt.toLowerCase(), node);
  }

  public hasPath(filePath: string): boolean {
    const resolved = path.resolve(filePath);
    if (this.byAbsPath.has(resolved)) {
      return true;
    }
    const rootResolved = path.resolve(this.pkbRoot);
    return resolved.startsWith(rootResolved + path.sep);
  }

  public getAllNodes(): readonly PkbPreviewNode[] {
    return this.nodes;
  }

  public resolveByPath(filePath: string): PkbPreviewNode | undefined {
    return this.byAbsPath.get(path.resolve(filePath));
  }

  public resolve(rawTarget: string): PkbPreviewNode | undefined {
    if (!rawTarget) {
      return undefined;
    }
    let clean = rawTarget.trim();
    if (clean.startsWith('obsidian://')) {
      try {
        const parsedUrl = new URL(clean);
        const fileParam = parsedUrl.searchParams.get('file');
        if (fileParam) {
          clean = fileParam;
        }
      } catch {
        const match = /[?&]file=([^&#]+)/i.exec(clean);
        if (match) {
          clean = match[1];
        }
      }
    }
    try {
      clean = decodeURIComponent(clean);
    } catch {
      // ignore malformed percent encoding
    }
    if (clean.startsWith('[[') && clean.endsWith(']]')) {
      clean = clean.slice(2, -2).split('|')[0].trim();
    }
    const hashIdx = clean.indexOf('#');
    if (hashIdx !== -1) {
      clean = clean.slice(0, hashIdx).trim();
    }
    clean = clean.replace(/^\.\//, '');
    if (!clean) {
      return undefined;
    }

    const noExt = clean.replace(/\.md$/i, '');

    const exact =
      this.byId.get(clean) ||
      this.byId.get(noExt) ||
      this.byLowerKey.get(clean.toLowerCase()) ||
      this.byLowerKey.get(noExt.toLowerCase());
    if (exact) {
      return exact;
    }

    // Check suffix match on relative paths (e.g. "tasks/task-123.md" or "task-123.md")
    const lowerClean = clean.toLowerCase();
    const lowerNoExt = noExt.toLowerCase();
    for (const node of this.nodes) {
      const relLower = node.relPath.toLowerCase();
      const relNoExtLower = relLower.replace(/\.md$/i, '');
      if (
        relLower === lowerClean ||
        relNoExtLower === lowerNoExt ||
        relLower.endsWith('/' + lowerClean) ||
        relNoExtLower.endsWith('/' + lowerNoExt)
      ) {
        return node;
      }
    }

    return undefined;
  }

  public resolveBareId(token: string): PkbPreviewNode | undefined {
    if (!token || token.length < 3) {
      return undefined;
    }
    if (this.bareIds.has(token)) {
      return this.byId.get(token) || this.byLowerKey.get(token.toLowerCase());
    }
    // Also match tokens with PKB ID structure (contains '_' or '-' and resolves to a node ID/stem)
    if (token.includes('_') || token.includes('-')) {
      const node = this.byId.get(token) || this.byLowerKey.get(token.toLowerCase());
      if (node) {
        return node;
      }
    }
    return undefined;
  }
}

export function reloadIndex(pkbRoot?: string): PkbPreviewIndex {
  const rootToUse = pkbRoot || currentPkbRoot || '.';
  currentPkbRoot = rootToUse;
  if (!previewIndex) {
    previewIndex = new PkbPreviewIndex(rootToUse);
  } else {
    previewIndex.loadFromDirectory(rootToUse);
  }
  updateStatusBar();
  return previewIndex;
}

export function getPreviewIndex(): PkbPreviewIndex {
  if (!previewIndex) {
    previewIndex = new PkbPreviewIndex(currentPkbRoot);
  }
  return previewIndex;
}

export interface PkbInlayHintItem {
  position: { line: number; character: number };
  label: string;
  kind?: number;
  tooltip?: string;
}

export function findFrontmatterEndLine(lines: string[]): number {
  if (lines.length === 0 || lines[0].trim() !== '---') {
    return -1;
  }
  for (let i = 1; i < lines.length; i++) {
    const trimmed = lines[i].trim();
    if (trimmed === '---' || trimmed === '...') {
      return i;
    }
  }
  return -1;
}

export function computeInlayHints(
  documentText: string,
  index: PkbPreviewIndex
): PkbInlayHintItem[] {
  const hints: PkbInlayHintItem[] = [];
  const lines = documentText.split('\n');
  const fmEnd = findFrontmatterEndLine(lines);
  const startLine = fmEnd >= 0 ? fmEnd + 1 : 0;
  const wikiRe = /\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g;

  for (let lineIdx = startLine; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx];
    let match: RegExpExecArray | null;
    wikiRe.lastIndex = 0;
    while ((match = wikiRe.exec(line)) !== null) {
      const fullMatch = match[0];
      const target = match[1].trim();
      const endChar = match.index + fullMatch.length;
      const node = index.resolve(target);
      if (node) {
        const shortTitle =
          node.label.length > 36 ? `${node.label.slice(0, 35)}…` : node.label;
        const statusStr = node.status ? node.status.replace(/_/g, ' ') : undefined;
        const metaParts: string[] = [];
        if (statusStr) {
          metaParts.push(statusStr);
        }
        if (node.weight !== undefined && node.weight !== '') {
          metaParts.push(`w:${node.weight}`);
        } else if (node.intent !== undefined && node.intent !== '') {
          metaParts.push(`intent ${node.intent}`);
        }

        const label =
          metaParts.length > 0
            ? `: ${shortTitle} [${metaParts.join(' · ')}]`
            : `: ${shortTitle}`;

        hints.push({
          position: { line: lineIdx, character: endChar },
          label,
          tooltip: `${node.id}: ${node.label}`,
        });
      }
    }
  }
  return hints;
}

export interface PkbCodeLensItem {
  range: { start: { line: number; character: number }; end: { line: number; character: number } };
  command?: { title: string; command: string; arguments?: any[] };
}

export function computeHeaderCodeLenses(
  documentUri: string,
  documentText: string,
  index: PkbPreviewIndex
): PkbCodeLensItem[] {
  let node: PkbPreviewNode | undefined;
  for (const line of documentText.split('\n')) {
    const trimmed = line.trim();
    if (trimmed.startsWith('id:')) {
      const idVal = trimmed.slice(3).trim().replace(/^['"]|['"]$/g, '');
      if (idVal) {
        node = index.resolve(idVal);
        break;
      }
    }
  }
  if (!node) {
    node = index.resolve(documentUri);
  }
  if (!node) {
    return [];
  }

  const lenses: PkbCodeLensItem[] = [];
  const range = {
    start: { line: 0, character: 0 },
    end: { line: 0, character: 0 },
  };

  // 1. Parent
  let parentTitle = 'Parent: none';
  let parentArgs: any[] | undefined;
  if (node.parent) {
    const parentNode = index.resolve(node.parent);
    if (parentNode) {
      parentTitle = `Parent: ${parentNode.label}`;
      parentArgs = [parentNode.absPath || parentNode.id];
    } else {
      parentTitle = `Parent: ${node.parent}`;
      parentArgs = [node.parent];
    }
  }
  lenses.push({
    range,
    command: {
      title: parentTitle,
      command: parentArgs ? 'mem.openReference' : '',
      arguments: parentArgs,
    },
  });

  // 2. Backlinks
  const backlinks = node.backlinkCount || 0;
  lenses.push({
    range,
    command: {
      title: backlinks === 1 ? '1 backlink' : `${backlinks} backlinks`,
      command: '',
    },
  });

  // 3. Subtasks by status
  const subtaskIds = [...(node.children || []), ...(node.subtasks || [])];
  const uniqueSubtasks = Array.from(new Set(subtaskIds));
  const counts: Record<string, number> = {};
  for (const sid of uniqueSubtasks) {
    const snode = index.resolve(sid);
    const st = snode?.status || 'unknown';
    counts[st] = (counts[st] || 0) + 1;
  }

  let subtaskTitle = 'Subtasks: 0';
  if (Object.keys(counts).length > 0) {
    const order = ['ready', 'in_progress', 'blocked', 'done'];
    const parts: string[] = [];
    for (const key of order) {
      if (counts[key]) {
        parts.push(`${counts[key]} ${key.replace(/_/g, ' ')}`);
      }
    }
    for (const key of Object.keys(counts)) {
      if (!order.includes(key)) {
        parts.push(`${counts[key]} ${key.replace(/_/g, ' ')}`);
      }
    }
    subtaskTitle = `Subtasks: ${parts.join(' · ')}`;
  }
  lenses.push({
    range,
    command: {
      title: subtaskTitle,
      command: 'mem.showSubtree',
      arguments: [node.id],
    },
  });

  // 4. Dispatch action (active PKB tasks only)
  const normalizedStatus = (node.status || '').toLowerCase();
  if (
    isTaskNode(node) &&
    normalizedStatus !== 'done' &&
    normalizedStatus !== 'cancelled' &&
    normalizedStatus !== 'archived'
  ) {
    lenses.push({
      range,
      command: {
        title: 'Dispatch',
        command: 'mem.dispatch',
        arguments: [node.id],
      },
    });
  }

  return lenses;
}

export const SEMANTIC_TOKEN_TYPES = [
  'pkbTaskReady',
  'pkbTaskDone',
  'pkbTaskBlocked',
  'pkbTaskOther',
  'pkbNodeInfo',
  'pkbNodeIndex',
  'pkbNodeChapter',
  'pkbNodeDefault',
  'pkbTaskInProgress',
];

export const SEMANTIC_TOKEN_MODIFIERS = [
  'ready',
  'done',
  'blocked',
  'inProgress',
  'task',
  'info',
  'index',
  'chapter',
];

export interface PkbRawSemanticToken {
  line: number;
  start: number;
  length: number;
  tokenType: number;
  tokenModifiers: number;
}

export function computeSemanticTokens(
  documentText: string,
  index: PkbPreviewIndex
): PkbRawSemanticToken[] {
  const tokens: PkbRawSemanticToken[] = [];
  const lines = documentText.split('\n');
  const wikiRe = /\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g;

  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx];
    let match: RegExpExecArray | null;
    wikiRe.lastIndex = 0;
    while ((match = wikiRe.exec(line)) !== null) {
      const fullMatch = match[0];
      const target = match[1].trim();
      const start = match.index;
      const length = fullMatch.length;
      const node = index.resolve(target);
      if (node) {
        const ntype = node.type || 'task';
        const status = node.status;
        let tokenType = 7; // pkbNodeDefault
        let tokenModifiers = 0;

        if (
          ntype === 'task' ||
          ntype === 'subtask' ||
          ntype === 'epic' ||
          ntype === 'project' ||
          node.id.startsWith('task-')
        ) {
          if (status === 'ready') {
            tokenType = 0;
            tokenModifiers = 1 | 16;
          } else if (status === 'done') {
            tokenType = 1;
            tokenModifiers = 2 | 16;
          } else if (status === 'blocked') {
            tokenType = 2;
            tokenModifiers = 4 | 16;
          } else if (status === 'in_progress') {
            tokenType = 8;
            tokenModifiers = 8 | 16;
          } else {
            tokenType = 3;
            tokenModifiers = 16;
          }
        } else if (['info', 'knowledge', 'reference'].includes(ntype)) {
          tokenType = 4;
          tokenModifiers = 32;
        } else if (['index', 'topic'].includes(ntype)) {
          tokenType = 5;
          tokenModifiers = 64;
        } else if (['chapter', 'spec'].includes(ntype)) {
          tokenType = 6;
          tokenModifiers = 128;
        }

        tokens.push({
          line: lineIdx,
          start,
          length,
          tokenType,
          tokenModifiers,
        });
      }
    }
  }
  return tokens;
}

export const PKB_GUTTER_BADGE_NAMES = [
  'ready',
  'done',
  'blocked',
  'in_progress',
  'queued',
  'inbox',
  'paused',
  'cancelled',
  'task',
] as const;

export type PkbGutterBadgeKind = (typeof PKB_GUTTER_BADGE_NAMES)[number];

export interface PkbGutterBadge {
  line: number;
  taskId: string;
  title: string;
  status?: string;
  weight?: number;
  badge: PkbGutterBadgeKind;
}

export function mapStatusToGutterBadge(status?: string): PkbGutterBadgeKind {
  switch (status?.toLowerCase()) {
    case 'ready':
      return 'ready';
    case 'done':
      return 'done';
    case 'blocked':
      return 'blocked';
    case 'in_progress':
      return 'in_progress';
    case 'queued':
      return 'queued';
    case 'inbox':
      return 'inbox';
    case 'paused':
      return 'paused';
    case 'cancelled':
    case 'failed':
    case 'archived':
      return 'cancelled';
    default:
      return 'task';
  }
}

export function computeGutterBadges(
  documentText: string,
  index: PkbPreviewIndex
): PkbGutterBadge[] {
  const badges: PkbGutterBadge[] = [];
  const lines = documentText.split('\n');
  const fmEnd = findFrontmatterEndLine(lines);
  const startLine = fmEnd >= 0 ? fmEnd + 1 : 0;
  const wikiRe = /\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g;
  const mdLinkRe = /\[([^\]]+)\]\(([^)]+)\)/g;
  const wordRe = /[a-zA-Z0-9_\-\.]+/g;

  const toBadge = (lineIdx: number, node: PkbPreviewNode): PkbGutterBadge | null => {
    if (!isTaskNode(node)) {
      return null;
    }
    return {
      line: lineIdx,
      taskId: node.id,
      title: node.label,
      status: node.status,
      weight: typeof node.weight === 'number' ? node.weight : undefined,
      badge: mapStatusToGutterBadge(node.status),
    };
  };

  for (let lineIdx = startLine; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx];
    let match: RegExpExecArray | null;
    let foundTask: PkbGutterBadge | null = null;

    // 1. Wikilinks [[target]] or [[target|alias]]
    wikiRe.lastIndex = 0;
    while ((match = wikiRe.exec(line)) !== null) {
      const node = index.resolve(match[1].trim());
      if (node) {
        foundTask = toBadge(lineIdx, node);
        if (foundTask) break;
      }
    }

    // 2. Markdown links [label](target)
    if (!foundTask) {
      mdLinkRe.lastIndex = 0;
      while ((match = mdLinkRe.exec(line)) !== null) {
        const rawTarget = match[2].trim();
        if (
          !rawTarget.startsWith('http://') &&
          !rawTarget.startsWith('https://') &&
          !rawTarget.startsWith('mailto:') &&
          !rawTarget.startsWith('#')
        ) {
          const node = index.resolve(rawTarget);
          if (node) {
            foundTask = toBadge(lineIdx, node);
            if (foundTask) break;
          }
        }
      }
    }

    // 3. Bare PKB IDs
    if (!foundTask) {
      wordRe.lastIndex = 0;
      while ((match = wordRe.exec(line)) !== null) {
        let word = match[0];
        while (
          word.endsWith('.') ||
          word.endsWith(',') ||
          word.endsWith(';') ||
          word.endsWith(':')
        ) {
          word = word.slice(0, -1);
        }
        if (!word) continue;
        const node = index.resolveBareId(word);
        if (node) {
          foundTask = toBadge(lineIdx, node);
          if (foundTask) break;
        }
      }
    }

    if (foundTask) {
      badges.push(foundTask);
    }
  }

  return badges;
}

export function applyGutterBadges(
  editor: vscode.TextEditor,
  badges: Array<{ line: number; badge?: string; title?: string; status?: string; [key: string]: any }>,
  decorationTypes: Record<string, vscode.TextEditorDecorationType>
): void {
  if (!editor || !editor.document) {
    return;
  }
  const grouped: Record<string, vscode.DecorationOptions[]> = {};
  for (const name of PKB_GUTTER_BADGE_NAMES) {
    grouped[name] = [];
  }

  for (const b of badges) {
    const line = typeof b.line === 'number' ? b.line : 0;
    const range = new vscode.Range(line, 0, line, 0);
    const badgeKey = b.badge && grouped[b.badge] ? b.badge : 'task';
    const rawStatus = b.status || (b.badge && b.badge !== 'task' ? b.badge : undefined);
    const statusLabel = rawStatus ? rawStatus.replace(/_/g, ' ') : undefined;
    const hoverText = b.title
      ? statusLabel
        ? `${b.title} · ${statusLabel}`
        : b.title
      : undefined;
    if (hoverText) {
      grouped[badgeKey].push({
        range,
        hoverMessage: new vscode.MarkdownString(hoverText),
      });
    } else {
      grouped[badgeKey].push({ range });
    }
  }

  for (const [badgeKey, decType] of Object.entries(decorationTypes)) {
    if (decType && typeof editor.setDecorations === 'function') {
      editor.setDecorations(decType, grouped[badgeKey] || []);
    }
  }
}

export function updateEditorGutterBadges(
  editor: vscode.TextEditor,
  index: PkbPreviewIndex,
  decorationTypes: Record<string, vscode.TextEditorDecorationType>
): void {
  if (!editor || !editor.document) {
    return;
  }
  const text = editor.document.getText();
  const badges = computeGutterBadges(text, index);
  applyGutterBadges(editor, badges, decorationTypes);
}

/**
 * Compute clickable document links for all PKB link references in markdown text:
 * 1. Wikilinks [[target]] or [[target|alias]]
 * 2. Markdown links [label](target) targeting PKB nodes or Obsidian URIs
 * 3. Obsidian URIs in text (obsidian://open?vault=...&file=...)
 * 4. Bare PKB node IDs matching indexed nodes
 */
export function computeDocumentLinks(
  documentText: string,
  index: PkbPreviewIndex
): vscode.DocumentLink[] {
  const links: vscode.DocumentLink[] = [];
  const lines = documentText.split('\n');

  const wikiRe = /\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g;
  const mdLinkRe = /\[([^\]]+)\]\(([^)]+)\)/g;
  const obsidianRe = /obsidian:\/\/[^\s\)\>\]]+/g;
  const wordRe = /[a-zA-Z0-9_\-\.]+/g;

  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx];
    const occupiedRanges: { start: number; end: number }[] = [];

    const isOccupied = (start: number, end: number): boolean => {
      return occupiedRanges.some((r) => start < r.end && end > r.start);
    };

    // 1. Wikilinks [[target]] or [[target|alias]]
    wikiRe.lastIndex = 0;
    let match: RegExpExecArray | null;
    while ((match = wikiRe.exec(line)) !== null) {
      const start = match.index;
      const end = match.index + match[0].length;
      const target = match[1].trim();
      const node = index.resolve(target);
      if (node) {
        occupiedRanges.push({ start, end });
        const range = new vscode.Range(lineIdx, start, lineIdx, end);
        const link = new vscode.DocumentLink(range, vscode.Uri.file(node.absPath));
        link.tooltip = `Open PKB note: ${node.label} (${node.id})`;
        links.push(link);
      }
    }

    // 2. Standard markdown links [label](target) targeting PKB nodes or Obsidian URIs
    mdLinkRe.lastIndex = 0;
    while ((match = mdLinkRe.exec(line)) !== null) {
      const start = match.index;
      const end = match.index + match[0].length;
      if (isOccupied(start, end)) {
        continue;
      }
      const rawTarget = match[2].trim();
      if (
        !rawTarget.startsWith('http://') &&
        !rawTarget.startsWith('https://') &&
        !rawTarget.startsWith('mailto:') &&
        !rawTarget.startsWith('#')
      ) {
        const node = index.resolve(rawTarget);
        if (node) {
          occupiedRanges.push({ start, end });
          const range = new vscode.Range(lineIdx, start, lineIdx, end);
          const link = new vscode.DocumentLink(range, vscode.Uri.file(node.absPath));
          link.tooltip = `Open PKB note: ${node.label} (${node.id})`;
          links.push(link);
        }
      }
    }

    // 3. Obsidian URIs in text: obsidian://open?...
    obsidianRe.lastIndex = 0;
    while ((match = obsidianRe.exec(line)) !== null) {
      const start = match.index;
      const end = match.index + match[0].length;
      if (isOccupied(start, end)) {
        continue;
      }
      const rawUri = match[0];
      const node = index.resolve(rawUri);
      if (node) {
        occupiedRanges.push({ start, end });
        const range = new vscode.Range(lineIdx, start, lineIdx, end);
        const link = new vscode.DocumentLink(range, vscode.Uri.file(node.absPath));
        link.tooltip = `Open PKB note: ${node.label} (${node.id})`;
        links.push(link);
      }
    }

    // 4. Bare PKB node IDs in text
    wordRe.lastIndex = 0;
    while ((match = wordRe.exec(line)) !== null) {
      let word = match[0];
      const start = match.index;
      let end = match.index + word.length;
      while (
        word.endsWith('.') ||
        word.endsWith(',') ||
        word.endsWith(';') ||
        word.endsWith(':')
      ) {
        word = word.slice(0, -1);
        end -= 1;
      }
      if (!word || isOccupied(start, end)) {
        continue;
      }
      const node = index.resolveBareId(word);
      if (node) {
        occupiedRanges.push({ start, end });
        const range = new vscode.Range(lineIdx, start, lineIdx, end);
        const link = new vscode.DocumentLink(range, vscode.Uri.file(node.absPath));
        link.tooltip = `Open PKB note: ${node.label} (${node.id})`;
        links.push(link);
      }
    }
  }

  return links;
}

export class PkbDocumentLinkProvider implements vscode.DocumentLinkProvider {
  private customIndex?: PkbPreviewIndex;

  constructor(index?: PkbPreviewIndex) {
    this.customIndex = index;
  }

  public provideDocumentLinks(
    document: vscode.TextDocument,
    _token?: vscode.CancellationToken
  ): vscode.DocumentLink[] {
    const idx = this.customIndex || getPreviewIndex();
    return computeDocumentLinks(document.getText(), idx);
  }
}


function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

export function typeCodicon(nodeType?: string): string {
  switch (nodeType?.toLowerCase()) {
    case 'task':
    case 'subtask':
      return '$(checklist)';
    case 'note':
      return '$(note)';
    case 'knowledge':
    case 'doc':
    case 'reference':
      return '$(book)';
    case 'memory':
      return '$(history)';
    case 'project':
    case 'epic':
      return '$(project)';
    case 'pr':
      return '$(git-pull-request)';
    case 'spec':
    case 'template':
      return '$(file-code)';
    default:
      return '$(symbol-misc)';
  }
}

export function statusCodicon(status?: string): string {
  switch (status?.toLowerCase()) {
    case 'ready':
      return '$(play)';
    case 'in_progress':
      return '$(sync~spin)';
    case 'blocked':
      return '$(circle-slash)';
    case 'done':
      return '$(check)';
    case 'review':
      return '$(eye)';
    case 'paused':
      return '$(debug-pause)';
    case 'inbox':
    case 'queued':
      return '$(inbox)';
    case 'cancelled':
    case 'failed':
      return '$(close)';
    default:
      return '$(circle-outline)';
  }
}

export function formatBodyMicroHeadersHtml(body: string): string {
  const lines = body.split('\n');
  const outLines: string[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (trimmed.startsWith('#')) {
      const hashes = trimmed.match(/^#+/)?.[0]?.length || 0;
      if (hashes > 0 && trimmed.charAt(hashes) === ' ') {
        const headingText = trimmed.slice(hashes).trim();
        const microHeader = `<strong>${escapeHtml(headingText)}:</strong>`;

        let nextIdx = i + 1;
        while (nextIdx < lines.length && lines[nextIdx].trim() === '') {
          nextIdx++;
        }

        if (nextIdx < lines.length) {
          const nextTrimmed = lines[nextIdx].trim();
          const isBlock =
            nextTrimmed.startsWith('-') ||
            nextTrimmed.startsWith('*') ||
            nextTrimmed.startsWith('+') ||
            nextTrimmed.startsWith('>') ||
            nextTrimmed.startsWith('```') ||
            /^\d+\.\s/.test(nextTrimmed);

          if (isBlock) {
            outLines.push(microHeader);
            i = nextIdx;
            continue;
          } else if (!nextTrimmed.startsWith('#')) {
            outLines.push(`${microHeader} ${escapeHtml(nextTrimmed)}`);
            i = nextIdx + 1;
            continue;
          }
        }

        outLines.push(microHeader);
        i = nextIdx;
        continue;
      }
    }

    if (trimmed === '') {
      if (outLines.length > 0 && outLines[outLines.length - 1] !== '') {
        outLines.push('');
      }
    } else {
      outLines.push(escapeHtml(line));
    }
    i++;
  }

  return outLines.join('\n');
}

export function collectDescendants(
  rootId: string,
  index?: PkbPreviewIndex
): PkbPreviewNode[] {
  if (!index) return [];
  const allNodes = index.getAllNodes();
  const descendants: PkbPreviewNode[] = [];
  const queue: string[] = [rootId];
  const visited = new Set<string>([rootId]);

  while (queue.length > 0) {
    const parentId = queue.shift()!;
    for (const node of allNodes) {
      if (node.parent === parentId && !visited.has(node.id)) {
        visited.add(node.id);
        descendants.push(node);
        queue.push(node.id);
      }
    }
  }
  return descendants;
}

export interface SubtreeEntry {
  node: PkbPreviewNode;
  depth: number;
  prefix: string;
}

export function collectSubtreeEntries(
  rootId: string,
  index?: PkbPreviewIndex
): SubtreeEntry[] {
  if (!index) return [];
  const allNodes = index.getAllNodes();
  const entries: SubtreeEntry[] = [];
  const visited = new Set<string>([rootId]);

  const walk = (parentId: string, depth: number, ancestorPrefix: string) => {
    const children = allNodes.filter((n) => n.parent === parentId && !visited.has(n.id));
    children.forEach((child, idx) => {
      visited.add(child.id);
      const isLast = idx === children.length - 1;
      const connector = isLast ? '└─ ' : '├─ ';
      const prefix = `${ancestorPrefix}${connector}`;
      entries.push({ node: child, depth, prefix });
      const nextAncestorPrefix = `${ancestorPrefix}${isLast ? '   ' : '│  '}`;
      walk(child.id, depth + 1, nextAncestorPrefix);
    });
  };

  walk(rootId, 0, '');
  return entries;
}

export function renderSubtreeText(
  rootId: string,
  index?: PkbPreviewIndex
): string {
  if (!index) return `Subtree for ${rootId}`;
  const rootNode = index.resolve(rootId);
  const rootLabel = rootNode ? `${rootNode.label} (${rootNode.id})` : rootId;
  const lines: string[] = [rootLabel];

  function printBranch(parentId: string, prefix: string) {
    const children = index!.getAllNodes().filter((n) => n.parent === parentId);
    children.forEach((child, idx) => {
      const isLast = idx === children.length - 1;
      const marker = isLast ? '└── ' : '├── ';
      const statusStr = child.status ? ` [${child.status}]` : '';
      lines.push(`${prefix}${marker}${child.label} (${child.id})${statusStr}`);
      const nextPrefix = prefix + (isLast ? '    ' : '│   ');
      printBranch(child.id, nextPrefix);
    });
  }

  printBranch(rootId, '');
  return lines.join('\n');
}

/**
 * Determine if a node represents an actionable task item.
 */
export function isTaskNode(node: PkbPreviewNode): boolean {
  const t = node.type?.toLowerCase();
  if (t === 'task' || t === 'subtask' || t === 'learn' || t === 'pr' || t === 'epic' || t === 'project') {
    return true;
  }
  if (node.id.startsWith('task-')) {
    return true;
  }
  if (node.status && t !== 'note' && t !== 'knowledge' && t !== 'doc') {
    return true;
  }
  return false;
}

/**
 * Update or insert the status field in Markdown frontmatter cleanly without corrupting
 * document body or other frontmatter keys.
 */
export function updateFrontmatterStatusInContent(content: string, newStatus: string): string {
  const isCrlf = content.includes('\r\n');
  const normalized = content.replace(/\r\n/g, '\n');
  let result: string;

  if (normalized.startsWith('---\n')) {
    const endIdx = normalized.indexOf('\n---', 4);
    if (endIdx !== -1) {
      const frontmatter = normalized.slice(4, endIdx);
      const remainder = normalized.slice(endIdx);
      const lines = frontmatter.split('\n');
      let statusFound = false;
      const updatedLines = lines.map((line) => {
        if (/^\s*status\s*:\s*.*$/.test(line)) {
          statusFound = true;
          const match = /^(\s*status\s*:\s*)/.exec(line);
          const prefix = match ? match[1] : 'status: ';
          return `${prefix}${newStatus}`;
        }
        return line;
      });
      if (!statusFound) {
        updatedLines.push(`status: ${newStatus}`);
      }
      result = `---\n${updatedLines.join('\n')}${remainder}`;
    } else {
      result = `---\nstatus: ${newStatus}\n---\n\n${normalized}`;
    }
  } else {
    result = `---\nstatus: ${newStatus}\n---\n\n${normalized}`;
  }

  return isCrlf ? result.replace(/\n/g, '\r\n') : result;
}

/**
 * Mutate a task node's status field on disk with atomic write and preview index reload.
 */
export async function updateTaskStatus(
  taskIdOrPath: string,
  newStatus: string
): Promise<{ success: boolean; filePath?: string; previousStatus?: string; error?: string }> {
  try {
    let resolvedPath: string | undefined;
    let previousStatus: string | undefined;

    // 1. Try resolving via previewIndex
    const index = getPreviewIndex();
    const node = index.resolve(taskIdOrPath) || index.resolveBareId(taskIdOrPath);
    if (node) {
      resolvedPath = node.absPath;
      previousStatus = node.status;
    } else if (fs.existsSync(taskIdOrPath)) {
      resolvedPath = path.resolve(taskIdOrPath);
    } else if (currentPkbRoot) {
      const cand = path.resolve(currentPkbRoot, taskIdOrPath);
      if (fs.existsSync(cand)) {
        resolvedPath = cand;
      }
    }

    if (!resolvedPath || !fs.existsSync(resolvedPath)) {
      const err = `Could not resolve task file for: ${taskIdOrPath}`;
      logWarn(err);
      return { success: false, error: err };
    }

    // Read current content from disk
    const rawContent = await fs.promises.readFile(resolvedPath, 'utf8');
    const updatedContent = updateFrontmatterStatusInContent(rawContent, newStatus);

    // Atomic write to disk: write to temp file then rename
    const tmpPath = `${resolvedPath}.${Date.now()}.${Math.random().toString(36).slice(2)}.tmp`;
    await fs.promises.writeFile(tmpPath, updatedContent, 'utf8');
    await fs.promises.rename(tmpPath, resolvedPath);

    // If file is open in a VS Code text document/editor, update in-memory model
    if (vscode.workspace && Array.isArray(vscode.workspace.textDocuments)) {
      const openDoc = vscode.workspace.textDocuments.find(
        (doc: any) => doc?.uri?.fsPath === resolvedPath || doc?.fileName === resolvedPath
      );
      if (openDoc && typeof vscode.workspace.applyEdit === 'function' && typeof vscode.WorkspaceEdit === 'function') {
        const fullRange = new vscode.Range(0, 0, openDoc.lineCount || 100000, 0);
        const edit = new vscode.WorkspaceEdit();
        edit.replace(openDoc.uri, fullRange, updatedContent);
        await vscode.workspace.applyEdit(edit);
        if (typeof openDoc.save === 'function') {
          await openDoc.save();
        }
      }
    }

    // Refresh preview index immediately
    reloadIndex(currentPkbRoot);

    logInfo(`Updated task ${taskIdOrPath} status to "${newStatus}" in ${resolvedPath}`);
    return { success: true, filePath: resolvedPath, previousStatus };
  } catch (err: any) {
    const errorMsg = `Failed to update task status for ${taskIdOrPath}: ${err?.message || String(err)}`;
    logError(errorMsg, err);
    return { success: false, error: errorMsg };
  }
}

export interface QuickActionDef {
  command: string;
  cls: string;
  label: string;
  iconSvg: string;
}

const ACTION_ICONS: Record<string, string> = {
  done: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.2 8.4l3 3 6.6-6.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  start: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><path d="M5 3.5l7.5 4.5L5 12.5z" fill="currentColor"/></svg>',
  ready: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" stroke-width="1.6"/><circle cx="8" cy="8" r="2.2" fill="currentColor"/></svg>',
  queue: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><rect x="2.5" y="3" width="11" height="10" rx="1.8" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M2.8 9.2h2.7l1 1.5h3l1-1.5h2.7" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/></svg>',
  pause: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><rect x="4.5" y="3.5" width="2.4" height="9" rx="0.8" fill="currentColor"/><rect x="9.1" y="3.5" width="2.4" height="9" rx="0.8" fill="currentColor"/></svg>',
  cancel: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><path d="M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/></svg>',
  open: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><path d="M9.5 3H13v3.5M13 3L7.5 8.5M11.5 9.2V12.5A1 1 0 0 1 10.5 13.5H3.5A1 1 0 0 1 2.5 12.5V5.5A1 1 0 0 1 3.5 4.5H6.8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  subtree: '<svg class="mem-pkb-action-icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><circle cx="4" cy="4" r="1.6" fill="currentColor"/><circle cx="12" cy="8" r="1.6" fill="currentColor"/><circle cx="12" cy="12.5" r="1.6" fill="currentColor"/><path d="M4 5.6V12.5h6.4M4 8h6.4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>',
};

const QUICK_ACTION_CATALOG: Record<string, QuickActionDef> = {
  done: { command: 'mem.completeTask', cls: 'done', label: 'Done', iconSvg: ACTION_ICONS.done },
  ready: { command: 'mem.readyTask', cls: 'ready', label: 'Ready', iconSvg: ACTION_ICONS.ready },
  queue: { command: 'mem.queueTask', cls: 'queue', label: 'Queue', iconSvg: ACTION_ICONS.queue },
  pause: { command: 'mem.pauseTask', cls: 'pause', label: 'Pause', iconSvg: ACTION_ICONS.pause },
  cancel: { command: 'mem.cancelTask', cls: 'cancel', label: 'Cancel', iconSvg: ACTION_ICONS.cancel },
  start: { command: 'mem.startTask', cls: 'start', label: 'Start', iconSvg: ACTION_ICONS.start },
  open: { command: 'mem.openReference', cls: 'open', label: 'Open', iconSvg: ACTION_ICONS.open },
  subtree: { command: 'mem.showSubtree', cls: 'subtree', label: 'Subtree', iconSvg: ACTION_ICONS.subtree },
};

export function getQuickActionsForNode(node: PkbPreviewNode): {
  mutations: QuickActionDef[];
  utilities: QuickActionDef[];
} {
  const utilities: QuickActionDef[] = [QUICK_ACTION_CATALOG.open, QUICK_ACTION_CATALOG.subtree];
  if (!isTaskNode(node)) {
    return { mutations: [], utilities };
  }

  const st = (node.status || '').toLowerCase();
  let mutationKeys: string[];
  if (st === 'done' || st === 'cancelled') {
    mutationKeys = ['ready', 'queue'];
  } else if (st === 'in_progress') {
    mutationKeys = ['done', 'pause', 'ready', 'cancel'];
  } else if (st === 'paused') {
    mutationKeys = ['start', 'ready', 'done', 'cancel'];
  } else if (st === 'queued') {
    mutationKeys = ['done', 'start', 'ready', 'cancel'];
  } else if (st === 'ready') {
    mutationKeys = ['done', 'start', 'queue', 'pause', 'cancel'];
  } else {
    mutationKeys = ['done', 'ready', 'queue', 'start', 'cancel'];
  }

  return {
    mutations: mutationKeys.map((k) => QUICK_ACTION_CATALOG[k]),
    utilities,
  };
}

function formatInlineHoverMarkdown(rawText: string, index?: PkbPreviewIndex): string {
  const slots: string[] = [];
  const hold = (html: string): string => {
    const token = `\u0001H${slots.length}H\u0001`;
    slots.push(html);
    return token;
  };

  let working = rawText.replace(/`([^`\n]+)`/g, (_m, code) =>
    hold(`<code>${escapeHtml(code)}</code>`)
  );

  working = working.replace(/\[\[([^\]|\n]+)(?:\|([^\]\n]+))?\]\]/g, (_m, rawTarget, rawAlias) => {
    const target = String(rawTarget).trim();
    const alias = rawAlias !== undefined ? String(rawAlias).trim() : undefined;
    const resolved = !alias ? index?.resolve(target) : undefined;
    const display = alias || resolved?.label || target;
    return hold(`<span class="mem-pkb-body-ref">${escapeHtml(display)}</span>`);
  });

  working = escapeHtml(working);
  working = working.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  working = working.replace(/(^|[^\*])\*([^*\n]+)\*(?!\*)/g, '$1<em>$2</em>');

  return working.replace(/\u0001H(\d+)H\u0001/g, (_m, idxStr) => slots[Number(idxStr)] ?? '');
}

export function formatHoverBodyHtml(body: string, index?: PkbPreviewIndex): string {
  const lines = body.split('\n');
  const outLines: string[] = [];
  let i = 0;

  const formatLine = (line: string): string => {
    const bulletMatch = /^\s*[-*+]\s+(.+)$/.exec(line);
    if (bulletMatch) {
      return `<span class="mem-pkb-body-bullet"><span class="mem-pkb-bullet-dot">•</span> ${formatInlineHoverMarkdown(bulletMatch[1], index)}</span>`;
    }
    return formatInlineHoverMarkdown(line, index);
  };

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (trimmed.startsWith('#')) {
      const hashes = trimmed.match(/^#+/)?.[0]?.length || 0;
      if (hashes > 0 && trimmed.charAt(hashes) === ' ') {
        const headingText = trimmed.slice(hashes).trim();
        const microHeader = `<strong>${escapeHtml(headingText)}:</strong>`;

        let nextIdx = i + 1;
        while (nextIdx < lines.length && lines[nextIdx].trim() === '') {
          nextIdx++;
        }

        if (nextIdx < lines.length) {
          const nextTrimmed = lines[nextIdx].trim();
          const isBlock =
            nextTrimmed.startsWith('-') ||
            nextTrimmed.startsWith('*') ||
            nextTrimmed.startsWith('+') ||
            nextTrimmed.startsWith('>') ||
            nextTrimmed.startsWith('```') ||
            /^\d+\.\s/.test(nextTrimmed);

          if (isBlock) {
            outLines.push(microHeader);
            i = nextIdx;
            continue;
          } else if (!nextTrimmed.startsWith('#')) {
            outLines.push(`${microHeader} ${formatInlineHoverMarkdown(nextTrimmed, index)}`);
            i = nextIdx + 1;
            continue;
          }
        }

        outLines.push(microHeader);
        i = nextIdx;
        continue;
      }
    }

    if (trimmed === '') {
      if (outLines.length > 0 && outLines[outLines.length - 1] !== '') {
        outLines.push('');
      }
    } else {
      outLines.push(formatLine(line));
    }
    i++;
  }

  return outLines.join('\n');
}

export function formatPlainTooltip(node: PkbPreviewNode, index?: PkbPreviewIndex): string {
  const lines: string[] = [`${node.label} (${node.id})`];
  const meta: string[] = [];
  if (node.type) meta.push(node.type);
  if (node.status) meta.push(node.status.replace(/_/g, ' '));
  if (node.intent !== undefined) meta.push(`intent ${node.intent}`);
  if (node.tags.length > 0) {
    meta.push(node.tags.map((t) => `#${t}`).join(' '));
  }
  if (meta.length > 0) lines.push(meta.join(' · '));
  if (node.parent) {
    const parentNode = index?.resolve(node.parent);
    const parentTitle = parentNode ? parentNode.label : node.parent;
    lines.push(`Parent: ${parentTitle}`);
  }
  if (node.bodyExcerpt) {
    lines.push('');
    lines.push(node.bodyExcerpt);
  }
  const { mutations, utilities } = getQuickActionsForNode(node);
  const actionLabels = [...mutations, ...utilities].map((a) => a.label);
  lines.push('');
  lines.push(`Actions: ${actionLabels.join(', ')}`);
  return lines.join('\n');
}

export function renderHoverCardHtml(
  node: PkbPreviewNode,
  index?: PkbPreviewIndex
): string {
  const parts: string[] = [];
  parts.push(
    `<span class="mem-pkb-hover-header">` +
      `<span class="mem-pkb-hover-title">${escapeHtml(node.label)}</span>` +
      `<code class="mem-pkb-hover-id">${escapeHtml(node.id)}</code>` +
      `</span>`
  );

  // Top Quick Actions Bar: status-filtered mutations + utility actions
  const encId = encodeURIComponent(JSON.stringify([node.id]));
  const { mutations, utilities } = getQuickActionsForNode(node);
  const renderBtn = (a: QuickActionDef) =>
    `<a href="command:${a.command}?${encId}" class="mem-pkb-action-btn ${a.cls}">${a.iconSvg}<span>${escapeHtml(a.label)}</span></a>`;

  const actionGroups: string[] = [];
  if (mutations.length > 0) {
    actionGroups.push(
      `<span class="mem-pkb-action-group mem-pkb-action-mutations">${mutations.map(renderBtn).join('')}</span>`
    );
  }
  actionGroups.push(
    `<span class="mem-pkb-action-group mem-pkb-action-utilities">${utilities.map(renderBtn).join('')}</span>`
  );

  parts.push(
    `<span class="mem-pkb-hover-top-actions">${actionGroups.join('')}</span>`
  );

  const metaBadges: string[] = [];
  if (node.type) {
    metaBadges.push(
      `<span class="mem-pkb-hover-badge">${escapeHtml(node.type)}</span>`
    );
  }
  if (node.status) {
    const statusClass = node.status.toLowerCase().replace(/[^a-z0-9]+/g, '-');
    const statusDisplay = node.status.replace(/_/g, ' ');
    metaBadges.push(
      `<span class="mem-pkb-hover-badge mem-pkb-status-badge status-${escapeHtml(statusClass)}">${escapeHtml(statusDisplay)}</span>`
    );
  }
  if (node.intent !== undefined && node.intent !== null) {
    metaBadges.push(
      `<span class="mem-pkb-hover-badge">intent ${escapeHtml(String(node.intent))}</span>`
    );
  }
  if (metaBadges.length > 0) {
    parts.push(`<span class="mem-pkb-hover-meta">${metaBadges.join('')}</span>`);
  }

  if (node.tags && node.tags.length > 0) {
    const tagSpans = node.tags
      .map((t) => `<span class="mem-pkb-hover-tag">#${escapeHtml(t)}</span>`)
      .join('');
    parts.push(`<span class="mem-pkb-hover-tags">${tagSpans}</span>`);
  }

  if (node.parent) {
    let parentTitle = node.parent;
    let encParentId = encodeURIComponent(JSON.stringify([node.parent]));
    let parentUri = '#';
    if (index) {
      const parentNode = index.resolve(node.parent);
      if (parentNode) {
        parentTitle = parentNode.label;
        encParentId = encodeURIComponent(JSON.stringify([parentNode.id]));
        parentUri = `file://${parentNode.absPath}`;
      }
    }
    parts.push(
      `<span class="mem-pkb-hover-parent"><span class="mem-pkb-parent-prefix">Parent:</span> <a class="mem-pkb-parent-link" href="command:mem.openReference?${encParentId}" data-parent-uri="${escapeHtml(parentUri)}">${escapeHtml(parentTitle)}</a></span>`
    );
  }

  if (node.bodyExcerpt) {
    const suffix = node.hasMoreBody ? '\n...' : '';
    const compactBody = formatHoverBodyHtml(node.bodyExcerpt + suffix, index);
    parts.push(`<span class="mem-pkb-hover-body">${compactBody}</span>`);
  }

  return `<span class="mem-pkb-hover-card">${parts.join('')}</span>`;
}

function renderResolvedRefAnchor(
  node: PkbPreviewNode,
  displayHtml: string,
  index?: PkbPreviewIndex,
  options?: { monospace?: boolean }
): string {
  const fileUri = `file://${node.absPath}`;
  const encId = encodeURIComponent(JSON.stringify([node.id]));
  const tooltip = formatPlainTooltip(node, index);
  const hoverCard = renderHoverCardHtml(node, index);
  const monoClass = options?.monospace ? ' mem-pkb-ref-mono' : '';
  const statusSlug = node.status ? node.status.toLowerCase().replace(/[^a-z0-9]+/g, '-') : '';
  const linkStatusClass = statusSlug ? ` mem-pkb-ref-${escapeHtml(statusSlug)}` : '';
  return (
    `<span class="mem-pkb-ref-wrapper mem-pkb-ref${monoClass}" ` +
    `data-pkb-id="${escapeHtml(node.id)}" ` +
    `data-pkb-path="${escapeHtml(node.absPath)}" ` +
    `data-pkb-uri="${escapeHtml(fileUri)}">` +
    `<a class="mem-pkb-ref-link${linkStatusClass}" href="command:mem.openReference?${encId}" ` +
    `data-file-uri="${escapeHtml(fileUri)}" ` +
    `aria-label="${escapeHtml(tooltip)}">` +
    `<span class="mem-pkb-ref-label">${displayHtml}</span>` +
    `</a>` +
    `${hoverCard}` +
    `</span>`
  );
}

function renderUnresolvedRefAnchor(
  target: string,
  displayText: string,
  pkbRoot: string,
  options?: { monospace?: boolean }
): string {
  const diag = `Unresolved PKB reference: ${target} (pkbRoot: ${pkbRoot})`;
  const monoClass = options?.monospace ? ' mem-pkb-ref-mono' : '';
  const card =
    `<span class="mem-pkb-hover-card">` +
    `<span class="mem-pkb-hover-header">` +
    `<span class="mem-pkb-hover-title">Unresolved PKB Reference</span>` +
    `<code class="mem-pkb-hover-id">${escapeHtml(target)}</code>` +
    `</span>` +
    `<span class="mem-pkb-hover-body">Target node <code>${escapeHtml(target)}</code> was not found in PKB root: <code>${escapeHtml(pkbRoot)}</code></span>` +
    `</span>`;
  return (
    `<span class="mem-pkb-ref-wrapper mem-pkb-ref mem-pkb-unresolved${monoClass}" ` +
    `data-pkb-id="${escapeHtml(target)}" ` +
    `data-pkb-unresolved="true" ` +
    `aria-label="${escapeHtml(diag)}">` +
    `<span class="mem-pkb-ref-label">${escapeHtml(displayText)}</span>` +
    `${card}` +
    `</span>`
  );
}

/**
 * Transform rendered HTML (from markdown-it or basic markdown renderer) to enrich:
 * 1. Standard markdown links `<a href="target">label</a>` whose target resolves in PkbPreviewIndex
 * 2. Inline `<code>[[...]]</code>` and `<code>bare_pkb_id</code>`
 * 3. Wikilinks `[[target]]` and `[[target|alias]]` in text
 * 4. Bare PKB IDs in text
 */
export function transformPreviewHtml(html: string, index: PkbPreviewIndex): string {
  const placeholders: string[] = [];
  const savePlaceholder = (replacement: string): string => {
    const token = `\u0000MEMPKB_${placeholders.length}_\u0000`;
    placeholders.push(replacement);
    return token;
  };

  // Protect <pre>...</pre>, <script>...</script>, <style>...</style> blocks
  let working = html.replace(
    /<(pre|script|style)\b[^>]*>[\s\S]*?<\/\1>/gi,
    (match) => savePlaceholder(match)
  );

  // 1. Transform existing <a ...>...</a> links (e.g. from [label](target))
  working = working.replace(
    /<a\b([^>]*)>([\s\S]*?)<\/a>/gi,
    (fullMatch, attrs: string, innerHtml: string) => {
      if (attrs.includes('mem-pkb-ref')) {
        return savePlaceholder(fullMatch);
      }
      const hrefMatch = /\bhref=(?:"([^"]*)"|'([^']*)')/i.exec(attrs);
      if (!hrefMatch) {
        return savePlaceholder(fullMatch);
      }
      const rawHref = (hrefMatch[1] ?? hrefMatch[2] ?? '').trim();
      if (
        !rawHref ||
        rawHref.startsWith('http://') ||
        rawHref.startsWith('https://') ||
        rawHref.startsWith('mailto:') ||
        rawHref.startsWith('#')
      ) {
        return savePlaceholder(fullMatch);
      }

      let decodedHref = rawHref;
      try {
        decodedHref = decodeURIComponent(rawHref);
      } catch {
        // ignore malformed percent encoding
      }

      const node = index.resolve(decodedHref);
      if (node) {
        return savePlaceholder(renderResolvedRefAnchor(node, innerHtml, index));
      }
      return savePlaceholder(fullMatch);
    }
  );

  // 2. Transform inline <code>...</code> containing a wikilink or bare PKB ID
  working = working.replace(/<code\b([^>]*)>([\s\S]*?)<\/code>/gi, (fullMatch, _attrs, inner) => {
    const trimmed = inner.trim();
    const wikiMatch = /^\[\[([^\]|]+)(?:\|([^\]]+))?\]\]$/.exec(trimmed);
    if (wikiMatch) {
      const target = wikiMatch[1].trim();
      const alias = wikiMatch[2]?.trim();
      const node = index.resolve(target);
      if (node) {
        return savePlaceholder(
          renderResolvedRefAnchor(node, `<code>${escapeHtml(alias || target)}</code>`, index, {
            monospace: true,
          })
        );
      }
      return savePlaceholder(
        renderUnresolvedRefAnchor(target, alias || target, index.pkbRoot, { monospace: true })
      );
    }

    const node = index.resolveBareId(trimmed);
    if (node) {
      return savePlaceholder(
        renderResolvedRefAnchor(node, `<code>${escapeHtml(trimmed)}</code>`, index, {
          monospace: true,
        })
      );
    }

    return savePlaceholder(fullMatch);
  });

  // Protect any remaining HTML tags so we only transform text nodes
  working = working.replace(/<[^>]+>/g, (tag) => savePlaceholder(tag));

  // 3. Transform Wikilinks [[target]] and [[target|alias]] in plain text
  working = working.replace(/\[\[([^\]|\n]+)(?:\|([^\]\n]+))?\]\]/g, (_m, rawTarget, rawAlias) => {
    const target = String(rawTarget).trim();
    const alias = rawAlias !== undefined ? String(rawAlias).trim() : undefined;
    const display = alias || target;
    const isMono = !alias;
    const node = index.resolve(target);
    if (node) {
      return savePlaceholder(
        renderResolvedRefAnchor(node, escapeHtml(display), index, { monospace: isMono })
      );
    }
    return savePlaceholder(
      renderUnresolvedRefAnchor(target, display, index.pkbRoot, { monospace: isMono })
    );
  });

  // 3b. Transform raw obsidian:// URIs in plain text
  working = working.replace(/obsidian:\/\/[^\s<>"'\)]+/g, (rawUri) => {
    if (rawUri.includes('\u0000MEMPKB_')) {
      return rawUri;
    }
    const node = index.resolve(rawUri);
    if (node) {
      return savePlaceholder(
        renderResolvedRefAnchor(node, escapeHtml(rawUri), index, { monospace: true })
      );
    }
    return rawUri;
  });

  // 4. Transform bare PKB IDs in plain text
  working = working.replace(/[a-zA-Z0-9_\-\.]+/g, (token) => {
    if (token.includes('\u0000MEMPKB_')) {
      return token;
    }
    let clean = token;
    let suffix = '';
    while (
      clean.endsWith('.') ||
      clean.endsWith(',') ||
      clean.endsWith(';') ||
      clean.endsWith(':')
    ) {
      suffix = clean.slice(-1) + suffix;
      clean = clean.slice(0, -1);
    }
    if (!clean) {
      return token;
    }
    const node = index.resolveBareId(clean);
    if (node) {
      return (
        savePlaceholder(
          renderResolvedRefAnchor(node, escapeHtml(clean), index, { monospace: true })
        ) + suffix
      );
    }
    return token;
  });

  // Restore placeholders (handle nested placeholders if any)
  let restored = working;
  for (let pass = 0; pass < 3; pass++) {
    if (!restored.includes('\u0000MEMPKB_')) {
      break;
    }
    restored = restored.replace(/\u0000MEMPKB_(\d+)_\u0000/g, (_m, idxStr) => {
      return placeholders[Number(idxStr)] ?? '';
    });
  }

  return restored;
}

/**
 * Fallback lightweight Markdown-to-HTML converter when no external `markdown-it`
 * instance is supplied (e.g. direct unit testing).
 */
function basicMarkdownToHtml(markdown: string): string {
  let html = markdown.replace(/\r\n/g, '\n');
  // Inline code
  html = html.replace(/`([^`\n]+)`/g, (_m, code) => `<code>${escapeHtml(code)}</code>`);
  // Standard markdown links [label](target)
  html = html.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_m, label, target) => {
    return `<a href="${escapeHtml(target.trim())}">${escapeHtml(label.trim())}</a>`;
  });
  return html;
}

export interface MarkdownItPluginInstance {
  (md?: any): any;
  extendMarkdownIt: (md: any) => any;
  render: (markdown: string, env?: any) => string;
  index: PkbPreviewIndex;
}

/**
 * Create a Markdown-It plugin bound to a `PkbPreviewIndex` or `pkbRoot` directory.
 */
export function createMarkdownItPlugin(
  indexOrRoot?: PkbPreviewIndex | string
): MarkdownItPluginInstance {
  const resolveIndex = (): PkbPreviewIndex => {
    if (indexOrRoot instanceof PkbPreviewIndex) {
      return indexOrRoot;
    }
    if (typeof indexOrRoot === 'string') {
      return new PkbPreviewIndex(indexOrRoot);
    }
    return getPreviewIndex();
  };

  const extendMarkdownIt = (md: any): any => {
    if (!md) {
      return md;
    }
    const origRender =
      typeof md.render === 'function'
        ? md.render.bind(md)
        : (src: string) => basicMarkdownToHtml(src);

    md.render = (src: string, env?: any): string => {
      const idx = resolveIndex();
      const rawHtml = origRender(src, env);
      return transformPreviewHtml(rawHtml, idx);
    };

    if (typeof md.renderInline === 'function') {
      const origRenderInline = md.renderInline.bind(md);
      md.renderInline = (src: string, env?: any): string => {
        const idx = resolveIndex();
        const rawHtml = origRenderInline(src, env);
        return transformPreviewHtml(rawHtml, idx);
      };
    }

    return md;
  };

  const pluginFn = ((md?: any) => {
    if (md) {
      return extendMarkdownIt(md);
    }
    return pluginFn;
  }) as MarkdownItPluginInstance;

  pluginFn.extendMarkdownIt = extendMarkdownIt;
  pluginFn.render = (markdown: string): string => {
    const idx = resolveIndex();
    const rawHtml = basicMarkdownToHtml(markdown);
    return transformPreviewHtml(rawHtml, idx);
  };
  Object.defineProperty(pluginFn, 'index', {
    get: () => resolveIndex(),
  });

  return pluginFn;
}

export interface OpenReferenceOptions {
  preview?: boolean;
  viewColumn?: vscode.ViewColumn;
}

/**
 * Open a referenced file in an editor tab.
 * Default preview: false ensures the whole file opens in a permanent new editor tab.
 */
export async function openReferencedFile(
  target: string | vscode.Uri,
  options: OpenReferenceOptions = { preview: false, viewColumn: vscode.ViewColumn.Active },
  workspace: typeof vscode.workspace = vscode.workspace,
  window: typeof vscode.window = vscode.window
): Promise<vscode.TextEditor> {
  let uri: vscode.Uri;
  if (typeof target === 'string') {
    if (target.startsWith('file://')) {
      uri = vscode.Uri.parse(target);
    } else {
      uri = vscode.Uri.file(target);
    }
  } else {
    uri = target;
  }

  try {
    logInfo(`Opening referenced PKB file in permanent tab (preview: false): ${uri.fsPath || uri.toString()}`);
    const doc = await workspace.openTextDocument(uri);
    const editor = await window.showTextDocument(doc, {
      preview: options.preview ?? false,
      viewColumn: options.viewColumn ?? vscode.ViewColumn.Active,
    });
    return editor;
  } catch (err) {
    logError(`Failed to open referenced file (${uri.fsPath || uri.toString()})`, err);
    throw err;
  }
}

let isPinningPreviewTab = false;

/**
 * Ensure PKB files opened from Markdown Preview links are pinned as permanent editor tabs (`preview: false`).
 */
export async function handleActiveEditorChanged(
  editor: vscode.TextEditor | undefined,
  index: PkbPreviewIndex = getPreviewIndex(),
  commands: typeof vscode.commands = vscode.commands,
  workspace: typeof vscode.workspace = vscode.workspace,
  window: typeof vscode.window = vscode.window
): Promise<void> {
  if (!editor || !editor.document || isPinningPreviewTab) {
    return;
  }
  const uri = editor.document.uri;
  const fsPath = uri?.fsPath || '';
  if (!fsPath || !fsPath.endsWith('.md')) {
    return;
  }
  if (!index.hasPath(fsPath)) {
    return;
  }

  isPinningPreviewTab = true;
  try {
    logDebug(`Pinning PKB document opened in editor as permanent tab: ${fsPath}`);
    if (typeof commands?.executeCommand === 'function') {
      await commands.executeCommand('workbench.action.keepEditor');
    }
    await openReferencedFile(
      uri,
      { preview: false, viewColumn: editor.viewColumn ?? vscode.ViewColumn.Active },
      workspace,
      window
    );
  } catch (err) {
    logError(`Failed pinning PKB editor tab for ${fsPath}`, err);
  } finally {
    isPinningPreviewTab = false;
  }
}

/**
 * Extract reference span at position from a line of markdown text.
 */
export function extractReferenceAtPosition(
  lineText: string,
  charIndex: number
): { target: string; alias?: string; start: number; end: number } | undefined {
  // 1. Wikilinks [[target]] or [[target|alias]]
  const wikiRegex = /\[\[([^\]|]+)(?:\|([^\]]+))?\]\]/g;
  let match: RegExpExecArray | null;
  while ((match = wikiRegex.exec(lineText)) !== null) {
    const start = match.index;
    const end = match.index + match[0].length;
    if (charIndex >= start && charIndex <= end) {
      return {
        target: match[1].trim(),
        alias: match[2]?.trim(),
        start,
        end,
      };
    }
  }

  // 2. Markdown links [label](target)
  const mdRegex = /\[([^\]]+)\]\(([^)]+)\)/g;
  while ((match = mdRegex.exec(lineText)) !== null) {
    const start = match.index;
    const end = match.index + match[0].length;
    if (charIndex >= start && charIndex <= end) {
      const target = match[2].trim();
      if (!target.startsWith('http://') && !target.startsWith('https://')) {
        return {
          target,
          alias: match[1].trim(),
          start,
          end,
        };
      }
    }
  }

  // 3. Obsidian URIs (e.g. obsidian://open?vault=brain&file=task-123)
  const obsidianRegex = /obsidian:\/\/[^\s\)\>\]]+/g;
  while ((match = obsidianRegex.exec(lineText)) !== null) {
    const start = match.index;
    const end = match.index + match[0].length;
    if (charIndex >= start && charIndex <= end) {
      return {
        target: match[0],
        start,
        end,
      };
    }
  }

  // 4. Bare PKB IDs (e.g. task_5b905e12, mem_1e3f8515, task-123)
  const wordRegex = /[a-zA-Z0-9_\-\.]+/g;
  while ((match = wordRegex.exec(lineText)) !== null) {
    let word = match[0];
    const start = match.index;
    let end = match.index + word.length;
    // Strip trailing punctuation (like '.' at end of sentence)
    while (word.endsWith('.') || word.endsWith(',') || word.endsWith(';') || word.endsWith(':')) {
      word = word.slice(0, -1);
      end -= 1;
    }
    if (charIndex >= start && charIndex <= end && word.length > 0) {
      return {
        target: word,
        start,
        end,
      };
    }
  }

  return undefined;
}

export function getExtensionVersion(context: vscode.ExtensionContext): string {
  try {
    if (context.extension?.packageJSON?.version) {
      return context.extension.packageJSON.version;
    }
    const pkgPath = path.resolve(context.extensionPath || __dirname, '..', 'package.json');
    if (fs.existsSync(pkgPath)) {
      const data = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
      if (data.version) {
        return data.version;
      }
    }
  } catch {
    // fallback
  }
  return readLocalPackageVersion();
}

export const PKB_TRUSTED_COMMANDS = [
  'mem.completeTask',
  'mem.readyTask',
  'mem.queueTask',
  'mem.pauseTask',
  'mem.cancelTask',
  'mem.startTask',
  'mem.openReference',
  'mem.showSubtree',
  'mem.dispatch',
];

function hardenHoverItem(item: any): vscode.MarkdownString {
  if (typeof item === 'string') {
    const ms = new vscode.MarkdownString(item, true);
    ms.isTrusted = { enabledCommands: [...PKB_TRUSTED_COMMANDS] };
    ms.supportThemeIcons = true;
    ms.supportHtml = true;
    return ms;
  }
  if (item && typeof item === 'object') {
    const rawValue = typeof item.value === 'string' ? item.value : String(item);
    const text =
      typeof item.language === 'string' && item.language.trim() !== ''
        ? `\`\`\`${item.language}\n${rawValue}\n\`\`\``
        : rawValue;
    const ms =
      item.supportThemeIcons === true && typeof (item as any).appendMarkdown === 'function'
        ? (item as vscode.MarkdownString)
        : new vscode.MarkdownString(text, true);
    ms.isTrusted = { enabledCommands: [...PKB_TRUSTED_COMMANDS] };
    ms.supportThemeIcons = true;
    ms.supportHtml = true;
    return ms;
  }
  const ms = new vscode.MarkdownString(String(item ?? ''), true);
  ms.isTrusted = { enabledCommands: [...PKB_TRUSTED_COMMANDS] };
  ms.supportThemeIcons = true;
  ms.supportHtml = true;
  return ms;
}

export function hardenHoverContents<T extends { contents?: any } | undefined | null>(hover: T): T {
  if (!hover || !hover.contents) {
    return hover;
  }
  if (Array.isArray(hover.contents)) {
    hover.contents = hover.contents.map((item: any) => hardenHoverItem(item));
  } else {
    hover.contents = hardenHoverItem(hover.contents);
  }
  return hover;
}

export function resolveBadgeUri(
  context: { asAbsolutePath?: (rel: string) => string; extensionPath?: string },
  name: string
): vscode.Uri | undefined {
  const relPath = path.join('media', 'badges', `${name}.svg`);
  const candidates: string[] = [];
  if (typeof context.asAbsolutePath === 'function') {
    candidates.push(context.asAbsolutePath(relPath));
  }
  if (context.extensionPath) {
    candidates.push(path.join(context.extensionPath, relPath));
  }
  candidates.push(path.join(__dirname, '..', relPath));
  candidates.push(path.join(__dirname, relPath));

  for (const candidate of candidates) {
    if (candidate && fs.existsSync(candidate)) {
      return vscode.Uri.file(candidate);
    }
  }
  return undefined;
}

function updateStatusBar(): void {
  if (!statusBarItem) {
    return;
  }
  const nodeCount = previewIndex?.size ?? 0;
  if (serverStatus === 'starting') {
    statusBarItem.text = `$(sync~spin) Mem PKB`;
    statusBarItem.tooltip = `Mem PKB Language Server v${currentExtVersion} (Starting...)\nBinary: ${currentExecutable}\nPKB Root: ${currentPkbRoot}`;
  } else if (serverStatus === 'running') {
    statusBarItem.text = `$(plug) Mem PKB · ${nodeCount}`;
    statusBarItem.tooltip = `Mem PKB Language Server v${currentExtVersion} (Running)\nBinary: ${currentExecutable}\nPKB Root: ${currentPkbRoot}\nIndexed Nodes: ${nodeCount}\nClick for status & logs`;
  } else {
    statusBarItem.text = `$(error) Mem PKB · Error`;
    statusBarItem.tooltip = `Mem PKB Language Server v${currentExtVersion} (${serverStatus})\nBinary: ${currentExecutable}\nPKB Root: ${currentPkbRoot}\nLast Error: ${lastServerError || 'Server stopped'}\nClick for diagnostics & logs`;
  }
}

async function promptErrorWithLogs(message: string): Promise<void> {
  const selection = await vscode.window.showErrorMessage(
    message,
    'Show Logs',
    'Restart Server'
  );
  if (selection === 'Show Logs') {
    getOutputChannel().show(true);
  } else if (selection === 'Restart Server') {
    await vscode.commands.executeCommand('mem.restartServer');
  }
}

export function activate(context: vscode.ExtensionContext): { extendMarkdownIt: (md: any) => any } {
  currentExtVersion = getExtensionVersion(context);
  const outChannel = getOutputChannel();
  const traceChannel = getTraceOutputChannel();
  context.subscriptions.push(outChannel, traceChannel);

  logInfo(`Activating Mem PKB Language Server extension v${currentExtVersion}`);

  const config = vscode.workspace.getConfiguration('mem.lsp');
  const configuredExec = config.get<string>('executable') || 'pkb';
  currentExecutable = resolvePkbExecutable(configuredExec, logInfo);

  const configuredRoot = config.get<string>('pkbRoot') || '';
  currentPkbRoot = resolvePkbRoot(
    configuredRoot,
    vscode.workspace.workspaceFolders,
    process.env,
    logInfo
  );

  // Initialize synchronous PKB preview index for Markdown Preview windows
  previewIndex = reloadIndex(currentPkbRoot);

  // Status bar showing active version and status
  if (typeof vscode.window.createStatusBarItem === 'function') {
    statusBarItem = vscode.window.createStatusBarItem(
      vscode.StatusBarAlignment.Right,
      100
    );
    serverStatus = 'starting';
    updateStatusBar();
    statusBarItem.command = 'mem.showVersion';
    statusBarItem.show();
    context.subscriptions.push(statusBarItem);
  }

  const watcher = vscode.workspace.createFileSystemWatcher('**/*.md');
  if (typeof watcher.onDidChange === 'function') {
    context.subscriptions.push(
      watcher.onDidChange((uri: any) => {
        logDebug(`Markdown file changed: ${uri?.fsPath || ''}; refreshing preview index`);
        reloadIndex(currentPkbRoot);
      })
    );
  }
  if (typeof watcher.onDidCreate === 'function') {
    context.subscriptions.push(
      watcher.onDidCreate((uri: any) => {
        logDebug(`Markdown file created: ${uri?.fsPath || ''}; refreshing preview index`);
        reloadIndex(currentPkbRoot);
      })
    );
  }
  if (typeof watcher.onDidDelete === 'function') {
    context.subscriptions.push(
      watcher.onDidDelete((uri: any) => {
        logDebug(`Markdown file deleted: ${uri?.fsPath || ''}; refreshing preview index`);
        reloadIndex(currentPkbRoot);
      })
    );
  }
  context.subscriptions.push(watcher);

  // Server options: launch `pkb lsp --root <pkbRoot>` over stdio
  const serverOptions: ServerOptions = {
    run: {
      command: currentExecutable,
      args: ['lsp', '--root', currentPkbRoot],
      transport: TransportKind.stdio,
    },
    debug: {
      command: currentExecutable,
      args: ['lsp', '--root', currentPkbRoot],
      transport: TransportKind.stdio,
    },
  };

  // Client options: monitor markdown documents and attach output/trace channels & error handlers
  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: 'file', language: 'markdown' },
      { scheme: 'untitled', language: 'markdown' },
    ],
    markdown: {
      isTrusted: true,
      supportThemeIcons: true,
      supportHtml: true,
    },
    outputChannel: outChannel,
    traceOutputChannel: traceChannel,
    synchronize: {
      configurationSection: 'mem.lsp',
      fileEvents: watcher,
    },
    middleware: {
      provideHover: async (document: any, position: any, token: any, next: any) => {
        const hover = await next(document, position, token);
        return hardenHoverContents(hover);
      },
    },
    errorHandler: {
      error: (error: Error, message: any, count: number | undefined): ErrorHandlerResult => {
        const errMsg = `LSP transport error (count=${count ?? 1}, msg=${message ? JSON.stringify(message) : 'none'})`;
        lastServerError = `${error.message}`;
        logError(errMsg, error);
        serverStatus = 'error';
        updateStatusBar();
        return { action: ErrorAction.Continue };
      },
      closed: (): CloseHandlerResult => {
        const closeMsg = `Mem PKB LSP server connection closed unexpectedly (binary: ${currentExecutable}, pkbRoot: ${currentPkbRoot})`;
        lastServerError = closeMsg;
        logError(closeMsg);
        serverStatus = 'error';
        updateStatusBar();
        void promptErrorWithLogs(closeMsg);
        return { action: CloseAction.DoNotRestart };
      },
    },
    initializationFailedHandler: (error: Error | any): boolean => {
      const initMsg = `Mem PKB LSP initialization failed: ${error instanceof Error ? error.message : String(error)}`;
      lastServerError = initMsg;
      logError(initMsg, error);
      serverStatus = 'error';
      updateStatusBar();
      void promptErrorWithLogs(initMsg);
      return false;
    },
  };

  let refreshActiveGutter: (() => void) | undefined;
  let ensureFallbackDocLinkProvider: (() => void) | undefined;

  if (!process.env.MEM_TEST_NO_LSP_CLIENT) {
    logInfo(`Starting LanguageClient with binary="${currentExecutable}" args=["lsp", "--root", "${currentPkbRoot}"]`);
    client = new LanguageClient(
      'mem-lsp',
      'Mem PKB Language Server',
      serverOptions,
      clientOptions
    );

    if (typeof (client as any).onDidChangeState === 'function') {
      const stateSub = (client as any).onDidChangeState((event: { oldState: State; newState: State }) => {
        logInfo(`LSP client state transition: ${event.oldState} -> ${event.newState}`);
        if (event.newState === State.Starting) {
          serverStatus = 'starting';
        } else if (event.newState === State.Running) {
          serverStatus = 'running';
          lastServerError = undefined;
        } else if (event.newState === State.Stopped) {
          if (serverStatus !== 'error') {
            serverStatus = 'stopped';
          }
        }
        updateStatusBar();
      });
      if (stateSub && typeof stateSub.dispose === 'function') {
        context.subscriptions.push(stateSub);
      }
    }

    Promise.resolve(client.start())
      .then(() => {
        serverStatus = 'running';
        lastServerError = undefined;
        logInfo(`Mem PKB LSP server started (pkbRoot=${currentPkbRoot})`);
        updateStatusBar();
        refreshActiveGutter?.();
      })
      .catch((err: unknown) => {
        lastServerError = err instanceof Error ? err.message : String(err);
        serverStatus = 'error';
        logError(`Failed to start Mem PKB LSP server (binary=${currentExecutable}, pkbRoot=${currentPkbRoot})`, err);
        updateStatusBar();
        ensureFallbackDocLinkProvider?.();
        void promptErrorWithLogs(`Failed to start Mem PKB LSP server: ${lastServerError}`);
      });
  }

  // Pin PKB files opened via Markdown Preview links as permanent editor tabs (preview: false)
  if (typeof vscode.window.onDidChangeActiveTextEditor === 'function') {
    const editorSub = vscode.window.onDidChangeActiveTextEditor((editor) => {
      void handleActiveEditorChanged(editor, getPreviewIndex());
    });
    if (editorSub && typeof editorSub.dispose === 'function') {
      context.subscriptions.push(editorSub);
    }
  }

  // Register command to display subtree view of a node
  const subtreeCmd = vscode.commands.registerCommand(
    'mem.showSubtree',
    async (target?: string | vscode.Uri | any) => {
      let nodeId: string | undefined;
      if (typeof target === 'string') {
        nodeId = target;
      } else if (Array.isArray(target) && typeof target[0] === 'string') {
        nodeId = target[0];
      } else if (target && typeof target === 'object' && 'fsPath' in target) {
        const found = getPreviewIndex().resolveByPath(target.fsPath);
        nodeId = found?.id;
      }

      if (!nodeId) {
        const editor = vscode.window.activeTextEditor;
        if (editor && typeof editor.document?.lineAt === 'function') {
          const pos = editor.selection?.active;
          if (pos) {
            const lineText = editor.document.lineAt(pos.line)?.text || '';
            const extracted = extractReferenceAtPosition(lineText, pos.character);
            nodeId = extracted?.target;
          }
        }
      }

      if (!nodeId && typeof vscode.window.showInputBox === 'function') {
        nodeId = await vscode.window.showInputBox({
          prompt: 'Enter PKB node ID to display subtree view',
        });
      }

      if (!nodeId) {
        const msg = 'mem.showSubtree called without a target node ID';
        logWarn(msg);
        return undefined;
      }

      logInfo(`Executing mem.showSubtree for node: ${nodeId}`);

      let treeOutput = '';
      try {
        const { execFile } = require('child_process');
        treeOutput = await new Promise<string>((resolve, reject) => {
          execFile(
            currentExecutable,
            ['deps', '--plain', nodeId, '--root', currentPkbRoot],
            { encoding: 'utf8', timeout: 5000 },
            (err: Error | null, stdout: string) => {
              if (err) {
                reject(err);
              } else {
                resolve(stdout);
              }
            }
          );
        });
      } catch {
        treeOutput = renderSubtreeText(nodeId, getPreviewIndex());
      }

      const idx = getPreviewIndex();
      const subtreeEntries = collectSubtreeEntries(nodeId, idx);
      const descendants = subtreeEntries.map((e) => e.node);
      if (subtreeEntries.length > 0 && typeof vscode.window.showQuickPick === 'function') {
        const items = subtreeEntries.map((entry) => {
          const d = entry.node;
          const statusText = d.status ? d.status.replace(/_/g, ' ') : undefined;
          return {
            label: `${entry.prefix}${statusCodicon(d.status)} ${d.label}`,
            description: statusText ? `${d.id} · ${statusText}` : d.id,
            detail: `${d.type || 'task'} · ${d.relPath}`,
            node: d,
          };
        });
        void vscode.window
          .showQuickPick(items, {
            placeHolder: `Subtree of ${nodeId} (${subtreeEntries.length} descendant nodes) - Select to open`,
          })
          .then((selected) => {
            if (selected?.node?.absPath) {
              void openReferencedFile(selected.node.absPath, {
                preview: false,
                viewColumn: vscode.ViewColumn.Active,
              });
            }
          });
      }

      return { nodeId, treeOutput, descendants };
    }
  );

  // Register command to reveal the Mem PKB LSP OutputChannel
  const showLogsCmd = vscode.commands.registerCommand('mem.showLogs', () => {
    logInfo('Showing Mem PKB LSP logs OutputChannel');
    getOutputChannel().show(true);
  });

  // Register command to open referenced file in a new tab
  const openCmd = vscode.commands.registerCommand(
    'mem.openReference',
    async (target: string | vscode.Uri | any) => {
      let unwrappedTarget = target;
      if (Array.isArray(target) && target.length > 0) {
        unwrappedTarget = target[0];
      }
      if (!unwrappedTarget) {
        const msg = 'mem.openReference called without a target URI or path';
        logWarn(msg);
        await promptErrorWithLogs(msg);
        return undefined;
      }
      try {
        // Also support resolving a PKB ID via previewIndex if target is not a direct path
        let resolvedTarget: string | vscode.Uri = unwrappedTarget;
        if (typeof unwrappedTarget === 'string' && !unwrappedTarget.startsWith('file://') && !fs.existsSync(unwrappedTarget)) {
          const node = getPreviewIndex().resolve(unwrappedTarget);
          if (node) {
            resolvedTarget = node.absPath;
          }
        }
        return await openReferencedFile(resolvedTarget, {
          preview: false,
          viewColumn: vscode.ViewColumn.Active,
        });
      } catch (err) {
        const msg = `Failed to open PKB reference (${String(unwrappedTarget)}): ${err instanceof Error ? err.message : String(err)}`;
        logError(msg, err);
        await promptErrorWithLogs(msg);
        return undefined;
      }
    }
  );

  // Register command to open reference under active cursor
  const openAtCursorCmd = vscode.commands.registerCommand(
    'mem.openReferenceAtCursor',
    async () => {
      const editor = vscode.window.activeTextEditor;
      if (!editor) {
        const msg = 'No active markdown editor to open reference at cursor.';
        logWarn(msg);
        return;
      }

      const pos = editor.selection.active;
      const docUri = editor.document.uri.toString();

      try {
        let targetUri: string | undefined;

        if (client) {
          const def: any = await client.sendRequest('textDocument/definition', {
            textDocument: { uri: docUri },
            position: { line: pos.line, character: pos.character },
          });

          if (def) {
            targetUri = Array.isArray(def)
              ? def[0]?.uri || def[0]?.targetUri
              : def.uri || def.targetUri;
          }
        }

        // Fallback to local extraction + PkbPreviewIndex if LSP returned no definition
        if (!targetUri && typeof editor.document.lineAt === 'function') {
          const lineText = editor.document.lineAt(pos.line)?.text || '';
          const extracted = extractReferenceAtPosition(lineText, pos.character);
          if (extracted) {
            const node = getPreviewIndex().resolve(extracted.target);
            if (node) {
              targetUri = `file://${node.absPath}`;
            }
          }
        }

        if (targetUri) {
          await openReferencedFile(targetUri, {
            preview: false,
            viewColumn: vscode.ViewColumn.Active,
          });
        } else {
          const msg = `No PKB reference found at cursor (${docUri}:${pos.line}:${pos.character})`;
          logWarn(msg);
          const action = await vscode.window.showErrorMessage(msg, 'Show Logs');
          if (action === 'Show Logs') {
            getOutputChannel().show(true);
          }
        }
      } catch (err) {
        const msg = `Failed to open reference at cursor: ${err instanceof Error ? err.message : String(err)}`;
        logError(msg, err);
        const action = await vscode.window.showErrorMessage(msg, 'Show Logs');
        if (action === 'Show Logs') {
          getOutputChannel().show(true);
        }
      }
    }
  );

  // Register command to restart LSP server
  const restartCmd = vscode.commands.registerCommand(
    'mem.restartServer',
    async () => {
      logInfo('Restarting Mem PKB Language Server...');
      reloadIndex(currentPkbRoot);
      if (client) {
        serverStatus = 'starting';
        updateStatusBar();
        try {
          await client.stop();
          await Promise.resolve(client.start());
          serverStatus = 'running';
          lastServerError = undefined;
          updateStatusBar();
          refreshActiveGutter?.();
          logInfo(`Mem PKB Language Server (v${currentExtVersion}) restarted successfully.`);
          vscode.window.showInformationMessage(
            `Mem PKB Language Server (v${currentExtVersion}) restarted.`
          );
        } catch (err) {
          lastServerError = err instanceof Error ? err.message : String(err);
          serverStatus = 'error';
          updateStatusBar();
          logError('Failed restarting Mem PKB Language Server', err);
          await promptErrorWithLogs(`Failed to restart Mem PKB Language Server: ${lastServerError}`);
        }
      }
    }
  );

  // Register command to display version & diagnostic status
  const showVersionCmd = vscode.commands.registerCommand(
    'mem.showVersion',
    async () => {
      let binVersion = 'unknown';
      try {
        const { execSync } = require('child_process');
        binVersion = execSync(`"${currentExecutable}" --version`, { encoding: 'utf8' }).trim();
      } catch (e) {
        binVersion = `error running ${currentExecutable}: ${e instanceof Error ? e.message : String(e)}`;
        logWarn(`Version check failed for binary ${currentExecutable}: ${binVersion}`);
      }

      let lspStatusDetails = '';
      if (client && serverStatus === 'running') {
        try {
          const statusResp: any = await client.sendRequest('mem/status', {});
          if (statusResp && typeof statusResp === 'object') {
            lspStatusDetails = `\nLSP Node Count: ${statusResp.nodeCount ?? statusResp.nodes ?? 'n/a'}`;
          }
        } catch {
          // Server may not implement custom mem/status yet
        }
      }

      const rootExists = fs.existsSync(currentPkbRoot);
      const indexedNodes = previewIndex?.size ?? 0;
      const msg =
        `Mem PKB Extension: v${currentExtVersion}\n` +
        `Server Status: ${serverStatus}\n` +
        `LSP Binary: ${binVersion}\n` +
        `Binary Path: ${currentExecutable}\n` +
        `PKB Root: ${currentPkbRoot} (exists: ${rootExists})\n` +
        `Preview Index Nodes: ${indexedNodes}` +
        `${lspStatusDetails}\n` +
        `Last Error: ${lastServerError || 'none'}`;

      logInfo(`Status report requested:\n${msg}`);

      const action = await vscode.window.showInformationMessage(
        msg,
        { modal: false },
        'Show Logs',
        'Restart Server',
        'Copy Info'
      );
      if (action === 'Show Logs') {
        getOutputChannel().show(true);
      } else if (action === 'Restart Server') {
        await vscode.commands.executeCommand('mem.restartServer');
      } else if (action === 'Copy Info') {
        if (vscode.env?.clipboard?.writeText) {
          await vscode.env.clipboard.writeText(msg);
          vscode.window.showInformationMessage('Version info copied to clipboard.');
        }
      }
    }
  );

  // Register command to dispatch PKB tasks
  const dispatchCmd = vscode.commands.registerCommand(
    'mem.dispatch',
    async (taskId?: string) => {
      const idToDispatch = taskId || 'current';
      logInfo(`Dispatching PKB task: ${idToDispatch}`);
      vscode.window.showInformationMessage(`Dispatching task ${idToDispatch}...`);
    }
  );

  // Helper to extract task ID from command arguments or active cursor/selection
  const resolveTaskIdFromArgOrCursor = (target?: any): string | undefined => {
    let unwrapped = target;
    if (Array.isArray(target) && target.length > 0) {
      unwrapped = target[0];
    }
    if (typeof unwrapped === 'string' && unwrapped.trim()) {
      return unwrapped.trim();
    }
    if (unwrapped && typeof unwrapped === 'object' && 'fsPath' in unwrapped) {
      const found = getPreviewIndex().resolveByPath(unwrapped.fsPath);
      if (found) return found.id;
    }
    const editor = vscode.window.activeTextEditor;
    if (editor && typeof editor.document?.lineAt === 'function') {
      const pos = editor.selection?.active;
      if (pos) {
        const lineText = editor.document.lineAt(pos.line)?.text || '';
        const extracted = extractReferenceAtPosition(lineText, pos.character);
        if (extracted) {
          const resolved = getPreviewIndex().resolve(extracted.target);
          if (resolved) return resolved.id;
          return extracted.target;
        }
      }
      if (editor.document?.fileName) {
        const activeNode = getPreviewIndex().resolveByPath(editor.document.fileName);
        if (activeNode) return activeNode.id;
      }
    }
    return undefined;
  };

  const registerTaskMutationCommand = (
    commandName: string,
    targetStatus: string,
    actionVerb: string
  ) => {
    return vscode.commands.registerCommand(commandName, async (target?: any) => {
      let taskId = resolveTaskIdFromArgOrCursor(target);
      if (!taskId) {
        if (typeof vscode.window.showInputBox === 'function') {
          taskId = await vscode.window.showInputBox({
            prompt: `Enter task ID to ${actionVerb.toLowerCase()}`,
            placeHolder: 'e.g. task-123 or mem_12345678',
          });
        }
      }
      if (!taskId) {
        const msg = `Cannot ${actionVerb.toLowerCase()} task: no task ID provided or found at cursor.`;
        logWarn(msg);
        return undefined;
      }

      const res = await updateTaskStatus(taskId, targetStatus);
      if (res.success) {
        vscode.window.showInformationMessage(`Task ${taskId} marked as ${targetStatus}.`);
        return res;
      } else {
        const msg = res.error || `Failed to ${actionVerb.toLowerCase()} task ${taskId}.`;
        await promptErrorWithLogs(msg);
        return undefined;
      }
    });
  };

  const completeTaskCmd = registerTaskMutationCommand('mem.completeTask', 'done', 'Complete');
  const readyTaskCmd = registerTaskMutationCommand('mem.readyTask', 'ready', 'Ready');
  const queueTaskCmd = registerTaskMutationCommand('mem.queueTask', 'queued', 'Queue');
  const cancelTaskCmd = registerTaskMutationCommand('mem.cancelTask', 'cancelled', 'Cancel');
  const startTaskCmd = registerTaskMutationCommand('mem.startTask', 'in_progress', 'Start');
  const pauseTaskCmd = registerTaskMutationCommand('mem.pauseTask', 'paused', 'Pause');

  // Setup gutter badge decorations for all 9 PKB statuses
  const decorationTypes: Record<string, vscode.TextEditorDecorationType> = {};
  for (const badgeName of PKB_GUTTER_BADGE_NAMES) {
    decorationTypes[badgeName] = vscode.window.createTextEditorDecorationType({
      gutterIconPath: resolveBadgeUri(context, badgeName),
      gutterIconSize: 'contain',
    });
    context.subscriptions.push(decorationTypes[badgeName]);
  }

  const triggerGutterUpdate = async (editor?: vscode.TextEditor) => {
    if (!editor || !editor.document || editor.document.languageId !== 'markdown') {
      return;
    }
    if (client) {
      try {
        const uri = editor.document.uri.toString();
        const badges: any = await client.sendRequest('mem/gutterBadges', {
          textDocument: { uri },
        });
        if (Array.isArray(badges)) {
          applyGutterBadges(editor, badges, decorationTypes);
          return;
        }
      } catch (err) {
        logDebug(`Failed to fetch gutterBadges from LSP: ${err}`);
      }
    }
    updateEditorGutterBadges(editor, getPreviewIndex(), decorationTypes);
  };

  refreshActiveGutter = () => {
    if (vscode.window.activeTextEditor) {
      void triggerGutterUpdate(vscode.window.activeTextEditor);
    }
  };

  let gutterDebounceTimer: NodeJS.Timeout | undefined;
  const scheduleGutterUpdate = (editor?: vscode.TextEditor) => {
    if (gutterDebounceTimer) {
      clearTimeout(gutterDebounceTimer);
    }
    gutterDebounceTimer = setTimeout(() => {
      gutterDebounceTimer = undefined;
      void triggerGutterUpdate(editor);
    }, 200);
  };
  context.subscriptions.push({
    dispose: () => {
      if (gutterDebounceTimer) {
        clearTimeout(gutterDebounceTimer);
        gutterDebounceTimer = undefined;
      }
    },
  });

  if (vscode.window.activeTextEditor) {
    void triggerGutterUpdate(vscode.window.activeTextEditor);
  }

  if (typeof vscode.window.onDidChangeActiveTextEditor === 'function') {
    context.subscriptions.push(
      vscode.window.onDidChangeActiveTextEditor((editor) => {
        void triggerGutterUpdate(editor);
      })
    );
  }
  if (typeof vscode.workspace.onDidChangeTextDocument === 'function') {
    context.subscriptions.push(
      vscode.workspace.onDidChangeTextDocument((event) => {
        if (
          vscode.window.activeTextEditor &&
          event.document === vscode.window.activeTextEditor.document
        ) {
          scheduleGutterUpdate(vscode.window.activeTextEditor);
        }
      })
    );
  }

  // Register fallback document link provider only when the LSP client is not active
  let fallbackDocLinkRegistered = false;
  ensureFallbackDocLinkProvider = () => {
    if (fallbackDocLinkRegistered) {
      return;
    }
    if (typeof vscode.languages?.registerDocumentLinkProvider === 'function') {
      const linkProvider = new PkbDocumentLinkProvider();
      const docLinkDisposable = vscode.languages.registerDocumentLinkProvider(
        { language: 'markdown' },
        linkProvider
      );
      context.subscriptions.push(docLinkDisposable);
      fallbackDocLinkRegistered = true;
    }
  };
  if (!client) {
    ensureFallbackDocLinkProvider();
  }

  context.subscriptions.push(
    showLogsCmd,
    openCmd,
    openAtCursorCmd,
    subtreeCmd,
    restartCmd,
    showVersionCmd,
    dispatchCmd,
    completeTaskCmd,
    readyTaskCmd,
    queueTaskCmd,
    cancelTaskCmd,
    startTaskCmd,
    pauseTaskCmd
  );

  const mdPlugin = createMarkdownItPlugin(previewIndex);
  return {
    extendMarkdownIt(md: any) {
      logDebug('Extending Markdown-It instance for Markdown Preview window');
      return mdPlugin.extendMarkdownIt(md);
    },
  };
}

export async function deactivate(): Promise<void> {
  if (client) {
    await client.stop();
    client = undefined;
  }
}
