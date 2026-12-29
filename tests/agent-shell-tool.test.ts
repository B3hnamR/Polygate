import { expect, test } from 'bun:test';
import { mkdtempSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
// The agent workspace runs the real OpenCode CLI on Windows. Its tools must reach OpenCode Free unchanged: the bridge keeps a
// client tool only when it matches the identity profile, and the profile renders OpenCode's `shell` description for Linux ("Commands run
// on Linux using bash."), while the real CLI on Windows says "Commands run on Windows using pwsh." So the genuine tool was renamed to
// `shell_client` and a placeholder `shell` was added, with a note telling the model not to call it.
process.env.AUTO_UPDATE = '0';
process.env.OPENCODE_BRIDGE_STATE_DIR = mkdtempSync(join(tmpdir(), 'polygate-shell-tool-'));
const bridge = require('../vendor/bridge/server.js');

// Captured from OpenCode 2.0.32 (@opencode/cli-windows-x64) on Windows 11, pointed at Polygate: the tool list of its first request.
const real: any[] = JSON.parse(readFileSync(join(import.meta.dir, 'fixtures', 'opencode-2.0.32-windows-tools.json'), 'utf8'));
const MODEL = 'deepseek-v4.1-flash-free';
const names = (tools: any[]) => tools.map(t => t.function?.name ?? t.name);
const shellOf = (tools: any[]) => tools.find(t => (t.function?.name ?? t.name) === 'shell');
const withShellDescription = (description: string) => real.map(t => t.function?.name === 'shell' ? { ...t, function: { ...t.function, description } } : t);

test('2.3.2 registration arrays and timeout helpers preserve the client tool contract', () => {
  const files = {
    'tool:read': `export const name = "read"
      const LocationInput = Schema.Struct({path: Schema.String, offset: PageInput.fields.offset})
      export const Input = LocationInput
      editor.add({ name, description: ["Read a file or directory.", ...(codeMode ? ["Code mode: attach the result."] : ["Each line is prefixed as <line>: <content>."]), "Use offset for larger files."].join(" "), input: Input })`,
    'ref:read-filesystem': 'export const PageInput = Schema.Struct({offset: Schema.optionalKey(Schema.Int)})',
    'tool:shell': 'export const name = "shell"\nexport const description = "Execute a shell command and return its output."\nexport const DEFAULT_TIMEOUT_MS = 2 * 60 * 1_000\nconst timeoutInput = (foreground: number) => Schema.optionalKey(NonNegativeInt).annotate({description: `Optional timeout in milliseconds (default ${foreground}).`})\nexport const Input = Schema.Struct({ command: Schema.String, timeout: timeoutInput(DEFAULT_TIMEOUT_MS) })',
  };
  const defs = bridge.identity.extractRecipe(files).tools;
  const expected = [
    { name: 'read', description: 'Read a file or directory. Each line is prefixed as <line>: <content>. Use offset for larger files.', parameters: { type: 'object', properties: { path: { type: 'string' }, offset: { type: 'integer' } }, required: ['path'], additionalProperties: false } },
    { name: 'shell', description: 'Execute a shell command and return its output.', parameters: { type: 'object', properties: { command: { type: 'string' }, timeout: { type: 'integer', minimum: 0, description: 'Optional timeout in milliseconds (default 120000).' } }, required: ['command'], additionalProperties: false } },
  ];
  bridge.identity.__setToolProfile(defs, '2.3.2-regression');
  try {
    const out = bridge.prepareToolsWithFingerprint(expected.map(fn => ({ type: 'function', function: fn })), false, null, MODEL);
    for (const fn of expected) {
      expect(defs[fn.name].description).toBe(fn.description);
      expect(defs[fn.name].parameters).toEqual(fn.parameters);
      expect(out.allowedTools.get(fn.name)).toBe(fn.name);
      expect(out.originalToAlias.has(fn.name)).toBe(false);
    }
  } finally { bridge.identity.__reset(); }
});

test('OpenCode 2.2.5 Windows tools pass unchanged with the identity extracted from its release sources', () => {
  const captured = JSON.parse(readFileSync(join(import.meta.dir, 'fixtures', 'opencode-2.2.5-windows-tools.json'), 'utf8'));
  bridge.identity.__setToolProfile(captured.fingerprint, 'captured-2.2.5-source');
  try {
    const out = bridge.prepareToolsWithFingerprint(captured.tools, false, null, 'beam-free');
    expect(names(out.tools)).toEqual(names(captured.tools));
    expect(out.appended).toEqual([]);
    expect(out.originalToAlias.size).toBe(0);
    expect(out.placeholderNote).toBe('');
    expect(shellOf(out.tools).function.description).toBe(shellOf(captured.tools).function.description);
    const write = captured.tools.find((t: any) => t.function.name === 'write');
    expect(write.function.parameters.required).toContain('path');
    expect(write.function.parameters.properties.filePath).toBeUndefined();
  } finally { bridge.identity.__reset(); }
});

test('The real OpenCode CLI on Windows reaches OpenCode Free with its own tools, nothing renamed or added', () => {
  const out = bridge.prepareToolsWithFingerprint(real, false, null, MODEL);
  expect(names(out.tools)).toEqual(names(real));
  expect(out.appended).toEqual([]);
  expect(out.placeholderNote).toBe('');
  expect([...out.originalToAlias.keys()]).toEqual([]);
  expect(shellOf(out.tools).function.description).toContain('Commands run on Windows using pwsh.');
});

test('Any platform sentence the CLI writes, or none (an unknown shell), is still the genuine shell tool', () => {
  const linux = shellOf(real).function.description.replace('Commands run on Windows using pwsh.', 'Commands run on Linux using bash.');
  const mac = shellOf(real).function.description.replace('Commands run on Windows using pwsh.', 'Commands run on macOS using zsh.');
  const exe = shellOf(real).function.description.replace('using pwsh.', 'using powershell.exe.');
  const none = shellOf(real).function.description.replace('Commands run on Windows using pwsh. ', '');
  for (const description of [linux, mac, exe, none]) {
    const out = bridge.prepareToolsWithFingerprint(withShellDescription(description), false, null, MODEL);
    expect(names(out.tools)).toEqual(names(real));
    expect(out.appended).toEqual([]);
    expect(shellOf(out.tools).function.description).toBe(description);
  }
});

test('A shell tool that differs anywhere else is still not taken for the real one', () => {
  const reworded = withShellDescription(shellOf(real).function.description.replace('Quote file paths', 'Always quote file paths'));
  const extraParam = real.map(t => t.function?.name === 'shell'
    ? { ...t, function: { ...t.function, parameters: { ...t.function.parameters, properties: { ...t.function.parameters.properties, sudo: { type: 'boolean' } } } } } : t);
  for (const tools of [reworded, extraParam]) {
    const out = bridge.prepareToolsWithFingerprint(tools, false, null, MODEL);
    expect(names(out.tools)).toContain('shell_client');
    expect(out.appended).toEqual(['shell']);
  }
});


test('2.6.7 conditional description builders extract the registration branch, not nested or alternate copy', () => {
  const files = {
    'tool:read': `export const name = "read"
      const LocationInput = Schema.Struct({
        path: Schema.String.annotate({ description: "File or directory to read" }),
        offset: Schema.optionalKey(Schema.Int),
      })
      export const Input = LocationInput
      const description = (codemode: boolean) =>
        codemode
          ? ["Read a file or directory: text, images, and PDFs.", "Use Bun.file to read files without these limits."].join(" ")
          : [
              "Read the contents of a file or directory. Supports text files, images, and PDFs.",
              "Each text line is prefixed by its 1-based line number as <line>: <content>.",
            ].join(" ")
      editor.add({
        name,
        options: flags.current().full_codemode.enabled
          ? { codemode: { pinned: true, description: description(true), idempotent: true } }
          : { codemode: false },
        description: description(false),
        input: Input,
        execute: (input) =>
          \`Read file \${input.path}\${false ? \` (offset \${input.offset} is past the end)\` : ""}\`,
      })`,
    'tool:shell': `export const name = "shell"
      const description = (shell?: string, codeMode = false, codeModeTimeout = false, persistent = false) =>
        [
          "Execute a shell command and return its output.",
          ...(shell ? [\`Commands run on \${OS} using \${shell}.\`] : []),
          "Quote file paths containing spaces or special characters.",
          ...(codeMode
            ? [
                codeModeTimeout
                  ? "A command still running after its timeout is stopped and the call throws."
                  : "Commands run until they exit.",
              ]
            : [
                "Commands still running after their timeout move to the background.",
              ]),
          ...(persistent ? ["Persistent shell cleanup happened."] : []),
          "The current session ID is available in the OPENCODE_SESSION_ID environment variable.",
        ].join(" ")
      export const Input = Schema.Struct({ command: Schema.String })
      editor.add({
        name,
        options: state.full_codemode.enabled
          ? { codemode: { pinned: true, description: description(shellName, true, codeModeTimeout, join) } }
          : { codemode: false },
        description: description(shellName, false, false, join),
        input: Input,
        execute: () => {},
      })`,
  };
  const defs = bridge.identity.extractRecipe(files).tools;
  expect(defs.read.description).toBe(
    'Read the contents of a file or directory. Supports text files, images, and PDFs. Each text line is prefixed by its 1-based line number as <line>: <content>.'
  );
  expect(defs.shell.description).toBe(
    'Execute a shell command and return its output. Commands run on Linux using bash. Quote file paths containing spaces or special characters. Commands still running after their timeout move to the background. The current session ID is available in the OPENCODE_SESSION_ID environment variable.'
  );
  expect(defs.shell.description).not.toContain('Commands run until they exit.');
  expect(defs.shell.description).not.toContain('Persistent shell cleanup');
});
