import { settings } from '../state';
import { rankedModels } from '../providers';
import { chainFor, modelFor, AUTO_STEPS } from '../chains';
import { judge, keyProblem, select, autoOrder, type Needs, type Verdict } from '../plan';
import type { Model, ApiKey } from '../types';
import { resolveExact } from './exact';

// ---- the preview: the same choices as a real request, asked without sending anything
export type PlanStep = { model: string; provider: string; status: 'try' | 'backup' | 'skip' | 'later'; reason: string; via?: string; from?: string };
export type Plan = { request: string; kind: 'auto' | 'chain' | 'model'; key: string | null; needs: Needs; steps: PlanStep[]; notes: string[]; summary: string; sent: false };
const SHOW_ROWS = 12;
export async function previewRouting(requested: string, key: ApiKey | undefined, needs: Needs): Promise<Plan> {
  const asked = requested.trim() || 'auto'; const notes: string[] = []; const ranked = rankedModels();
  if (key) { const why = keyProblem(key); if (why) notes.push(`This client key cannot be used right now: ${why}.`); }
  type Row = { id: string; m?: Model; v: Verdict; from?: string; chosen: boolean; note?: string };
  const rows: Row[] = [];
  // An alias (auto, auto:smart, auto:fast) goes through the same selection as a real request; a few models after the chosen ones are shown for context.
  const alias = (name: string, limit: number) => {
    const sel = select(autoOrder(name, ranked), limit, key, needs, { extra: 2 });
    if (!sel.rows.length) notes.push(`No model is available for "${name}" right now.`);
    if (sel.fallback === 'capability') notes.push('No model is listed as able to handle this request, so the best ones are tried anyway: provider listings are not always right.');
    // Everything was judged; only what is shown is cut: the first rows and every chosen model, with a note for the rest.
    const shown = sel.rows.filter((r, i) => i < SHOW_ROWS || sel.picked.includes(r.m));
    if (shown.length < sel.rows.length) notes.push(`${sel.rows.length - shown.length} more models were checked and skipped for the same kinds of reasons.`);
    for (const r of shown) rows.push({ id: r.m.id, m: r.m, v: r.v, from: name === asked ? undefined : name, chosen: sel.picked.includes(r.m) });
    if (sel.fallback === 'capability') for (const m of sel.picked) { const i = rows.findIndex(r => r.m === m); const v = judge(m, key, needs, false); if (i >= 0) rows[i] = { ...rows[i], v: { ...v, reason: `tried anyway: ${rows[i].v.reason}` }, chosen: true }; }
  };
  let kind: Plan['kind'] = 'model';
  const chain = chainFor(asked);
  if (chain) {
    kind = 'chain'; if (!chain.enabled) notes.push(`The chain "${chain.name}" is switched off, so a request for it is refused.`);
    for (const step of chain.models) {
      if (AUTO_STEPS.includes(step)) { alias(step, 3); continue; }
      const m = modelFor(step);
      if (!m) rows.push({ id: step, v: { ok: false, short: 'unknown', reason: 'Polygate no longer lists this model' }, chosen: false });
      else { const v = judge(m, key, needs, false); rows.push({ id: m.id, m, v, chosen: v.ok }); }
    }
  } else if (AUTO_STEPS.includes(asked)) { kind = 'auto'; alias(asked, settings.fallback ? 3 : 1); }
  else {
    const m = await resolveExact(asked);
    if (!m) rows.push({ id: asked, v: { ok: false, short: 'unknown', reason: 'Polygate does not know a model or chain with this name' }, chosen: false });
    else { const v = judge(m, key, needs, false); rows.push({ id: m.id, m, v, chosen: v.ok }); }
  }
  let first = true;
  const steps: PlanStep[] = rows.map(r => {
    const provider = r.m ? settings.providers.find(p => p.id === r.m!.providerId)?.name || r.m.providerId : '-';
    const from = r.from ? { from: r.from } : {};
    if (!r.v.ok && !r.chosen) return { model: r.id, provider, status: 'skip' as const, reason: r.v.reason, ...from };
    if (!r.chosen) return { model: r.id, provider, status: 'later' as const, reason: 'not reached: the models before it are tried first', ...from };
    const status = first ? 'try' as const : 'backup' as const; first = false;
    return { model: r.id, provider, status, reason: r.v.reason, via: r.v.via, ...from };
  });
  const head = steps.find(s => s.status === 'try');
  const summary = head ? `Would try ${head.model} first${head.via ? `, through ${head.via}` : ''}.` : 'No model can take this request right now.';
  return { request: asked, kind, key: key?.name ?? null, needs, steps, notes, summary, sent: false };
}
