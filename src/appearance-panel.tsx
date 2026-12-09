import { useEffect, useRef, useState } from 'react';
import { Check, Monitor, Moon, Sun } from 'lucide-react';
import { ApplyTag, Button } from './ui';
import { applyAppearance, DEFAULT_APPEARANCE, FONTS, followSystem, readAppearance, resolveMode, saveAppearance, TEXT_SIZES, THEMES, type Appearance, type Mode } from './appearance';

const MODES: { id: Mode; label: string; icon: typeof Sun }[] = [
  { id: 'system', label: 'System', icon: Monitor },
  { id: 'light', label: 'Light', icon: Sun },
  { id: 'dark', label: 'Dark', icon: Moon },
];

// One choice out of a few, as a row of buttons. Arrow keys move the choice, as in a native radio group.
function Segmented<T extends string>({ label, value, options, onChange }: { label: string; value: T; options: { id: T; label: string; icon?: typeof Sun }[]; onChange: (id: T) => void }) {
  const move = (step: number) => { const i = options.findIndex(o => o.id === value); onChange(options[(i + step + options.length) % options.length].id); };
  return <div className="ap-seg" role="radiogroup" aria-label={label} onKeyDown={e => {
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') { e.preventDefault(); move(1); }
    if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') { e.preventDefault(); move(-1); }
  }}>
    {options.map(o => <button type="button" key={o.id} role="radio" aria-checked={o.id === value} tabIndex={o.id === value ? 0 : -1} className={o.id === value ? 'chosen' : ''} onClick={() => onChange(o.id)}>
      {o.icon && <o.icon size={15} aria-hidden="true" />}{o.label}
    </button>)}
  </div>;
}

// Settings > Appearance. Every change applies at once and is kept on this computer.
export function AppearancePanel() {
  const [look, setLook] = useState<Appearance>(readAppearance);
  const [systemDark, setSystemDark] = useState(() => { try { return matchMedia('(prefers-color-scheme: dark)').matches; } catch { return false; } });
  const current = useRef(look); current.current = look;
  useEffect(() => {
    let query: MediaQueryList | undefined;
    try { query = matchMedia('(prefers-color-scheme: dark)'); } catch { /* no media queries */ }
    const onChange = () => setSystemDark(!!query?.matches);
    query?.addEventListener('change', onChange);
    const stop = followSystem(() => current.current);
    return () => { query?.removeEventListener('change', onChange); stop(); };
  }, []);
  const change = (patch: Partial<Appearance>) => { const next = { ...look, ...patch }; setLook(next); saveAppearance(next); applyAppearance(next); };
  const shown = resolveMode(look.mode, systemDark);
  const changed = (Object.keys(DEFAULT_APPEARANCE) as (keyof Appearance)[]).some(k => look[k] !== DEFAULT_APPEARANCE[k]);

  return <section className="section-block form-section ap-panel" aria-labelledby="appearance-heading">
    <h2 id="appearance-heading">Appearance <ApplyTag when="now" /></h2>
    <p className="muted">Kept on this computer. Another browser or computer keeps its own choice.</p>

    <div className="ap-row">
      <div className="ap-label"><h3>Mode</h3><p className="subtle">{look.mode === 'system' ? `Follows Windows, which is ${shown} now.` : `Always ${look.mode}.`}</p></div>
      <Segmented label="Mode" value={look.mode} options={MODES} onChange={mode => change({ mode })} />
    </div>

    <div className="ap-block">
      <div className="ap-label"><h3>Theme</h3><p className="subtle">Each theme has a light and a dark version. Status colours stay green, amber and red in all of them.</p></div>
      <div className="ap-themes" role="radiogroup" aria-label="Theme">
        {THEMES.map(t => {
          const [canvas, rail, surface, accent] = t.swatch[shown];
          const chosen = t.id === look.theme;
          return <button type="button" key={t.id} role="radio" aria-checked={chosen} className={`ap-theme${chosen ? ' chosen' : ''}`} onClick={() => change({ theme: t.id })}>
            <span className="ap-swatch" style={{ background: canvas }} aria-hidden="true">
              <i style={{ background: rail }} />
              <b style={{ background: surface }}><u style={{ background: accent }} /></b>
            </span>
            <span className="ap-theme-text"><strong>{chosen && <Check size={14} aria-hidden="true" />}{t.label}</strong><small>{t.note}</small></span>
          </button>;
        })}
      </div>
    </div>

    <div className="ap-block">
      <div className="ap-label"><h3>Font</h3><p className="subtle">For the whole app. Persian text keeps Vazirmatn in every choice. The Agent can use its own font (Agent settings).</p></div>
      <div className="ag-fonts" role="radiogroup" aria-label="Interface font">
        {FONTS.map(f => {
          const chosen = f.id === look.font;
          return <button type="button" key={f.id} role="radio" aria-checked={chosen} className={`ag-font${chosen ? ' chosen' : ''}`} onClick={() => change({ font: f.id })}>
            <span className="ag-font-name" style={{ fontFamily: f.family }}>{chosen && <Check size={14} aria-hidden="true" />}{f.label}</span>
            <span className="ag-font-sample" style={{ fontFamily: f.family }}>Routes, chains and 1,284 requests</span>
            <small>{f.note}</small>
          </button>;
        })}
      </div>
    </div>

    <div className="ap-row">
      <div className="ap-label"><h3>Text size</h3><p className="subtle">Makes all text in the app smaller or larger.</p></div>
      <Segmented label="Text size" value={look.text} options={TEXT_SIZES} onChange={text => change({ text })} />
    </div>

    {changed && <div className="button-row"><Button onClick={() => change(DEFAULT_APPEARANCE)}>Reset to the default look</Button></div>}
  </section>;
}
