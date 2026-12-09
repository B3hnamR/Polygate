import { useMemo, useState } from 'react';
import { Search } from 'lucide-react';

export type PickItem = { id: string; group?: string; note?: string };

// A searchable checklist of models, used wherever a set of models is chosen (a provider's list, a client key's allowed models).
// "All" and "None" act on what the search shows, so a search can be used to choose a family of models in one step.
export function ModelChecklist({ items, chosen, onChange, label, empty = 'No models to choose from yet.' }: { items: PickItem[]; chosen: string[]; onChange: (ids: string[]) => void; label: string; empty?: string }) {
  const [query, setQuery] = useState('');
  const picked = useMemo(() => new Set(chosen), [chosen]);
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const shown = useMemo(() => items.filter(i => words.every(w => `${i.id} ${i.group || ''}`.toLowerCase().includes(w))), [items, query]);
  const groups = useMemo(() => { const out = new Map<string, PickItem[]>(); for (const i of shown) out.set(i.group || '', [...(out.get(i.group || '') || []), i]); return [...out]; }, [shown]);
  const set = (ids: string[], on: boolean) => { const next = new Set(picked); for (const id of ids) on ? next.add(id) : next.delete(id); onChange(items.map(i => i.id).filter(id => next.has(id)).concat([...next].filter(id => !items.some(i => i.id === id)))); };
  const count = items.filter(i => picked.has(i.id)).length;
  if (!items.length) return <p className="subtle model-pick-empty">{empty}</p>;
  return <div className="model-pick">
    <div className="model-pick-bar">
      <label className="model-pick-search"><Search size={15} aria-hidden="true" /><input type="search" value={query} onChange={e => setQuery(e.target.value)} placeholder="Search models" aria-label={`Search ${label}`} /></label>
      <span className="model-pick-count" role="status">{count} of {items.length} chosen</span>
      <button type="button" className="text-button" disabled={!shown.length} onClick={() => set(shown.map(i => i.id), true)}>{query ? 'Choose shown' : 'All'}</button>
      <button type="button" className="text-button" disabled={!shown.length} onClick={() => set(shown.map(i => i.id), false)}>{query ? 'Clear shown' : 'None'}</button>
    </div>
    <div className="model-pick-list" role="group" aria-label={label}>
      {groups.map(([group, list]) => <div key={group} className="model-pick-group">
        {group && <div className="model-pick-group-name">{group}<span>{list.filter(i => picked.has(i.id)).length} of {list.length}</span></div>}
        {list.map(i => <label key={i.id} className={picked.has(i.id) ? 'chosen' : ''}>
          <input type="checkbox" checked={picked.has(i.id)} onChange={e => set([i.id], e.target.checked)} />
          <code>{i.id}</code>{i.note && <small>{i.note}</small>}
        </label>)}
      </div>)}
      {!shown.length && <p className="subtle model-pick-empty">No model matches "{query}".</p>}
    </div>
  </div>;
}
