import { useEffect, useRef, useState } from 'react';
import { Check, Monitor, Moon, Sun } from 'lucide-react';
import { ApplyTag, Button } from './ui';
import { applyAppearance, DEFAULT_APPEARANCE, FONTS, followSystem, readAppearance, resolveMode, saveAppearance, TEXT_SIZES, THEMES, type Appearance, type Mode } from './appearance';

const MODES: { id: Mode; label: string; icon: typeof Sun }[] = [
  { id: 'system', label: 'System', icon: Monitor },
  { id: 'light', label: 'Light', icon: Sun },
  { id: 'dark', label: 'Dark', icon: Moon },
];

// One choice out of a few, as a row of buttons. Arrow keys move the choice and DOM focus, as in a native radio group.
function Segmented<T extends string>({ label, value, options, onChange }: { label: string; value: T; options: { id: T; label: string; icon?: typeof Sun }[]; onChange: (id: T) => void }) {
  const btns = useRef<(HTMLButtonElement | null)[]>([]);
  const pick = (idx: number) => {
    const i = ((idx % options.length) + options.length) % options.length;
    onChange(options[i].id);
    btns.current[i]?.focus();
  };
  return <div className="ap-seg" role="radiogroup" aria-label={label} onKeyDown={e => {
    const cur = Math.max(0, options.findIndex(o => o.id === value));
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') { e.preventDefault(); pick(cur + 1); }
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') { e.preventDefault(); pick(cur - 1); }
    else if (e.key === 'Home') { e.preventDefault(); pick(0); }
    else if (e.key === 'End') { e.preventDefault(); pick(options.length - 1); }
  }}>
    {options.map((o, i) => <button type="button" ref={el => { btns.current[i] = el; }} key={o.id} role="radio" aria-checked={o.id === value} tabIndex={o.id === value ? 0 : -1} className={o.id === value ? 'chosen' : ''} onClick={() => onChange(o.id)}>
      {o.icon && <o.icon size={15} aria-hidden="true" />}{o.label}
    </button>)}
  </div>;
}

function moveRadio<T extends { id: string }>(
  e: React.KeyboardEvent,
  items: T[],
  currentId: string,
  refs: React.MutableRefObject<(HTMLButtonElement | null)[]>,
  onPick: (id: string) => void,
) {
  let idx = -1;
  if (e.key === 'ArrowRight' || e.key === 'ArrowDown') idx = items.findIndex(x => x.id === currentId) + 1;
  else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') idx = items.findIndex(x => x.id === currentId) - 1;
  else if (e.key === 'Home') idx = 0;
  else if (e.key === 'End') idx = items.length - 1;
  else return;
  e.preventDefault();
  const nextIdx = ((idx % items.length) + items.length) % items.length;
  onPick(items[nextIdx].id);
  refs.current[nextIdx]?.focus();
}

// Settings > Appearance. Every change applies at once and is kept on this computer.
const densities=[{id:'comfortable',label:'Comfortable'},{id:'compact',label:'Compact'},{id:'dense',label:'Dense'}];
export function AppearancePanel() {
  const [density,setDensity]=useState(document.documentElement.dataset.density||'comfortable');
  function chooseDensity(id:string){
    setDensity(id);
    document.documentElement.dataset.density=id;
    try{localStorage.setItem('polygate-density',id);}catch{}
  }
  const [look, setLook] = useState<Appearance>(readAppearance);
  const [systemDark, setSystemDark] = useState(() => { try { return matchMedia('(prefers-color-scheme: dark)').matches; } catch { return false; } });
  const themeRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const fontRefs = useRef<(HTMLButtonElement | null)[]>([]);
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
  const changed = density!=='comfortable' || (Object.keys(DEFAULT_APPEARANCE) as (keyof Appearance)[]).some(k => look[k] !== DEFAULT_APPEARANCE[k]);

  return <section className="section-block form-section ap-panel" aria-labelledby="appearance-heading">
    <h2 id="appearance-heading">Appearance <ApplyTag when="now" /></h2>
    <p className="muted">Kept on this computer. Another browser or computer keeps its own choice.</p>

    <div className="ap-row">
      <div className="ap-label"><h3>Mode</h3><p className="subtle">{look.mode === 'system' ? `Follows your system, which is ${shown} now.` : `Always ${look.mode}.`}</p></div>
      <Segmented label="Mode" value={look.mode} options={MODES} onChange={mode => change({ mode })} />
    </div>

    <div className="ap-block">
      <div className="ap-label"><h3>Theme</h3><p className="subtle">Each theme has a light and a dark version. Status colours stay green, amber and red in all of them.</p></div>
      <div className="ap-themes" role="radiogroup" aria-label="Theme" onKeyDown={e => moveRadio(e, THEMES, look.theme, themeRefs, theme => change({ theme }))}>
        {THEMES.map((t, i) => {
          const [canvas, rail, surface, accent] = t.swatch[shown];
          const chosen = t.id === look.theme;
          return <button type="button" ref={el => { themeRefs.current[i] = el; }} key={t.id} role="radio" aria-checked={chosen} tabIndex={chosen ? 0 : -1} className={`ap-theme${chosen ? ' chosen' : ''}`} onClick={() => change({ theme: t.id })}>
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
      <div className="ag-fonts" role="radiogroup" aria-label="Interface font" onKeyDown={e => moveRadio(e, FONTS, look.font, fontRefs, font => change({ font }))}>
        {FONTS.map((f, i) => {
          const chosen = f.id === look.font;
          return <button type="button" ref={el => { fontRefs.current[i] = el; }} key={f.id} role="radio" aria-checked={chosen} tabIndex={chosen ? 0 : -1} className={`ag-font${chosen ? ' chosen' : ''}`} onClick={() => change({ font: f.id })}>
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

    <div className="ap-row">
      <div className="ap-label"><h3>Layout density</h3><p className="subtle">Adjust spacing in tables, navigation, provider cards and forms.</p></div>
      <Segmented label="Layout density" value={density} options={densities} onChange={chooseDensity}/>
    </div>
    {changed && <div className="button-row"><Button onClick={() => {chooseDensity('comfortable');change(DEFAULT_APPEARANCE);}}>Reset to the default look</Button></div>}
  </section>;
}
