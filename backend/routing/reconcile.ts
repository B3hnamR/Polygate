import type { Model, Provider } from '../types';
import { forget, listen, nativeEnabled, sendFrame } from '../native-pipe';

export const absent = 'Absent from latest provider catalog';
export const completeCatalog = (kind: Provider['kind']) =>
  ['qwenwork','workbuddy','free','kilo','zai','deepai','freebuff'].includes(kind);

const actions = ['update','retry','keep','remove','missing'] as const;
type Action = typeof actions[number];
let sequence = 0;

export async function reconciliation(p: Pick<Provider,'kind' | 'selected'>, authoritative: boolean, previous: Pick<Model,'id'|'state'|'error'|'checkedAt'>[], found: Set<string>) {
  const now = Date.now();
  const selected = !!p.selected?.length;
  const rows = previous.map(m => ({
    seen: found.has(m.id),
    absent: m.state === 'unavailable' && m.error === absent,
    available: m.state === 'available',
    checked: Number.isSafeInteger(m.checkedAt) && m.checkedAt > 0 ? m.checkedAt : 0,
  }));
  if (!nativeEnabled) {
    return rows.map((r): Action => {
      if (r.seen) return r.absent ? 'retry' : 'update';
      if (!authoritative) return 'keep';
      if (completeCatalog(p.kind) || selected) return 'remove';
      if (p.kind === 'openai' && r.available && r.checked > now - 7 * 86400000) return 'keep';
      return 'missing';
    });
  }
  const id = ++sequence;
  return new Promise<Action[]>((resolve, reject) => {
    listen('L' + id, decision => {
      forget('L' + id);
      try {
        const plan = JSON.parse(decision) as Action[];
        if (!Array.isArray(plan) || plan.length !== rows.length ||
            !plan.every((action, i) => actions.includes(action) &&
              rows[i].seen === (action === 'update' || action === 'retry') &&
              (authoritative || rows[i].seen || action === 'keep'))) throw Error();
        resolve(plan);
      } catch {
        reject(Error('Catalog reconciliation failed. Existing models were kept.'));
      }
    });
    sendFrame('PGL', {id, now, kind:p.kind, authoritative, selected, rows});
  });
}
