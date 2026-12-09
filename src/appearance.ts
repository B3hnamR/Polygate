// How the dashboard looks: mode, theme, interface font and text size. The choice is kept on this computer (it is a preference of the
// person at this screen, not of the gateway) and told to the page through attributes on <html>, which src/tokens.css reads.
// public/theme-boot.js applies the same choice before the first paint.

export type Mode = 'system' | 'light' | 'dark';
export type Appearance = { mode: Mode; theme: string; font: string; text: string };

// `swatch` is what the picker shows for a theme, in each mode: canvas, rail, surface, accent (the same values as in tokens.css).
export const THEMES: { id: string; label: string; note: string; swatch: { light: [string, string, string, string]; dark: [string, string, string, string] } }[] = [
  { id: 'sea', label: 'Night sea', note: 'The Polygate teal', swatch: { light: ['#eef3f1', '#183d3d', '#f8fbfa', '#183d3d'], dark: ['#040d12', '#183d3d', '#0a1a1f', '#93b1a6'] } },
  { id: 'mono', label: 'Mono', note: 'Black and white', swatch: { light: ['#f4f4f4', '#0a0a0a', '#ffffff', '#0a0a0a'], dark: ['#000000', '#141414', '#0c0c0c', '#f5f5f5'] } },
  { id: 'graphite', label: 'Graphite', note: 'Cool grey, blue accent', swatch: { light: ['#f1f3f5', '#1b2028', '#fbfcfd', '#2450b8'], dark: ['#0d0f12', '#171b21', '#14171c', '#8fb0f5'] } },
  { id: 'sand', label: 'Sand', note: 'Warm paper, espresso ink', swatch: { light: ['#f6f1ea', '#2a1d14', '#fdfaf6', '#3b2a20'], dark: ['#120d09', '#21160f', '#1b1410', '#e9d8c3'] } },
  { id: 'violet', label: 'Violet', note: 'Deep indigo', swatch: { light: ['#f3f1f8', '#1d1633', '#fbfaff', '#4a2fa3'], dark: ['#0c0a14', '#171329', '#14111f', '#b4a2f2'] } },
  { id: 'contrast', label: 'High contrast', note: 'Strongest lines and text', swatch: { light: ['#ffffff', '#000000', '#ffffff', '#002fa7'], dark: ['#000000', '#000000', '#000000', '#ffe14d'] } },
];

// `family` is the CSS stack used to draw the font's own name in the picker; the app-wide stacks are in tokens.css.
export const FONTS: { id: string; label: string; note: string; family: string }[] = [
  { id: 'barlow', label: 'Barlow', note: 'The Polygate default, slightly narrow', family: "'Barlow',sans-serif" },
  { id: 'inter', label: 'Inter', note: 'The common interface font', family: "'Agent Inter',sans-serif" },
  { id: 'geist', label: 'Geist', note: 'Modern and neutral', family: "'Agent Geist',sans-serif" },
  { id: 'instrument', label: 'Instrument Sans', note: 'Calm, soft curves', family: "'Agent Instrument Sans',sans-serif" },
  { id: 'dm-sans', label: 'DM Sans', note: 'Rounder and friendly', family: "'Agent DM Sans',sans-serif" },
  { id: 'figtree', label: 'Figtree', note: 'Light and friendly', family: "'Agent Figtree',sans-serif" },
  { id: 'system', label: 'System', note: 'Segoe UI, as Windows draws it', family: "'Segoe UI Variable Text','Segoe UI',system-ui,sans-serif" },
];

export const TEXT_SIZES: { id: string; label: string }[] = [
  { id: 'small', label: 'Small' },
  { id: 'default', label: 'Default' },
  { id: 'large', label: 'Large' },
  { id: 'larger', label: 'Larger' },
];

export const DEFAULT_APPEARANCE: Appearance = { mode: 'system', theme: 'sea', font: 'barlow', text: 'default' };
const KEYS = { mode: 'polygate-mode', theme: 'polygate-theme', font: 'polygate-font', text: 'polygate-text' } as const;

// A stored value that is no longer offered (an older build, a typo) falls back to the default, never to a half-applied look.
export function normalizeAppearance(raw: Partial<Record<keyof Appearance, unknown>>): Appearance {
  const pick = (value: unknown, allowed: string[], fallback: string) => typeof value === 'string' && allowed.includes(value) ? value : fallback;
  return {
    mode: pick(raw.mode, ['system', 'light', 'dark'], DEFAULT_APPEARANCE.mode) as Mode,
    theme: pick(raw.theme, THEMES.map(t => t.id), DEFAULT_APPEARANCE.theme),
    font: pick(raw.font, FONTS.map(f => f.id), DEFAULT_APPEARANCE.font),
    text: pick(raw.text, TEXT_SIZES.map(s => s.id), DEFAULT_APPEARANCE.text),
  };
}

export const resolveMode = (mode: Mode, systemDark: boolean): 'light' | 'dark' => mode === 'system' ? (systemDark ? 'dark' : 'light') : mode;

// The attributes <html> carries for a choice; null removes one (the default needs no attribute).
export function appearanceAttributes(a: Appearance, systemDark: boolean): Record<'data-mode' | 'data-theme' | 'data-font' | 'data-text', string | null> {
  return {
    'data-mode': resolveMode(a.mode, systemDark),
    'data-theme': a.theme === DEFAULT_APPEARANCE.theme ? null : a.theme,
    'data-font': a.font === DEFAULT_APPEARANCE.font ? null : a.font,
    'data-text': a.text === DEFAULT_APPEARANCE.text ? null : a.text,
  };
}

const systemDark = () => { try { return matchMedia('(prefers-color-scheme: dark)').matches; } catch { return false; } };

export function readAppearance(): Appearance {
  const get = (key: string) => { try { return localStorage.getItem(key); } catch { return null; } };
  return normalizeAppearance({ mode: get(KEYS.mode), theme: get(KEYS.theme), font: get(KEYS.font), text: get(KEYS.text) });
}

export function saveAppearance(a: Appearance) {
  try { for (const key of Object.keys(KEYS) as (keyof typeof KEYS)[]) localStorage.setItem(KEYS[key], a[key]); } catch { /* storage can be off: the choice lasts for this visit */ }
}

type DesktopBridge = { setAppearance?: (value: { mode: Mode; background: string }) => unknown };

export function applyAppearance(a: Appearance) {
  const root = document.documentElement;
  for (const [name, value] of Object.entries(appearanceAttributes(a, systemDark()))) {
    if (value === null) root.removeAttribute(name); else root.setAttribute(name, value);
  }
  // The browser's own chrome (the mobile address bar) and the Windows window follow the page.
  const canvas = getComputedStyle(root).getPropertyValue('--canvas').trim();
  if (canvas) document.querySelector('meta[name="theme-color"]')?.setAttribute('content', canvas);
  const desktop = (window as unknown as { polygateDesktop?: DesktopBridge }).polygateDesktop;
  if (canvas && /^#[0-9a-f]{6}$/i.test(canvas)) { try { void desktop?.setAppearance?.({ mode: a.mode, background: canvas }); } catch { /* an older desktop shell */ } }
}

// With "System", the page follows Windows when it changes between light and dark while the app is open.
export function followSystem(current: () => Appearance): () => void {
  let query: MediaQueryList;
  try { query = matchMedia('(prefers-color-scheme: dark)'); } catch { return () => {}; }
  const onChange = () => { if (current().mode === 'system') applyAppearance(current()); };
  query.addEventListener('change', onChange);
  return () => query.removeEventListener('change', onChange);
}
