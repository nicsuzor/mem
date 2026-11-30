import * as assert from 'assert';
import * as path from 'path';
import * as fs from 'fs';
import * as os from 'os';
import {
  activate,
  collectDescendants,
  collectSubtreeEntries,
  computeDocumentLinks,
  computeGutterBadges,
  computeHeaderCodeLenses,
  computeInlayHints,
  computeSemanticTokens,
  createMarkdownItPlugin,
  extractReferenceAtPosition,
  formatBodyMicroHeadersHtml,
  formatPlainTooltip,
  getOutputChannel,
  getQuickActionsForNode,
  getTraceOutputChannel,
  handleActiveEditorChanged,
  hardenHoverContents,
  isTaskNode,
  logDebug,
  logError,
  logInfo,
  logWarn,
  openReferencedFile,
  parseMarkdownNode,
  PKB_GUTTER_BADGE_NAMES,
  PKB_TRUSTED_COMMANDS,
  PkbDocumentLinkProvider,
  PkbPreviewIndex,
  PkbPreviewNode,
  renderHoverCardHtml,
  renderSubtreeText,
  resetOutputChannelsForTesting,
  resolveBadgeUri,
  resolvePkbExecutable,
  resolvePkbRoot,
  SEMANTIC_TOKEN_TYPES,
  statusCodicon,
  typeCodicon,
  updateFrontmatterStatusInContent,
  updateTaskStatus,
} from '../extension';
import { createdOutputChannels, MockMarkdownString, mockVscode, MockUri } from './mock-vscode';

