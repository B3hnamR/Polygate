import { stylesheet } from './stylesheet';
import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { appearanceAttributes, DEFAULT_APPEARANCE, FONTS, normalizeAppearance, resolveMode, TEXT_SIZES, THEMES } from '../src/appearance';

const root = path.resolve(import.meta.dir, '..');
const read = (file: string) => readFileSync(path.join(root, file), 'utf8').replace(/\r\n/g, '\n');
const css = read('src/tokens.css');

// The declarations of one rule in tokens.css, by its exact selector.
function block(selector: string): Record<string, string> {
  const at = css.indexOf(`\n${selector}{`);
  if (at < 0) throw new Error(`tokens.css has no rule for ${selector}`);
  const body = css.slice(css.indexOf('{', at) + 1, css.indexOf('}', at));
  return Object.fromEntries([...body.matchAll(/(--[a-z0-9-]+):([^;]+)/g)].map(m => [m[1], m[2].trim()]));
}
// What the page resolves for a theme in a mode, following the cascade order in tokens.css.
function tokens(theme: string, mode: 'light' | 'dark'): Record<string, string> {
  const sea = { ...block(':root'), ...(mode === 'dark' ? block(':root[data-mode="dark"]') : {}) };
  if (theme === 'sea') return sea;
  return { ...sea, ...block(`:root[data-theme="${theme}"]`), ...(mode === 'dark' ? block(`:root[data-theme="${theme}"][data-mode="dark"]`) : {}) };
}
const luminance = (hex: string) => {
  const n = hex.replace('#', ''); const full = n.length === 3 ? [...n].map(c => c + c).join('') : n.slice(0, 6);
  const [r, g, b] = [0, 2, 4].map(i => parseInt(full.slice(i, i + 2), 16) / 255).map(v => v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const contrast = (a: string, b: string) => { const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x); return (hi + 0.05) / (lo + 0.05); };

test('a stored look that is no longer offered falls back to the default, value by value', () => {
  expect(normalizeAppearance({})).toEqual(DEFAULT_APPEARANCE);
  expect(normalizeAppearance({ mode: 'dark', theme: 'mono', font: 'inter', text: 'large' })).toEqual({ mode: 'dark', theme: 'mono', font: 'inter', text: 'large' });
  expect(normalizeAppearance({ mode: 'sepia', theme: '"><script>', font: 42, text: null })).toEqual(DEFAULT_APPEARANCE);
  expect(normalizeAppearance({ mode: 'light', theme: 'gone' })).toEqual({ ...DEFAULT_APPEARANCE, mode: 'light' });
});

test('the page attributes: System resolves to one mode, and CSS root bases need no attribute', () => {
  expect(resolveMode('system', true)).toBe('dark'); expect(resolveMode('system', false)).toBe('light'); expect(resolveMode('light', true)).toBe('light');
  expect(appearanceAttributes(DEFAULT_APPEARANCE, true)).toEqual({ 'data-mode': 'dark', 'data-theme': 'mono', 'data-font': 'inter', 'data-text': null });
  expect(appearanceAttributes({ mode: 'light', theme: 'sea', font: 'barlow', text: 'default' }, true)).toEqual({ 'data-mode': 'light', 'data-theme': null, 'data-font': null, 'data-text': null });
});

test('every theme, font and text size offered in Settings exists in tokens.css, and the boot script reads the same keys', () => {
  for (const t of THEMES.filter(t => t.id !== 'sea')) { block(`:root[data-theme="${t.id}"]`); block(`:root[data-theme="${t.id}"][data-mode="dark"]`); }
  for (const f of FONTS.filter(f => f.id !== 'barlow')) expect(css).toContain(`:root[data-font="${f.id}"]{`);
  for (const s of TEXT_SIZES.filter(s => s.id !== DEFAULT_APPEARANCE.text)) expect(css).toContain(`:root[data-text="${s.id}"]{`);
  const boot = read('public/theme-boot.js');
  for (const key of ['polygate-mode', 'polygate-theme', 'polygate-font', 'polygate-text']) expect(boot).toContain(`'${key}'`);
  expect(read('index.html')).toMatch(/<script src="\/theme-boot\.js"><\/script>.*<script type="module"/s);
});

test('a theme names the same brand colours for light and for dark, so no light value leaks into dark', () => {
  for (const t of THEMES.filter(t => t.id !== 'sea')) {
    const light = Object.keys(block(`:root[data-theme="${t.id}"]`)).filter(k => !/^--(line|line-strong)$/.test(k)).sort();
    const dark = Object.keys(block(`:root[data-theme="${t.id}"][data-mode="dark"]`)).sort();
    expect({ theme: t.id, dark }).toEqual({ theme: t.id, dark: light });
  }
});

test('the swatches in the picker show the colours the theme really uses', () => {
  for (const t of THEMES) for (const mode of ['light', 'dark'] as const) {
    const k = tokens(t.id, mode);
    expect({ theme: t.id, mode, swatch: t.swatch[mode] }).toEqual({ theme: t.id, mode, swatch: [k['--canvas'], k['--rail'], k['--surface'], k['--accent']] });
  }
});

test('text stays readable in every theme and mode (4.5:1 for text, 3:1 for the accent against the page)', () => {
  const problems: string[] = [];
  for (const t of THEMES) for (const mode of ['light', 'dark'] as const) {
    const k = tokens(t.id, mode);
    const check = (ink: string, paper: string, least: number) => {
      const ratio = contrast(k[ink], k[paper]);
      if (ratio < least) problems.push(`${t.id} ${mode}: ${ink} on ${paper} is ${ratio.toFixed(2)}:1, needs ${least}:1`);
    };
    for (const paper of ['--canvas', '--surface', '--surface-raised']) for (const ink of ['--text', '--text-secondary', '--muted', '--placeholder']) check(ink, paper, 4.5);
    for (const ink of ['--text', '--text-secondary', '--muted']) check(ink, '--stock-1', 4.5);
    check('--on-accent', '--accent', 4.5);
    check('--rail-ink', '--rail', 4.5); check('--rail-ink2', '--rail', 4.5);
    check('--accent', '--canvas', 3); check('--accent', '--surface', 3);
    for (const signal of ['--green', '--amber', '--red']) for (const paper of ['--canvas', '--surface', '--surface-raised']) check(signal, paper, 4.5);
  }
  expect(problems).toEqual([]);
});

test('font sizes and corner radii in the stylesheet come from the tokens, so text size and themes reach every screen', () => {
  const styles = stylesheet();
  expect(styles.match(/font-size:\d[\d.]*px/g) || []).toEqual([]);
  expect(styles.match(/border-radius:\d+px(?=[;}])/g) || []).toEqual([]);
});
