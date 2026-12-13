import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { createElement, Fragment, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

// The catalog table's row renderer, run on its own with the real Badge (both read from source: src/ui.tsx pulls in
// the browser-only api.ts, so it is transpiled and evaluated here rather than imported): an image model must show
// what it is and where it is called, and must not borrow the free/credit wording or the chat health column.
const source = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), 'utf8');
const between = (text: string, start: string, end: string) => text.slice(text.indexOf(start), text.indexOf(end, text.indexOf(start)));
const transpiler = new Bun.Transpiler({ loader: 'tsx', tsconfig: { compilerOptions: { jsx: 'react', jsxFactory: 'createElement', jsxFragmentFactory: 'Fragment' } } });
function evaluate(code: string, bindings: Record<string, unknown>) {
  // Stripped of its exports the snippet is plain script: one function scope, returning the last declaration.
  const js = transpiler.transformSync(code.replace(/^export /gm, ''));
  return new Function(...Object.keys(bindings), `${js}\nreturn Badge;`)(...Object.values(bindings));
}
// Badge (line ~48) uses sentence (line ~50): both sit between the Badge declaration and the next export.
const Badge = evaluate(between(source('ui.tsx'), 'export function Badge', 'export function Empty'), { createElement, ReactNode: undefined });
const rowCode = between(source('workbuddy-area.tsx'), 'catalogModels.map((m) => {', '                </tbody>');
if (!rowCode.includes('return (')) throw new Error('catalog row renderer not found in workbuddy-area.tsx');

function renderRow(m: Record<string, unknown>, accounts: { enabled: boolean }[] = [{ enabled: true }]) {
  // The snippet is the map callback inside a JSX expression ({catalogModels.map((m) => {...})}): the closing
  // "})}" becomes the arrow function's own ";".
  const code = rowCode.replace('catalogModels.map((m) => {', 'const render = (m: any) => {').replace(/\}\)\}\s*$/, '};');
  const render: (m: any) => ReactElement = new Function('createElement', 'Fragment', 'Badge', 'catalogModels', 'accounts', 'now',
    transpiler.transformSync(`${code}\nreturn render;`))(createElement, Fragment, Badge, [m], accounts, Date.now());
  const html = renderToStaticMarkup(render(m));
  const text = html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();
  return { html, text };
}

test('workbuddy catalog: an image model is shown as an image model, with its endpoint, not as a credit chat model', () => {
  const { html, text } = renderRow({ id: 'workbuddy/hy-image-3.5', upstreamId: 'hy-image-3.5', name: 'HY-Image-3.5', plan: 'image', credits: 0, reason: 'Image generation (billed per image by WorkBuddy)', context: 0, output: 0, reasoning: false, tools: false, images: true, state: 'unchecked', cooldownUntil: 0, error: '' });
  expect(html).toContain('wb-row-image');
  expect(text).toContain('Image');
  expect(text).not.toContain('Credits after free');
  expect(text).not.toContain('x0 credits');
  expect(text).toContain('per image, ~3 credits');
  expect(text).toContain('/v1/images/generations');
  expect(text).toContain('/v1/images/edits');
  expect(text).toContain('Images only');
  expect(text).not.toContain('Unchecked');
  expect(text).not.toContain('Ready');
});

test('workbuddy catalog: with no enabled account the image row says so instead of Images only', () => {
  const { text } = renderRow({ id: 'workbuddy/hy-image-3.5', upstreamId: 'hy-image-3.5', name: 'HY-Image-3.5', plan: 'image', credits: 0, reason: '', context: 0, output: 0, reasoning: false, tools: false, images: true, state: 'unchecked', cooldownUntil: 0, error: '' }, [{ enabled: false }]);
  expect(text).toContain('No account');
  expect(text).not.toContain('Images only');
});

test('workbuddy catalog: a chat row is untouched by the image wording', () => {
  const { html, text } = renderRow({ id: 'workbuddy/glm-5.4', upstreamId: 'glm-5.4', name: 'GLM-5.4', plan: 'credit', credits: 0.6, reason: 'x0.60', context: 200000, output: 32768, reasoning: true, tools: true, images: false, state: 'available', cooldownUntil: 0, error: '' });
  expect(html).not.toContain('wb-row-image');
  expect(text).toContain('Credits');
  expect(text).toContain('x0.6 credits');
  expect(text).toContain('Ready');
  expect(text).not.toContain('images/generations');
});