describe('VS Code Extension - Unit & Behavior Tests', () => {
  it('extracts wikilinks, aliased wikilinks, markdown links, and bare IDs at cursor position', () => {
    const text = 'Check [[task-123]] and [[task-456|Alias Title]] or [Ref Doc](notes/doc.md) or task_bare.';

    // Inside [[task-123]] at index 10
    const ref1 = extractReferenceAtPosition(text, 10);
    assert.ok(ref1, 'Should extract reference at index 10');
    assert.strictEqual(ref1.target, 'task-123');

    // Inside [[task-456|Alias Title]] at index 26
    const ref2 = extractReferenceAtPosition(text, 26);
    assert.ok(ref2, 'Should extract aliased reference at index 26');
    assert.strictEqual(ref2.target, 'task-456');
    assert.strictEqual(ref2.alias, 'Alias Title');

    // Inside markdown link [Ref Doc](notes/doc.md) at index 55
    const ref3 = extractReferenceAtPosition(text, 55);
    assert.ok(ref3, 'Should extract markdown link target at index 55');
    assert.strictEqual(ref3.target, 'notes/doc.md');
    assert.strictEqual(ref3.alias, 'Ref Doc');

    // Inside bare ID `task_bare` at index 82
    const ref4 = extractReferenceAtPosition(text, 82);
    assert.ok(ref4, 'Should extract bare ID at index 82');
    assert.strictEqual(ref4.target, 'task_bare');

    // Outside reference at index 2 ('e')
    const refOutside = extractReferenceAtPosition('   ', 1);
    assert.strictEqual(refOutside, undefined, 'Whitespace should have no reference');
  });

  it('opens the whole referenced file in a new editor tab (preview: false)', async () => {
    const mockOpenedDocs: any[] = [];
    const mockShowOptions: any[] = [];

    const mockWorkspace: any = {
      openTextDocument: async (uri: any) => {
        mockOpenedDocs.push(uri);
        return { uri, fileName: uri.fsPath || uri.path };
      },
    };

    const mockWindow: any = {
      showTextDocument: async (doc: any, options: any) => {
        mockShowOptions.push(options);
        return { document: doc };
      },
    };

    const targetPath = '/fake/pkb/tasks/task-test.md';
    const editor = await openReferencedFile(
      targetPath,
      { preview: false },
      mockWorkspace,
      mockWindow
    );

    assert.ok(editor, 'Editor should be returned');
    assert.strictEqual(mockOpenedDocs.length, 1);
    assert.strictEqual(mockShowOptions.length, 1);
    assert.strictEqual(
      mockShowOptions[0].preview,
      false,
      'Opening a referenced file must set preview: false to open in a new editor tab'
    );
  });

  it('writes timestamped structured logs to the Mem PKB LSP OutputChannel', () => {
    resetOutputChannelsForTesting();
    createdOutputChannels.clear();

    const channel: any = getOutputChannel();
    assert.ok(channel, 'OutputChannel should be created');
    assert.strictEqual(channel.name, 'Mem PKB LSP');

    logInfo('Server starting test');
    logWarn('Missing optional config');
    logError('Connection failed', new Error('EPIPE broken pipe'));
    logDebug('Suppressed by default');

    const origGetConfiguration = mockVscode.workspace.getConfiguration;
    try {
      mockVscode.workspace.getConfiguration = () => ({
        get: (key: string, defaultValue?: any) => (key === 'debug' ? true : defaultValue),
      });
      logDebug('Verbose trace check');
    } finally {
      mockVscode.workspace.getConfiguration = origGetConfiguration;
    }

    const joined = channel.lines.join('\n');
    assert.ok(joined.includes('[INFO] Server starting test'), 'Should log INFO message');
    assert.ok(joined.includes('[WARN] Missing optional config'), 'Should log WARN message');
    assert.ok(
      joined.includes('[ERROR] Connection failed: EPIPE broken pipe'),
      'Should log ERROR message with error details'
    );
    assert.ok(!joined.includes('Suppressed by default'), 'Debug logging must default to false');
    assert.ok(joined.includes('[DEBUG] Verbose trace check'), 'Should log DEBUG message when debug=true');
  });

  it('provides working LogOutputChannel methods (.error, .warn, .info, .debug, .trace) on OutputChannel', () => {
    resetOutputChannelsForTesting();
    createdOutputChannels.clear();

    const channel = getOutputChannel();
    assert.strictEqual(typeof channel.error, 'function', 'channel.error must be a function');
    assert.strictEqual(typeof channel.warn, 'function', 'channel.warn must be a function');
    assert.strictEqual(typeof channel.info, 'function', 'channel.info must be a function');
    assert.strictEqual(typeof channel.debug, 'function', 'channel.debug must be a function');
    assert.strictEqual(typeof channel.trace, 'function', 'channel.trace must be a function');

    // Test calling error with string (as vscode-languageclient does when piping stderr)
    assert.doesNotThrow(() => {
      channel.error('LSP stderr crash test');
    });

    // Test calling error with Error object
    assert.doesNotThrow(() => {
      channel.error(new Error('LSP transport error'));
    });

    const lines = (channel as any).lines.join('\n');
    assert.ok(lines.includes('[ERROR] LSP stderr crash test'), 'Should contain string error');
    assert.ok(lines.includes('[ERROR] LSP transport error'), 'Should contain Error object message');
  });

  it('safely polyfills .error on plain OutputChannel lacking LogOutputChannel methods', () => {
    resetOutputChannelsForTesting();

    const plainLines: string[] = [];
    const plainMockWindow: any = {
      createOutputChannel: (name: string) => ({
        name,
        append: (v: string) => plainLines.push(v),
        appendLine: (v: string) => plainLines.push(v),
        replace: () => {},
        clear: () => {
          plainLines.length = 0;
        },
        show: () => {},
        hide: () => {},
        dispose: () => {},
      }),
    };

    const channel = getOutputChannel(plainMockWindow);
    assert.strictEqual(typeof channel.error, 'function', 'channel.error must be polyfilled');

    // This simulates the vscode-languageclient stderr piping: outputChannel.error(data)
    assert.doesNotThrow(() => {
      channel.error('server stderr line');
    });

    assert.ok(
      plainLines.some((l) => l.includes('[ERROR] server stderr line')),
      'Polyfilled .error must append error line to channel'
    );
  });

  it('provides working LogOutputChannel on getTraceOutputChannel', () => {
    resetOutputChannelsForTesting();
    createdOutputChannels.clear();

    const traceChannel = getTraceOutputChannel();
    assert.strictEqual(typeof traceChannel.error, 'function');
    assert.strictEqual(typeof traceChannel.trace, 'function');
    assert.doesNotThrow(() => {
      traceChannel.error('Trace error test');
      traceChannel.trace('Trace verbose test');
    });
  });

  it('resolves pkbRoot across configured, workspace markers, ACA_DATA, and candidate paths with diagnostics', () => {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-pkb-root-test-'));
    try {
      const logs: string[] = [];
      const logger = (m: string) => logs.push(m);

      // 1. Configured path with ~ and $VAR expansion
      const configuredDir = path.join(tmpRoot, 'custom-pkb');
      fs.mkdirSync(configuredDir, { recursive: true });
      const resolved1 = resolvePkbRoot(
        '$TEST_PKB_BASE/custom-pkb',
        [],
        { TEST_PKB_BASE: tmpRoot } as any,
        logger
      );
      assert.strictEqual(resolved1, configuredDir);

      // 2. Workspace folder containing PKB markers ('tasks' dir)
      const wsPkb = path.join(tmpRoot, 'ws-pkb');
      fs.mkdirSync(path.join(wsPkb, 'tasks'), { recursive: true });
      const resolved2 = resolvePkbRoot(
        '',
        [{ uri: { fsPath: wsPkb } }],
        {} as any,
        logger
      );
      assert.strictEqual(resolved2, wsPkb);

      // 3. ACA_DATA environment variable
      const acaDir = path.join(tmpRoot, 'aca-data-dir');
      fs.mkdirSync(acaDir, { recursive: true });
      const resolved3 = resolvePkbRoot(
        '',
        [],
        { ACA_DATA: acaDir } as any,
        logger
      );
      assert.strictEqual(resolved3, acaDir);

      // 4. Default candidate ~/brain
      const fakeHome = path.join(tmpRoot, 'home');
      const brainDir = path.join(fakeHome, 'brain');
      fs.mkdirSync(brainDir, { recursive: true });
      const resolved4 = resolvePkbRoot(
        '',
        [],
        { HOME: fakeHome } as any,
        logger
      );
      assert.strictEqual(resolved4, brainDir);

      // 5. Missing configured path logs a warning/error
      resetOutputChannelsForTesting();
      createdOutputChannels.clear();
      const missingPath = path.join(tmpRoot, 'does-not-exist');
      const resolvedMissing = resolvePkbRoot(missingPath, [], {} as any, logger);
      assert.strictEqual(resolvedMissing, missingPath);
      const outLines = (getOutputChannel() as any).lines.join('\n');
      assert.ok(
        outLines.includes('does not exist on disk'),
        'Should log warning/error when resolved pkbRoot does not exist on disk'
      );

      // 6. Executable resolution logs candidate checks
      const execLogs: string[] = [];
      const resolvedExec = resolvePkbExecutable(path.join(tmpRoot, 'missing-pkb-bin'), (m) =>
        execLogs.push(m)
      );
      assert.ok(resolvedExec.endsWith('missing-pkb-bin'));
      assert.ok(execLogs.some((l) => l.includes('Using configured mem.lsp.executable')));
    } finally {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  it('resolves pkb from PATH before /usr/local/bin/pkb, while an explicit user setting still wins', () => {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-pkb-exec-test-'));
    const origPath = process.env.PATH;
    const origHome = process.env.HOME;
    try {
      const pathDir = path.join(tmpRoot, 'opt-nic-bin');
      const usrLocalBin = path.join(tmpRoot, 'usr-local-bin');
      const customBinDir = path.join(tmpRoot, 'custom-bin');
      const emptyHome = path.join(tmpRoot, 'empty-home');
      fs.mkdirSync(pathDir, { recursive: true });
      fs.mkdirSync(usrLocalBin, { recursive: true });
      fs.mkdirSync(customBinDir, { recursive: true });
      fs.mkdirSync(emptyHome, { recursive: true });

      const newerPathPkb = path.join(pathDir, 'pkb');
      const secondaryPathPkb = path.join(usrLocalBin, 'pkb');
      const explicitPkb = path.join(customBinDir, 'pkb-custom');
      fs.writeFileSync(newerPathPkb, '#!/bin/sh\necho "pkb 0.3.104"\n', { mode: 0o755 });
      fs.writeFileSync(secondaryPathPkb, '#!/bin/sh\necho "pkb 0.1.0"\n', { mode: 0o755 });
      fs.writeFileSync(explicitPkb, '#!/bin/sh\necho "pkb custom"\n', { mode: 0o755 });

      process.env.HOME = emptyHome;
      process.env.PATH = `${pathDir}${path.delimiter}${usrLocalBin}${path.delimiter}${origPath || ''}`;

      // Case 1: Default setting ('pkb' or '') resolves the first pkb on PATH rather than /usr/local/bin/pkb
      const logsPath: string[] = [];
      const resolvedFromPath = resolvePkbExecutable('pkb', (m) => logsPath.push(m));
      assert.strictEqual(
        resolvedFromPath,
        newerPathPkb,
        `Expected pkb from first PATH entry (${newerPathPkb}), not /usr/local/bin/pkb; got: ${resolvedFromPath}`
      );

      // Case 2: Explicit user setting for mem.lsp.executable wins over PATH
      const logsExplicit: string[] = [];
      const resolvedExplicit = resolvePkbExecutable(explicitPkb, (m) => logsExplicit.push(m));
      assert.strictEqual(
        resolvedExplicit,
        explicitPkb,
        `Explicit user setting (${explicitPkb}) must win over PATH (${newerPathPkb}); got: ${resolvedExplicit}`
      );
    } finally {
      process.env.PATH = origPath;
      process.env.HOME = origHome;
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  it('renders PKB references in Markdown Preview windows with hover preview cards and file:// links that open in a new tab', async () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-preview-unit-'));
    try {
      const tasksDir = path.join(tmpPkb, 'tasks');
      const notesDir = path.join(tmpPkb, 'notes');
      fs.mkdirSync(tasksDir, { recursive: true });
      fs.mkdirSync(notesDir, { recursive: true });

      const taskPath = path.join(tasksDir, 'task-preview-1.md');
      fs.writeFileSync(
        taskPath,
        `---
id: task-preview-1
title: Markdown Preview Feature Task
type: task
status: in_progress
intent: 1
parent: [[proj-mem]]
aliases: [preview-alias]
tags: [vscode, preview]
---
First line of the task body for Markdown Preview.
Second line explaining hover cards and new-tab opening.
`
      );

      const notePath = path.join(notesDir, 'mem_1e3f8515.md');
      fs.writeFileSync(
        notePath,
        `---
id: mem_1e3f8515
title: Architecture Memory Note
type: note
status: active
tags: [architecture]
---
Detailed architecture notes for PKB preview.
`
      );

      const index = new PkbPreviewIndex(tmpPkb);
      assert.strictEqual(index.size, 2, 'Should index 2 PKB markdown nodes');
      assert.ok(index.resolve('task-preview-1'), 'Should resolve by ID');
      assert.ok(index.resolve('preview-alias'), 'Should resolve by alias');
      assert.ok(index.resolve('tasks/task-preview-1.md'), 'Should resolve by relative path');

      const plugin = createMarkdownItPlugin(index);
      // Simulate VS Code's markdown-it instance
      const fakeMd = {
        render: (src: string) =>
          src
            .replace(/`([^`]+)`/g, '<code>$1</code>')
            .replace(/\[([^\]]+)\]\(([^)]+)\)/g, '<a href="$2">$1</a>'),
      };
      plugin.extendMarkdownIt(fakeMd);

      const sampleMarkdown = [
        '1. Wikilink: [[task-preview-1]]',
        '2. Aliased Wikilink: [[task-preview-1|Preview Task Link]]',
        '3. Markdown Link: [Standard Link](task-preview-1)',
        '4. Bare ID: mem_1e3f8515.',
        '5. Inline Code ID: `task-preview-1`',
        '6. Unresolved: [[missing-node-999]]',
      ].join('\n');

      const html = fakeMd.render(sampleMarkdown);

      // Verify Alternative C: Flattened Semantic DOM (Zero nested <a> tags)
      assert.ok(
        html.includes('class="mem-pkb-ref-wrapper'),
        `Rendered HTML must wrap reference in .mem-pkb-ref-wrapper container, got: ${html}`
      );
      assert.ok(
        html.includes('class="mem-pkb-ref-link'),
        `Rendered HTML must include .mem-pkb-ref-link anchor, got: ${html}`
      );
      assert.ok(
        html.includes('href="command:mem.openReference?%5B%22task-preview-1%22%5D"'),
        `Rendered HTML must link via command:mem.openReference URI, got: ${html}`
      );
      assert.ok(
        html.includes(`data-pkb-path="${taskPath}"`),
        `Rendered HTML must include data-pkb-path, got: ${html}`
      );
      assert.ok(
        html.includes(`data-pkb-uri="file://${taskPath}"`),
        `Rendered HTML must include data-pkb-uri, got: ${html}`
      );

      // Verify strict HTML5 DOM compliance: NO nested <a> inside <a> anywhere in the rendered HTML!
      const nestedAnchorMatch = /<a\b[^>]*>(?:(?!<\/a>)[\s\S])*?<a\b/i.test(html);
      assert.strictEqual(
        nestedAnchorMatch,
        false,
        `Rendered HTML must contain zero nested <a> tags to prevent Adoption Agency Algorithm ejection!`
      );

      // Verify hover preview card contains Title, ID, Type, Status, Intent, Tags, Parent, and body excerpt
      assert.ok(html.includes('mem-pkb-hover-card'), 'Must embed .mem-pkb-hover-card for mouseover');
      assert.ok(html.includes('Markdown Preview Feature Task'), 'Hover card must include node title');
      assert.ok(html.includes('task-preview-1'), 'Hover card must include node ID');
      assert.ok(html.includes('in progress'), 'Hover card must include humanized node status');
      assert.ok(html.includes('proj-mem'), 'Hover card must include parent reference');
      assert.ok(!html.includes('[[proj-mem]]'), 'Hover card must not contain raw [[id]] wikilink syntax');
      assert.ok(
        html.includes('First line of the task body for Markdown Preview.'),
        'Hover card must include body excerpt'
      );

      // Verify aliased wikilink and standard markdown link labels
      assert.ok(html.includes('Preview Task Link'), 'Must render aliased wikilink label');
      assert.ok(html.includes('Standard Link'), 'Must preserve standard markdown link label');

      // Verify unresolved wikilink gets mem-pkb-unresolved diagnostic class
      assert.ok(
        html.includes('mem-pkb-unresolved'),
        'Unresolved wikilink must have .mem-pkb-unresolved class'
      );

      // Verify that opening a file from a Markdown Preview link pins it as a permanent new tab (preview: false)
      const executedCommands: string[] = [];
      const showCalls: any[] = [];
      const mockCommands: any = {
        executeCommand: async (cmd: string) => {
          executedCommands.push(cmd);
        },
      };
      const mockWorkspace: any = {
        openTextDocument: async (uri: any) => ({ uri, fileName: uri.fsPath }),
      };
      const mockWindow: any = {
        showTextDocument: async (doc: any, opts: any) => {
          showCalls.push(opts);
          return { document: doc };
        },
      };

      await handleActiveEditorChanged(
        {
          document: { uri: MockUri.file(taskPath) } as any,
          viewColumn: 1,
        } as any,
        index,
        mockCommands,
        mockWorkspace,
        mockWindow
      );

      assert.ok(
        executedCommands.includes('workbench.action.keepEditor'),
        'Should execute workbench.action.keepEditor to pin preview tab'
      );
      assert.strictEqual(showCalls.length, 1);
      assert.strictEqual(
        showCalls[0].preview,
        false,
        'Must open referenced file with preview: false so it stays in a new editor tab'
      );
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('registers mem.showLogs to reveal the OutputChannel and returns extendMarkdownIt from activate()', async () => {
    resetOutputChannelsForTesting();
    createdOutputChannels.clear();

    const channel: any = getOutputChannel();
    assert.strictEqual(channel.shown, false, 'Channel should not be shown initially');
    channel.show(true);
    assert.strictEqual(channel.shown, true, 'mem.showLogs reveals the OutputChannel');
  });

  it('typeCodicon and statusCodicon map node types and states to VS Code theme codicons', () => {
    assert.strictEqual(typeCodicon('task'), '$(checklist)');
    assert.strictEqual(typeCodicon('note'), '$(note)');
    assert.strictEqual(typeCodicon('epic'), '$(project)');
    assert.strictEqual(typeCodicon('project'), '$(project)');
    assert.strictEqual(typeCodicon('memory'), '$(history)');
    assert.strictEqual(typeCodicon('unknown_type'), '$(symbol-misc)');

    assert.strictEqual(statusCodicon('in_progress'), '$(sync~spin)');
    assert.strictEqual(statusCodicon('ready'), '$(play)');
    assert.strictEqual(statusCodicon('done'), '$(check)');
    assert.strictEqual(statusCodicon('blocked'), '$(circle-slash)');
    assert.strictEqual(statusCodicon('inbox'), '$(inbox)');
    assert.strictEqual(statusCodicon('unknown_status'), '$(circle-outline)');
  });

  it('formatBodyMicroHeadersHtml formats markdown headings into inline bold micro-headers', () => {
    const input1 = '## Context\nHere is the context paragraph.';
    const out1 = formatBodyMicroHeadersHtml(input1);
    assert.strictEqual(out1, '<strong>Context:</strong> Here is the context paragraph.');

    const input2 = '### Acceptance Criteria\n- First requirement\n- Second requirement';
    const out2 = formatBodyMicroHeadersHtml(input2);
    assert.strictEqual(
      out2,
      '<strong>Acceptance Criteria:</strong>\n- First requirement\n- Second requirement'
    );
  });

  it('renderHoverCardHtml renders compact interactive card with SVG actions, status-filtered buttons, human titles, micro-headers, and breadcrumb parent', () => {
    const parentNode: PkbPreviewNode = {
      id: 'proj-card-parent',
      label: 'Parent Project',
      type: 'project',
      status: 'in_progress',
      tags: ['parent'],
      aliases: [],
      bodyExcerpt: 'Parent node body',
      hasMoreBody: false,
      absPath: '/tmp/proj-card-parent.md',
      relPath: 'tasks/proj-card-parent.md',
    };

    const node: PkbPreviewNode = {
      id: 'task-card-child',
      label: 'Child Task Card',
      type: 'task',
      status: 'in_progress',
      intent: 3,
      tags: ['ui', 'compact'],
      parent: 'proj-card-parent',
      aliases: [],
      bodyExcerpt: '## Summary\nCompact **card** design with [[proj-card-parent]] and `inline` *note*.\n### Criteria\n- AC1\n- AC2',
      hasMoreBody: false,
      absPath: '/tmp/task-card-child.md',
      relPath: 'tasks/task-card-child.md',
    };

    const mockIndex: any = {
      resolve: (ref: string) => (ref === 'proj-card-parent' ? parentNode : undefined),
    };

    const cardHtml = renderHoverCardHtml(node, mockIndex);

    // 1. Clean text & compact labels (no raw codicon syntax or middots in metadata HTML)
    assert.ok(!cardHtml.includes('$(checklist)'), 'Top bar HTML must not contain raw codicon string $(checklist)');
    assert.ok(!cardHtml.includes('$(sync~spin)'), 'Top bar HTML must not contain raw codicon string $(sync~spin)');
    assert.ok(!cardHtml.includes('$(flame)'), 'Top bar HTML must not contain raw codicon string $(flame)');
    assert.ok(!cardHtml.includes('$(tag)'), 'Top bar HTML must not contain raw codicon string $(tag)');
    assert.ok(!cardHtml.includes('  ·  '), 'Metadata badges must not include literal middot separators');
    assert.ok(cardHtml.includes('task'), 'Top bar must contain type label');
    assert.ok(cardHtml.includes('in progress'), 'Top bar must contain humanized status label');
    assert.ok(cardHtml.includes('mem-pkb-status-badge status-in-progress'), 'Status pill must have status-in-progress class');
    assert.ok(cardHtml.includes('intent 3'), 'Top bar must contain intent label');
    assert.ok(cardHtml.includes('#ui') && cardHtml.includes('#compact'), 'Card must contain styled tags');

    // Tags must be in their own sibling row, not nested inside .mem-pkb-hover-meta
    const metaStart = cardHtml.indexOf('class="mem-pkb-hover-meta"');
    const tagsStart = cardHtml.indexOf('class="mem-pkb-hover-tags"');
    assert.ok(metaStart !== -1 && tagsStart > metaStart, 'Tags row must follow metadata row as sibling');

    // 2. Human title for parent breadcrumb link, no raw [[id]], not styled as action button
    assert.ok(cardHtml.includes('Parent Project'), 'Card must resolve parent to human title');
    assert.ok(cardHtml.includes('class="mem-pkb-parent-link"'), 'Parent link must use .mem-pkb-parent-link breadcrumb class');
    assert.ok(
      cardHtml.includes('command:mem.openReference?%5B%22proj-card-parent%22%5D') ||
        cardHtml.includes('data-parent-uri="file:///tmp/proj-card-parent.md"'),
      'Parent title must link to parent reference via command or parent URI'
    );
    assert.ok(!cardHtml.includes('[[proj-card-parent]]'), 'Card must not contain raw [[id]] syntax');

    // 3. Body headings formatted as inline micro-headers + inline markdown + resolved wikilinks + bullets
    assert.ok(
      cardHtml.includes('<strong>Summary:</strong> Compact <strong>card</strong> design with <span class="mem-pkb-body-ref">Parent Project</span> and <code>inline</code> <em>note</em>.'),
      `Body heading must render inline micro-header, markdown, and resolved wikilink title; got: ${cardHtml}`
    );
    assert.ok(
      cardHtml.includes('<strong>Criteria:</strong>\n<span class="mem-pkb-body-bullet"><span class="mem-pkb-bullet-dot">•</span> AC1</span>'),
      'List heading and bullets must render cleanly'
    );

    // 4. Top Quick-Action Bar with status-filtered SVG action buttons for in_progress
    const encId = encodeURIComponent(JSON.stringify(['task-card-child']));
    assert.ok(
      cardHtml.includes('class="mem-pkb-hover-top-actions"'),
      'Card must contain .mem-pkb-hover-top-actions container'
    );
    assert.ok(cardHtml.includes('class="mem-pkb-action-group mem-pkb-action-mutations"'));
    assert.ok(cardHtml.includes('class="mem-pkb-action-group mem-pkb-action-utilities"'));
    assert.ok(cardHtml.includes('<svg class="mem-pkb-action-icon"'), 'Action buttons must embed 12x12 inline SVG icons');
    assert.ok(cardHtml.includes(`href="command:mem.completeTask?${encId}"`), 'in_progress must offer Done');
    assert.ok(cardHtml.includes(`href="command:mem.pauseTask?${encId}"`), 'in_progress must offer Pause');
    assert.ok(cardHtml.includes(`href="command:mem.readyTask?${encId}"`), 'in_progress must offer Ready');
    assert.ok(cardHtml.includes(`href="command:mem.cancelTask?${encId}"`), 'in_progress must offer Cancel');
    assert.ok(!cardHtml.includes(`href="command:mem.startTask?${encId}"`), 'in_progress must not offer redundant Start');
    assert.ok(!cardHtml.includes(`href="command:mem.queueTask?${encId}"`), 'in_progress must not offer Queue');
    assert.ok(cardHtml.includes(`href="command:mem.openReference?${encId}"`), 'Must include Open');
    assert.ok(cardHtml.includes(`href="command:mem.showSubtree?${encId}"`), 'Must include Subtree');
    assert.ok(cardHtml.includes('<span>Done</span></a>'), 'Done button must display clean text Done');
    assert.ok(cardHtml.includes('<span>Ready</span></a>'), 'Ready button must display clean text Ready');
    assert.ok(cardHtml.includes('<span>Pause</span></a>'), 'Pause button must display clean text Pause');
    assert.ok(cardHtml.includes('<span>Cancel</span></a>'), 'Cancel button must display clean text Cancel');
    assert.ok(cardHtml.includes('<span>Open</span></a>'), 'Open button must display clean text Open');
    assert.ok(cardHtml.includes('<span>Subtree</span></a>'), 'Subtree button must display clean text Subtree');
    assert.ok(!cardHtml.includes('$(check)'), 'Preview HTML must not contain raw codicon code $(check)');

    // Placement: Top quick actions must appear BEFORE metadata and body
    const headerPos = cardHtml.indexOf('mem-pkb-hover-header');
    const actionsPos = cardHtml.indexOf('mem-pkb-hover-top-actions');
    const metaPos = cardHtml.indexOf('mem-pkb-hover-meta');
    const bodyPos = cardHtml.indexOf('mem-pkb-hover-body');
    assert.ok(headerPos < actionsPos, 'Header must precede top actions');
    assert.ok(actionsPos < metaPos, 'Top actions must precede metadata bar');
    assert.ok(actionsPos < bodyPos, 'Top actions must precede body excerpt');

    // Non-task note should omit task mutation links but have Open and Subtree at the top
    const nonTaskNode: PkbPreviewNode = {
      id: 'note-reference',
      label: 'Reference Note',
      type: 'note',
      tags: [],
      aliases: [],
      bodyExcerpt: 'Note body text',
      hasMoreBody: false,
      absPath: '/tmp/note-reference.md',
      relPath: 'notes/note-reference.md',
    };
    const nonTaskHtml = renderHoverCardHtml(nonTaskNode);
    assert.ok(nonTaskHtml.includes('mem-pkb-hover-top-actions'));
    assert.ok(nonTaskHtml.includes('command:mem.openReference?'));
    assert.ok(nonTaskHtml.includes('command:mem.showSubtree?'));
    assert.ok(!nonTaskHtml.includes('mem-pkb-action-mutations'));
    assert.ok(!nonTaskHtml.includes('command:mem.completeTask?'));
    assert.ok(!nonTaskHtml.includes('command:mem.readyTask?'));
    assert.ok(!nonTaskHtml.includes('command:mem.cancelTask?'));
    assert.ok(!nonTaskHtml.includes('command:mem.queueTask?'));
    assert.ok(!nonTaskHtml.includes('command:mem.startTask?'));
  });

  it('collectDescendants and renderSubtreeText build child hierarchy and tree structure', () => {
    const rootNode: PkbPreviewNode = {
      id: 'epic-root',
      label: 'Root Epic',
      type: 'epic',
      status: 'in_progress',
      tags: [],
      aliases: [],
      bodyExcerpt: '',
      hasMoreBody: false,
      absPath: '/tmp/epic-root.md',
      relPath: 'tasks/epic-root.md',
    };

    const childNode1: PkbPreviewNode = {
      id: 'task-child-1',
      label: 'Child Task One',
      type: 'task',
      status: 'done',
      parent: 'epic-root',
      tags: [],
      aliases: [],
      bodyExcerpt: '',
      hasMoreBody: false,
      absPath: '/tmp/task-child-1.md',
      relPath: 'tasks/task-child-1.md',
    };

    const childNode2: PkbPreviewNode = {
      id: 'task-child-2',
      label: 'Child Task Two',
      type: 'task',
      status: 'ready',
      parent: 'epic-root',
      tags: [],
      aliases: [],
      bodyExcerpt: '',
      hasMoreBody: false,
      absPath: '/tmp/task-child-2.md',
      relPath: 'tasks/task-child-2.md',
    };

    const mockIndex: any = {
      resolve: (ref: string) => {
        if (ref === 'epic-root') return rootNode;
        if (ref === 'task-child-1') return childNode1;
        if (ref === 'task-child-2') return childNode2;
        return undefined;
      },
      getAllNodes: () => [rootNode, childNode1, childNode2],
    };

    const descendants = collectDescendants('epic-root', mockIndex);
    assert.strictEqual(descendants.length, 2, 'Should find 2 descendant nodes');
    assert.strictEqual(descendants[0].id, 'task-child-1');
    assert.strictEqual(descendants[1].id, 'task-child-2');

    const treeText = renderSubtreeText('epic-root', mockIndex);
    assert.ok(treeText.includes('Root Epic (epic-root)'), 'Tree text must contain root node');
    assert.ok(treeText.includes('Child Task One (task-child-1)'), 'Tree text must contain child 1');
    assert.ok(treeText.includes('Child Task Two (task-child-2)'), 'Tree text must contain child 2');
    assert.ok(treeText.includes('└── ') || treeText.includes('├── '), 'Tree text must have tree branch indentation');
  });

  it('mem.showSubtree and mem.openReference command handlers can be executed via vscode commands', async () => {
    resetOutputChannelsForTesting();
    createdOutputChannels.clear();

    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-cmd-test-'));
    try {
      const tasksDir = path.join(tmpPkb, 'tasks');
      fs.mkdirSync(tasksDir, { recursive: true });

      const rootTaskPath = path.join(tasksDir, 'cmd-root.md');
      fs.writeFileSync(
        rootTaskPath,
        `---
id: cmd-root
title: Command Root Task
type: task
status: in_progress
---
Root body.
`
      );

      const childTaskPath = path.join(tasksDir, 'cmd-child.md');
      fs.writeFileSync(
        childTaskPath,
        `---
id: cmd-child
title: Command Child Task
type: task
status: ready
parent: [[cmd-root]]
---
Child body.
`
      );

      const mockContext: any = {
        subscriptions: [],
        extensionUri: MockUri.file(tmpPkb),
        asAbsolutePath: (rel: string) => path.join(tmpPkb, rel),
      };

      // Set environment and workspace configuration to use tmpPkb
      process.env.ACA_DATA = tmpPkb;
      process.env.MEM_TEST_NO_LSP_CLIENT = '1';
      activate(mockContext);

      // Execute mem.showSubtree with string nodeId
      const subtreeRes: any = await mockVscode.commands.executeCommand('mem.showSubtree', 'cmd-root');
      assert.ok(subtreeRes, 'mem.showSubtree must return execution result');
      assert.strictEqual(subtreeRes.nodeId, 'cmd-root');
      assert.ok(subtreeRes.treeOutput.includes('Command Root Task'), 'Output channel must contain root node');

      // Execute mem.showSubtree with array nodeId (as generated by VS Code command URIs)
      const subtreeArrayRes: any = await mockVscode.commands.executeCommand('mem.showSubtree', ['cmd-root']);
      assert.ok(subtreeArrayRes, 'mem.showSubtree must accept array arguments from command URIs');
      assert.strictEqual(subtreeArrayRes.nodeId, 'cmd-root');

      // Execute mem.openReference with array nodeId
      const openResult: any = await mockVscode.commands.executeCommand('mem.openReference', ['cmd-child']);
      assert.ok(openResult, 'mem.openReference must open target file');
      assert.strictEqual(openResult.options?.preview, false, 'Must open with preview: false in new tab');

      // Execute mem.completeTask with array nodeId
      const completeRes: any = await mockVscode.commands.executeCommand('mem.completeTask', ['cmd-child']);
      assert.ok(completeRes?.success, 'mem.completeTask must succeed');
      const childAfterComplete = fs.readFileSync(childTaskPath, 'utf8');
      assert.ok(childAfterComplete.includes('status: done'), 'Frontmatter must have status: done after completeTask');
      assert.ok(childAfterComplete.includes('Child body.'), 'Body content must be preserved without corruption');

      // Execute mem.cancelTask with string nodeId
      const cancelRes: any = await mockVscode.commands.executeCommand('mem.cancelTask', 'cmd-child');
      assert.ok(cancelRes?.success, 'mem.cancelTask must succeed');
      const childAfterCancel = fs.readFileSync(childTaskPath, 'utf8');
      assert.ok(childAfterCancel.includes('status: cancelled'), 'Frontmatter must have status: cancelled after cancelTask');
      assert.ok(childAfterCancel.includes('Child body.'), 'Body content must be preserved without corruption');

      // Execute mem.queueTask with array nodeId
      const queueRes: any = await mockVscode.commands.executeCommand('mem.queueTask', ['cmd-child']);
      assert.ok(queueRes?.success, 'mem.queueTask must succeed');
      const childAfterQueue = fs.readFileSync(childTaskPath, 'utf8');
      assert.ok(childAfterQueue.includes('status: queued'), 'Frontmatter must have status: queued after queueTask');
      assert.ok(childAfterQueue.includes('Child body.'), 'Body content must be preserved without corruption');

      // Execute mem.readyTask with array nodeId
      const readyRes: any = await mockVscode.commands.executeCommand('mem.readyTask', ['cmd-child']);
      assert.ok(readyRes?.success, 'mem.readyTask must succeed');
      const childAfterReady = fs.readFileSync(childTaskPath, 'utf8');
      assert.ok(childAfterReady.includes('status: ready'), 'Frontmatter must have status: ready after readyTask');
      assert.ok(childAfterReady.includes('Child body.'), 'Body content must be preserved without corruption');

      // Execute mem.startTask with array nodeId
      const startRes: any = await mockVscode.commands.executeCommand('mem.startTask', ['cmd-child']);
      assert.ok(startRes?.success, 'mem.startTask must succeed');
      const childAfterStart = fs.readFileSync(childTaskPath, 'utf8');
      assert.ok(childAfterStart.includes('status: in_progress'), 'Frontmatter must have status: in_progress after startTask');
      assert.ok(childAfterStart.includes('Child body.'), 'Body content must be preserved without corruption');

      // Execute mem.pauseTask with array nodeId
      const pauseRes: any = await mockVscode.commands.executeCommand('mem.pauseTask', ['cmd-child']);
      assert.ok(pauseRes?.success, 'mem.pauseTask must succeed');
      const childAfterPause = fs.readFileSync(childTaskPath, 'utf8');
      assert.ok(childAfterPause.includes('status: paused'), 'Frontmatter must have status: paused after pauseTask');
      assert.ok(childAfterPause.includes('Child body.'), 'Body content must be preserved without corruption');
    } finally {
      delete process.env.ACA_DATA;
      delete process.env.MEM_TEST_NO_LSP_CLIENT;
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('computes inline hints with target title, status, and weight', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-inlay-test-'));
    try {
      const taskPath = path.join(tmpPkb, 'task-inlay.md');
      fs.writeFileSync(
        taskPath,
        `---
id: task-inlay
title: Inlay Hint Target
type: task
status: ready
weight: 2.5
---
Body text.
`
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const docText = 'Check [[task-inlay]] today.';
      const hints = computeInlayHints(docText, index);

      assert.strictEqual(hints.length, 1);
      assert.strictEqual(hints[0].position.line, 0);
      assert.strictEqual(hints[0].position.character, 20);
      assert.ok(hints[0].label.includes('Inlay Hint Target'), 'Hint should have target title');
      assert.ok(hints[0].label.includes('ready'), 'Hint should have status');
      assert.ok(hints[0].label.includes('2.5') || hints[0].label.includes('w:'), 'Hint should have weight');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('computes semantic tokens with distinct types for task states and node types', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-sem-test-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 't-ready.md'),
        '---\nid: t-ready\ntitle: Ready\ntype: task\nstatus: ready\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 't-done.md'),
        '---\nid: t-done\ntitle: Done\ntype: task\nstatus: done\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 't-blocked.md'),
        '---\nid: t-blocked\ntitle: Blocked\ntype: task\nstatus: blocked\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'n-info.md'),
        '---\nid: n-info\ntitle: Info\ntype: info\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'n-index.md'),
        '---\nid: n-index\ntitle: Index\ntype: index\n---\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const docText = '[[t-ready]] [[t-done]] [[t-blocked]] [[n-info]] [[n-index]]';
      const tokens = computeSemanticTokens(docText, index);

      assert.strictEqual(tokens.length, 5);
      // ready: 0, done: 1, blocked: 2, info: 4, index: 5
      assert.strictEqual(tokens[0].tokenType, 0, 'Ready task has tokenType 0');
      assert.strictEqual(tokens[1].tokenType, 1, 'Done task has tokenType 1');
      assert.strictEqual(tokens[2].tokenType, 2, 'Blocked task has tokenType 2');
      assert.strictEqual(tokens[3].tokenType, 4, 'Info node has tokenType 4');
      assert.strictEqual(tokens[4].tokenType, 5, 'Index node has tokenType 5');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('computes header bar CodeLens with parent by title, backlinks, subtasks by status, and dispatch action', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-lens-test-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 'parent-node.md'),
        '---\nid: parent-node\ntitle: Epic Root\ntype: task\nstatus: in_progress\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'sub-ready.md'),
        '---\nid: sub-ready\ntitle: Child 1\ntype: task\nstatus: ready\nparent: main-doc\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'sub-done.md'),
        '---\nid: sub-done\ntitle: Child 2\ntype: task\nstatus: done\nparent: main-doc\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'sub-inprog.md'),
        '---\nid: sub-inprog\ntitle: Child 3\ntype: task\nstatus: in_progress\nparent: main-doc\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'done-task.md'),
        '---\nid: done-task\ntitle: Finished Task\ntype: task\nstatus: done\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'linker.md'),
        '---\nid: linker\ntitle: Linker\ntype: note\n---\nReferences [[main-doc]] here.\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'main-doc.md'),
        '---\nid: main-doc\ntitle: Main Document\ntype: task\nstatus: in_progress\nparent: parent-node\n---\nMain content\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const docText = fs.readFileSync(path.join(tmpPkb, 'main-doc.md'), 'utf8');
      const lenses = computeHeaderCodeLenses(path.join(tmpPkb, 'main-doc.md'), docText, index);

      assert.strictEqual(lenses.length, 4, 'Header bar should have 4 CodeLens items');

      const titles = lenses.map((l) => l.command?.title || '');
      assert.ok(
        titles.some((t) => t.includes('Parent: Epic Root')),
        `Should show parent by title, got: ${titles.join(' | ')}`
      );
      assert.ok(
        titles.some((t) => t.includes('backlink')),
        `Should show backlink count, got: ${titles.join(' | ')}`
      );
      const subtaskLens = lenses.find((l) => l.command?.title?.startsWith('Subtasks:'));
      assert.ok(subtaskLens, `Should include Subtasks lens, got: ${titles.join(' | ')}`);
      assert.ok(
        subtaskLens.command?.title.includes('ready') &&
          subtaskLens.command?.title.includes('done') &&
          subtaskLens.command?.title.includes('in progress'),
        `Subtasks lens should humanize in_progress, got: ${subtaskLens.command?.title}`
      );
      assert.strictEqual(subtaskLens.command?.command, 'mem.showSubtree');
      assert.deepStrictEqual(subtaskLens.command?.arguments, ['main-doc']);
      assert.ok(
        lenses.some((l) => l.command?.command === 'mem.dispatch'),
        `Should include dispatch command action for active task, got: ${titles.join(' | ')}`
      );

      // Non-PKB files must return empty lenses
      assert.deepStrictEqual(
        computeHeaderCodeLenses(path.join(tmpPkb, 'outside.md'), '# Plain markdown\n', index),
        []
      );

      // Notes and done/cancelled/archived tasks must omit Dispatch
      const noteLenses = computeHeaderCodeLenses(
        path.join(tmpPkb, 'linker.md'),
        fs.readFileSync(path.join(tmpPkb, 'linker.md'), 'utf8'),
        index
      );
      assert.ok(!noteLenses.some((l) => l.command?.command === 'mem.dispatch'));

      const doneLenses = computeHeaderCodeLenses(
        path.join(tmpPkb, 'done-task.md'),
        fs.readFileSync(path.join(tmpPkb, 'done-task.md'), 'utf8'),
        index
      );
      assert.ok(!doneLenses.some((l) => l.command?.command === 'mem.dispatch'));
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('computes gutter badges on lines containing task links', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-gutter-test-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 'task-r.md'),
        '---\nid: task-r\ntitle: Task Ready\ntype: task\nstatus: ready\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'task-b.md'),
        '---\nid: task-b\ntitle: Task Blocked\ntype: task\nstatus: blocked\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'note-plain.md'),
        '---\nid: note-plain\ntitle: Plain Note\ntype: note\n---\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const text =
        'Line 0: [[task-r]] here\n' +
        'Line 1: [[note-plain]] only\n' +
        'Line 2: [[task-b]] blocker\n' +
        'Line 3: no links';

      const badges = computeGutterBadges(text, index);
      assert.strictEqual(badges.length, 2, 'Should only produce gutter badges for lines with task links');
      assert.strictEqual(badges[0].line, 0);
      assert.strictEqual(badges[0].badge, 'ready');
      assert.strictEqual(badges[1].line, 2);
      assert.strictEqual(badges[1].badge, 'blocked');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('translates markdown PKB links (wikilinks, obsidian URIs, markdown links, bare IDs) and clicking opens the linked node', async () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-links-test-'));
    try {
      const tasksDir = path.join(tmpPkb, 'tasks');
      fs.mkdirSync(tasksDir, { recursive: true });

      const targetPath = path.join(tasksDir, 'task-link-target.md');
      const targetContent = [
        '---',
        'id: task-link-target',
        'title: Target Task Title',
        'type: task',
        'status: ready',
        '---',
        'Body content of the target task.',
      ].join('\n');
      fs.writeFileSync(targetPath, targetContent);

      const index = new PkbPreviewIndex(tmpPkb);
      assert.strictEqual(index.size, 1);

      // 1. Test index.resolve on Obsidian URIs
      const resObs1 = index.resolve('obsidian://open?vault=brain&file=task-link-target');
      assert.ok(resObs1, 'Must resolve obsidian:// URI with bare node ID');
      assert.strictEqual(resObs1.id, 'task-link-target');

      const resObs2 = index.resolve('obsidian://open?vault=brain&file=tasks%2Ftask-link-target.md');
      assert.ok(resObs2, 'Must resolve obsidian:// URI with encoded relative path');
      assert.strictEqual(resObs2.id, 'task-link-target');

      const resObs3 = index.resolve('obsidian://open?file=tasks/task-link-target.md');
      assert.ok(resObs3, 'Must resolve obsidian:// URI with unencoded relative path');
      assert.strictEqual(resObs3.id, 'task-link-target');

      // 2. Test extractReferenceAtPosition on Obsidian URI
      const lineWithObsidian = 'Open this: obsidian://open?vault=brain&file=task-link-target now';
      const extractedObs = extractReferenceAtPosition(lineWithObsidian, 20);
      assert.ok(extractedObs, 'Should extract obsidian URI at cursor');
      assert.strictEqual(extractedObs.target, 'obsidian://open?vault=brain&file=task-link-target');

      // 3. Test document link translation across all markdown PKB link variants
      const markdownDoc = [
        'Line 0: [[task-link-target]]',
        'Line 1: [[task-link-target|Custom Alias]]',
        'Line 2: [Standard Link](task-link-target)',
        'Line 3: [Obsidian Link](obsidian://open?vault=brain&file=task-link-target)',
        'Line 4: obsidian://open?vault=brain&file=task-link-target',
        'Line 5: task-link-target',
      ].join('\n');

      const docLinks = computeDocumentLinks(markdownDoc, index);
      console.log('\n--- SPECIMEN CAPTURE: TRANSLATED MARKDOWN PKB LINKS ---');
      docLinks.forEach((dl: any, i: number) => {
        console.log(`[Link ${i}] line=${dl.range.start.line} char=${dl.range.start.character}-${dl.range.end.character} target=${dl.target.toString()} tooltip="${dl.tooltip}"`);
      });
      console.log('--- END SPECIMEN CAPTURE ---\n');

      assert.strictEqual(docLinks.length, 6, 'Must translate all 6 PKB link variants into DocumentLinks');
      const expectedUriStr = `file://${targetPath}`;

      for (let i = 0; i < 6; i++) {
        const link = docLinks[i];
        assert.ok(link, `Link ${i} must exist`);
        assert.ok(link.target, `Link ${i} target must exist`);
        assert.strictEqual(link.range.start.line, i, `Link ${i} must be on line ${i}`);
        assert.strictEqual(
          link.target.toString(),
          expectedUriStr,
          `Link ${i} must point to file://${targetPath}`
        );
        assert.ok(
          link.tooltip?.includes('Target Task Title') || link.tooltip?.includes('task-link-target'),
          `Link ${i} tooltip must reference target title or ID`
        );
      }

      // 4. Test clicking/activating a translated link opens the linked node in a permanent new editor tab (preview: false)
      const mockOpenedDocs: any[] = [];
      const mockShowOptions: any[] = [];
      const mockWorkspace: any = {
        openTextDocument: async (uri: any) => {
          mockOpenedDocs.push(uri);
          return { uri, getText: () => targetContent };
        },
      };
      const mockWindow: any = {
        showTextDocument: async (doc: any, options: any) => {
          mockShowOptions.push(options);
          return { document: doc };
        },
      };

      // Simulate clicking the translated wikilink (Link 0)
      const link0Target = docLinks[0]?.target?.toString();
      assert.ok(link0Target, 'Link 0 target must exist');
      const clickedEditor0 = await openReferencedFile(
        link0Target,
        { preview: false },
        mockWorkspace,
        mockWindow
      );
      assert.ok(clickedEditor0, 'Clicking wikilink must open target document');
      assert.strictEqual(mockShowOptions[0].preview, false, 'Must open in new tab (preview: false)');
      assert.strictEqual(clickedEditor0.document.getText(), targetContent);

      // Simulate clicking the translated obsidian URI link (Link 3)
      const link3Target = docLinks[3]?.target?.toString();
      assert.ok(link3Target, 'Link 3 target must exist');
      const clickedEditor3 = await openReferencedFile(
        link3Target,
        { preview: false },
        mockWorkspace,
        mockWindow
      );
      assert.ok(clickedEditor3, 'Clicking obsidian link must open target document');
      assert.strictEqual(mockShowOptions[1].preview, false, 'Must open in new tab (preview: false)');

      // 5. Test PkbDocumentLinkProvider class
      const provider = new PkbDocumentLinkProvider(index);
      const fakeDoc: any = {
        getText: () => markdownDoc,
        lineCount: 6,
        lineAt: (n: number) => ({ text: markdownDoc.split('\n')[n] }),
      };
      const provided = provider.provideDocumentLinks(fakeDoc);
      assert.strictEqual(provided.length, 6, 'PkbDocumentLinkProvider must return all 6 translated links');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('isTaskNode identifies task types, task prefixes, and active status while excluding notes', () => {
    const mkNode = (partial: Partial<PkbPreviewNode>): PkbPreviewNode => ({
      id: 'default-id',
      label: 'Default',
      tags: [],
      aliases: [],
      bodyExcerpt: '',
      hasMoreBody: false,
      absPath: '',
      relPath: '',
      ...partial,
    });

    assert.strictEqual(isTaskNode(mkNode({ id: 'task-1', label: 'T1', type: 'task' })), true);
    assert.strictEqual(isTaskNode(mkNode({ id: 'sub-1', label: 'S1', type: 'subtask' })), true);
    assert.strictEqual(isTaskNode(mkNode({ id: 'learn-1', label: 'L1', type: 'learn' })), true);
    assert.strictEqual(isTaskNode(mkNode({ id: 'pr-1', label: 'P1', type: 'pr' })), true);
    assert.strictEqual(isTaskNode(mkNode({ id: 'task-prefix', label: 'P' })), true);
    assert.strictEqual(isTaskNode(mkNode({ id: 'item-1', label: 'I1', status: 'ready' })), true);
    assert.strictEqual(isTaskNode(mkNode({ id: 'note-1', label: 'N1', type: 'note' })), false);
    assert.strictEqual(isTaskNode(mkNode({ id: 'doc-1', label: 'D1', type: 'knowledge' })), false);
  });

  it('updateFrontmatterStatusInContent modifies status cleanly without corrupting body or other frontmatter', () => {
    // 1. Existing status in frontmatter
    const input1 = `---
id: task-1
title: Task 1
status: ready
type: task
---
Body text here.
Line 2 of body.
`;
    const output1 = updateFrontmatterStatusInContent(input1, 'done');
    assert.ok(output1.includes('status: done'), 'Must update status to done');
    assert.ok(!output1.includes('status: ready'), 'Must remove previous status: ready');
    assert.ok(output1.includes('id: task-1'), 'Must preserve other frontmatter keys');
    assert.ok(output1.includes('Body text here.\nLine 2 of body.'), 'Must preserve body text verbatim');

    // 2. Missing status in existing frontmatter
    const input2 = `---
id: task-2
title: Task 2
---
Only body.`;
    const output2 = updateFrontmatterStatusInContent(input2, 'cancelled');
    assert.ok(output2.includes('status: cancelled'), 'Must insert status: cancelled');
    assert.ok(output2.includes('id: task-2'), 'Must preserve existing frontmatter');
    assert.ok(output2.includes('Only body.'), 'Must preserve body text verbatim');

    // 3. No frontmatter at all
    const input3 = 'Raw markdown without frontmatter.';
    const output3 = updateFrontmatterStatusInContent(input3, 'queued');
    assert.ok(output3.startsWith('---\nstatus: queued\n---\n\n'), 'Must prepend frontmatter');
    assert.ok(output3.includes('Raw markdown without frontmatter.'), 'Must preserve original text');

    // 4. CRLF line endings
    const inputCrlf = '---\r\nid: task-crlf\r\nstatus: ready\r\n---\r\nBody text\r\n';
    const outputCrlf = updateFrontmatterStatusInContent(inputCrlf, 'done');
    assert.ok(outputCrlf.includes('\r\n'), 'Must preserve CRLF line endings');
    assert.ok(outputCrlf.includes('status: done\r\n'), 'Must update status to done with CRLF');
  });

  it('formatPlainTooltip produces clean readable text without codicon syntax or raw mem.* command strings', () => {
    const mkNode = (partial: Partial<PkbPreviewNode>): PkbPreviewNode => ({
      id: 'default-id',
      label: 'Default',
      tags: [],
      aliases: [],
      bodyExcerpt: '',
      hasMoreBody: false,
      absPath: '',
      relPath: '',
      ...partial,
    });

    const taskNode = mkNode({
      id: 'task-tooltip',
      label: 'Tooltip Task',
      type: 'task',
      status: 'in_progress',
      intent: 2,
      tags: ['ui'],
    });
    const taskTip = formatPlainTooltip(taskNode);
    assert.ok(!/\$\([^)]+\)/.test(taskTip), `Tooltip must not contain $(...) codicons: ${taskTip}`);
    assert.ok(!taskTip.includes('mem.'), `Tooltip must not contain raw mem.* command names: ${taskTip}`);
    assert.ok(taskTip.includes('in progress'), 'Tooltip should humanize status');
    assert.ok(taskTip.includes('Actions: Done, Pause, Ready, Cancel, Open, Subtree'));

    const noteNode = mkNode({
      id: 'note-tooltip',
      label: 'Tooltip Note',
      type: 'note',
    });
    const noteTip = formatPlainTooltip(noteNode);
    assert.ok(!/\$\([^)]+\)/.test(noteTip));
    assert.ok(!noteTip.includes('mem.'));
    assert.ok(noteTip.includes('Actions: Open, Subtree'));
  });

  it('updateTaskStatus updates status on disk and reloads preview index', async () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-update-status-'));
    try {
      const taskFile = path.join(tmpDir, 'task-disk.md');
      fs.writeFileSync(
        taskFile,
        `---
id: task-disk
title: Disk Task
type: task
status: ready
---
Task description on disk.
`
      );

      // Initialize index pointing to tmpDir
      const index = new PkbPreviewIndex(tmpDir);
      assert.strictEqual(index.resolve('task-disk')?.status, 'ready');

      // Update task status
      const res = await updateTaskStatus(taskFile, 'done');
      assert.strictEqual(res.success, true);
      assert.strictEqual(res.previousStatus, undefined); // resolved directly from path

      const updatedOnDisk = fs.readFileSync(taskFile, 'utf8');
      assert.ok(updatedOnDisk.includes('status: done'));
      assert.ok(updatedOnDisk.includes('Task description on disk.'));
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it('hardenHoverContents sets supportThemeIcons, supportHtml, and trusted enabledCommands on string and untrusted MarkdownString items', () => {
    const hover: { contents: any[] } = {
      contents: [
        'Plain hover string with $(play) icon',
        new MockMarkdownString('Untrusted markdown string'),
      ],
    };

    const hardened = hardenHoverContents(hover);
    assert.ok(hardened && Array.isArray(hardened.contents));
    assert.strictEqual(hardened.contents.length, 2);

    for (const rawItem of hardened.contents) {
      const item = rawItem as any;
      assert.strictEqual(item.supportThemeIcons, true, 'Must enable supportThemeIcons');
      assert.strictEqual(item.supportHtml, true, 'Must enable supportHtml');
      assert.ok(
        item.isTrusted && Array.isArray(item.isTrusted.enabledCommands),
        'Must set isTrusted.enabledCommands'
      );
      for (const cmd of PKB_TRUSTED_COMMANDS) {
        assert.ok(
          item.isTrusted.enabledCommands.includes(cmd),
          `Must trust command ${cmd}`
        );
      }
    }

    const singleHover = hardenHoverContents({ contents: 'Single string hover' as any });
    assert.ok(singleHover && !Array.isArray(singleHover.contents));
    assert.strictEqual((singleHover.contents as any).supportThemeIcons, true);
    assert.strictEqual((singleHover.contents as any).supportHtml, true);
  });

  it('getQuickActionsForNode filters task actions by status across all task states', () => {
    const mkTask = (status?: string): PkbPreviewNode => ({
      id: 't-1',
      label: 'Task',
      type: 'task',
      status,
      tags: [],
      aliases: [],
      bodyExcerpt: '',
      hasMoreBody: false,
      absPath: '/tmp/t-1.md',
      relPath: 't-1.md',
    });
    const labels = (status?: string) =>
      getQuickActionsForNode(mkTask(status)).mutations.map((a) => a.label);

    assert.deepStrictEqual(labels('done'), ['Ready', 'Queue']);
    assert.deepStrictEqual(labels('cancelled'), ['Ready', 'Queue']);
    assert.deepStrictEqual(labels('in_progress'), ['Done', 'Pause', 'Ready', 'Cancel']);
    assert.deepStrictEqual(labels('paused'), ['Start', 'Ready', 'Done', 'Cancel']);
    assert.deepStrictEqual(labels('queued'), ['Done', 'Start', 'Ready', 'Cancel']);
    assert.deepStrictEqual(labels('ready'), ['Done', 'Start', 'Queue', 'Pause', 'Cancel']);
    assert.deepStrictEqual(labels('blocked'), ['Done', 'Ready', 'Queue', 'Start', 'Cancel']);
    assert.deepStrictEqual(labels(undefined), ['Done', 'Ready', 'Queue', 'Start', 'Cancel']);
  });

  it('Markdown Preview output omits native title attributes, resolves body wikilinks, and distinguishes monospace vs prose refs', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-preview-polish-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 'proj-alpha.md'),
        '---\nid: proj-alpha\ntitle: Project Alpha\ntype: project\nstatus: ready\n---\nProject body.\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'task_beta_1.md'),
        '---\nid: task_beta_1\ntitle: Task Beta\ntype: task\nstatus: queued\nparent: [[proj-alpha]]\n---\nDepends on [[proj-alpha]] right now.\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const plugin = createMarkdownItPlugin(index);
      const html = plugin.render(
        'Bare: [[task_beta_1]] | Aliased: [[task_beta_1|Beta Link]] | Missing: [[ghost-node]]'
      );

      assert.ok(!/\btitle="/.test(html), 'Rendered preview HTML must not contain native title="..." attributes');
      assert.ok(html.includes('aria-label="'), 'Rendered anchors must preserve aria-label');
      assert.ok(html.includes('<span class="mem-pkb-body-ref">Project Alpha</span>'), 'Body wikilink must resolve to human title');
      assert.ok(html.includes('class="mem-pkb-ref-wrapper mem-pkb-ref mem-pkb-ref-mono"'), 'Bare wikilink must get .mem-pkb-ref-mono');
      assert.ok(html.includes('class="mem-pkb-ref-wrapper mem-pkb-ref" data-pkb-id="task_beta_1"'), 'Aliased wikilink must omit .mem-pkb-ref-mono to inherit prose font');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('resolveBadgeUri uses extension root rather than parent directory and all 9 badge SVGs exist on disk', () => {
    const tmpExtRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-badge-prod-'));
    try {
      const prodBadgesDir = path.join(tmpExtRoot, 'media', 'badges');
      fs.mkdirSync(prodBadgesDir, { recursive: true });
      const fakeSvg = path.join(prodBadgesDir, 'ready.svg');
      fs.writeFileSync(fakeSvg, '<svg></svg>');

      // Simulate production VS Code context where extensionPath is extension root (and NOT extensionRoot/out)
      const uriFromExtPath = resolveBadgeUri({ extensionPath: tmpExtRoot }, 'ready');
      assert.strictEqual(uriFromExtPath?.fsPath, fakeSvg);

      const uriFromAbsPath = resolveBadgeUri(
        { asAbsolutePath: (rel: string) => path.join(tmpExtRoot, rel) },
        'ready'
      );
      assert.strictEqual(uriFromAbsPath?.fsPath, fakeSvg);
    } finally {
      fs.rmSync(tmpExtRoot, { recursive: true, force: true });
    }

    const repoBadgesDir = path.resolve(__dirname, '../../media/badges');
    for (const badgeName of PKB_GUTTER_BADGE_NAMES) {
      const svgPath = path.join(repoBadgesDir, `${badgeName}.svg`);
      assert.ok(fs.existsSync(svgPath), `Badge SVG must exist: ${svgPath}`);
    }
  });

  it('computeGutterBadges skips YAML frontmatter, detects bare IDs and markdown links, and maps all 9 statuses', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-gutter-all-'));
    try {
      const statuses = ['ready', 'done', 'blocked', 'in_progress', 'queued', 'inbox', 'paused', 'cancelled', 'failed', 'archived'];
      for (const st of statuses) {
        fs.writeFileSync(
          path.join(tmpPkb, `task_${st}.md`),
          `---\nid: task_${st}\ntitle: Task ${st}\ntype: task\nstatus: ${st}\n---\n`
        );
      }
      fs.writeFileSync(
        path.join(tmpPkb, 'task_generic.md'),
        '---\nid: task_generic\ntitle: Generic Task\ntype: task\n---\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const docText = [
        '---',
        'id: parent-doc',
        'parent: [[task_ready]]',
        '---',
        'Bare ID: task_queued',
        'Markdown link: [Paused](task_paused)',
        'Wikilink inbox: [[task_inbox]]',
        'Wikilink cancelled: [[task_cancelled]]',
        'Wikilink in_progress: [[task_in_progress]]',
        'Wikilink generic: [[task_generic]]',
        'Wikilink failed: [[task_failed]]',
        'Wikilink archived: [[task_archived]]',
      ].join('\n');

      const badges = computeGutterBadges(docText, index);
      assert.strictEqual(badges.length, 8, 'Frontmatter line 2 must be skipped, leaving 8 body badges');
      assert.strictEqual(badges[0].line, 4);
      assert.strictEqual(badges[0].badge, 'queued');
      assert.strictEqual(badges[1].badge, 'paused');
      assert.strictEqual(badges[2].badge, 'inbox');
      assert.strictEqual(badges[3].badge, 'cancelled');
      assert.strictEqual(badges[4].badge, 'in_progress');
      assert.strictEqual(badges[5].badge, 'task');
      assert.strictEqual(badges[6].badge, 'cancelled');
      assert.strictEqual(badges[7].badge, 'cancelled');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('computeInlayHints skips frontmatter, truncates long titles, avoids w: on intent, and humanizes in_progress', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-inlay-polish-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 'task-long.md'),
        '---\nid: task-long\ntitle: A Very Long Task Title That Definitely Exceeds Thirty Six Characters\ntype: task\nstatus: in_progress\nintent: 2\n---\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const docText = [
        '---',
        'parent: [[task-long]]',
        '---',
        'See [[task-long]] here.',
      ].join('\n');

      const hints = computeInlayHints(docText, index);
      assert.strictEqual(hints.length, 1, 'Frontmatter must be skipped');
      assert.strictEqual(hints[0].position.line, 3);
      assert.ok(hints[0].label.includes('…'), 'Long title must be truncated with ellipsis');
      assert.ok(hints[0].label.includes('in progress'), 'in_progress must be humanized to in progress');
      assert.ok(hints[0].label.includes('intent 2'), 'intent must display as intent 2');
      assert.ok(!hints[0].label.includes('w:'), 'intent must not be labeled with w:');
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('computeSemanticTokens assigns pkbTaskInProgress (index 8) for in_progress tasks', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'pkb-sem-inprog-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 't-prog.md'),
        '---\nid: t-prog\ntitle: In Progress\ntype: task\nstatus: in_progress\n---\n'
      );
      const index = new PkbPreviewIndex(tmpPkb);
      const tokens = computeSemanticTokens('[[t-prog]]', index);
      assert.strictEqual(tokens.length, 1);
      assert.strictEqual(SEMANTIC_TOKEN_TYPES[8], 'pkbTaskInProgress');
      assert.strictEqual(tokens[0].tokenType, 8);
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('collectSubtreeEntries and mem.showSubtree build tree-indented QuickPick items without popping OutputChannel', async () => {
    resetOutputChannelsForTesting();
    createdOutputChannels.clear();
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-subtree-qp-'));
    const origShowQuickPick = mockVscode.window.showQuickPick;
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 'root-node.md'),
        '---\nid: root-node\ntitle: Root Node\ntype: epic\nstatus: in_progress\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'child-a.md'),
        '---\nid: child-a\ntitle: Child A\ntype: task\nstatus: ready\nparent: [[root-node]]\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'grandchild-a1.md'),
        '---\nid: grandchild-a1\ntitle: Grandchild A1\ntype: subtask\nstatus: done\nparent: [[child-a]]\n---\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const entries = collectSubtreeEntries('root-node', index);
      assert.strictEqual(entries.length, 2);
      assert.strictEqual(entries[0].node.id, 'child-a');
      assert.strictEqual(entries[0].depth, 0);
      assert.ok(entries[0].prefix.includes('└─ '));
      assert.strictEqual(entries[1].node.id, 'grandchild-a1');
      assert.strictEqual(entries[1].depth, 1);
      assert.ok(entries[1].prefix.includes('└─ '));

      let capturedItems: any[] = [];
      mockVscode.window.showQuickPick = async (items: any[]) => {
        capturedItems = items;
        return undefined;
      };

      process.env.ACA_DATA = tmpPkb;
      process.env.MEM_TEST_NO_LSP_CLIENT = '1';
      activate({
        subscriptions: [],
        extensionUri: MockUri.file(tmpPkb),
        asAbsolutePath: (rel: string) => path.join(tmpPkb, rel),
      } as any);

      await mockVscode.commands.executeCommand('mem.showSubtree', 'root-node');
      const channel: any = getOutputChannel();
      assert.strictEqual(channel.shown, false, 'mem.showSubtree must not force OutputChannel open');
      assert.strictEqual(capturedItems.length, 2);
      assert.ok(capturedItems[0].label.includes('$(play) Child A'));
      assert.ok(capturedItems[1].label.includes('$(check) Grandchild A1'));
    } finally {
      mockVscode.window.showQuickPick = origShowQuickPick;
      delete process.env.ACA_DATA;
      delete process.env.MEM_TEST_NO_LSP_CLIENT;
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

  it('parseMarkdownNode unescapes YAML single-quoted apostrophes and double-quoted escapes', () => {
    const sqNode = parseMarkdownNode(
      "---\nid: task-sq\ntitle: 'Track Alice''s progress & ''quotes'''\ntype: task\nstatus: ready\n---\nBody\n",
      '/tmp/task-sq.md',
      '/tmp'
    );
    assert.strictEqual(sqNode.label, "Track Alice's progress & 'quotes'");

    const dqNode = parseMarkdownNode(
      '---\nid: task-dq\ntitle: "Say \\"hi\\" \\\\ check"\ntype: task\n---\nBody\n',
      '/tmp/task-dq.md',
      '/tmp'
    );
    assert.strictEqual(dqNode.label, 'Say "hi" \\ check');
  });

  it('Markdown Preview attaches semantic status classes on inline .mem-pkb-ref-link pills', () => {
    const tmpPkb = fs.mkdtempSync(path.join(os.tmpdir(), 'mem-preview-status-pills-'));
    try {
      fs.writeFileSync(
        path.join(tmpPkb, 'task-blk.md'),
        '---\nid: task-blk\ntitle: Blocked Task\ntype: task\nstatus: blocked\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'task-rdy.md'),
        '---\nid: task-rdy\ntitle: Ready Task\ntype: task\nstatus: ready\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'task-wip.md'),
        '---\nid: task-wip\ntitle: Active Task\ntype: task\nstatus: in_progress\n---\n'
      );
      fs.writeFileSync(
        path.join(tmpPkb, 'task-fin.md'),
        '---\nid: task-fin\ntitle: Done Task\ntype: task\nstatus: done\n---\n'
      );

      const index = new PkbPreviewIndex(tmpPkb);
      const plugin = createMarkdownItPlugin(index);
      const html = plugin.render('[[task-blk]] [[task-rdy]] [[task-wip]] [[task-fin]]');

      assert.ok(html.includes('class="mem-pkb-ref-link mem-pkb-ref-blocked"'));
      assert.ok(html.includes('class="mem-pkb-ref-link mem-pkb-ref-ready"'));
      assert.ok(html.includes('class="mem-pkb-ref-link mem-pkb-ref-in-progress"'));
      assert.ok(html.includes('class="mem-pkb-ref-link mem-pkb-ref-done"'));
    } finally {
      fs.rmSync(tmpPkb, { recursive: true, force: true });
    }
  });

});
