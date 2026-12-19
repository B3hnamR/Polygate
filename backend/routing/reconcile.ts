import {referenceCapabilities,type Capabilities,type Signals} from './capabilities';
import type { Model, Provider } from '../types';
import { forget, listen, nativeEnabled, sendFrame } from '../native-pipe';

export const absent = 'Absent from latest provider catalog';
export const completeCatalog = (kind: Provider['kind']) =>
  ['qwenwork','workbuddy','free','kilo','zai','deepai','freebuff'].includes(kind);

const actions = ['update','retry','keep','remove','missing'] as const;
type Action = typeof actions[number];
let sequence = 0;

export async function reconciliation(p: Pick<Provider,'kind' | 'selected'>, authoritative: boolean, previous: Pick<Model,'id'|'state'|'error'|'checkedAt'>[], found: Set<string>,features:Signals[]=[]) {
  const now = Date.now();
  const selected = !!p.selected?.length;
  const rows = previous.map(m => ({
    seen: found.has(m.id),
    absent: m.state === 'unavailable' && m.error === absent,
    available: m.state === 'available',
    checked: Number.isSafeInteger(m.checkedAt) && m.checkedAt > 0 ? m.checkedAt : 0,
  }));
  if (!nativeEnabled) {
    const actions=rows.map((r): Action => {
      if (r.seen) return r.absent ? 'retry' : 'update';
      if (!authoritative) return 'keep';
      if (completeCatalog(p.kind) || selected) return 'remove';
      if (p.kind === 'openai' && r.available && r.checked > now - 7 * 86400000) return 'keep';
      return 'missing';
    });
    return {actions,capabilities:features.map(s=>referenceCapabilities(p.kind,s))};
  }
  const id = ++sequence;
  return new Promise<{actions:Action[];capabilities:Capabilities[]}>((resolve, reject) => {
    listen('L' + id, decision => {
      forget('L' + id);
      try {
        const {actions:plan,capabilities}=JSON.parse(decision) as {actions:Action[];capabilities:Capabilities[]};
        if(!Array.isArray(capabilities)||capabilities.length!==features.length)throw Error();
        const checked=capabilities.map((row,i)=>validate(row,features[i]));
        if (!Array.isArray(plan) || plan.length !== rows.length ||
            !plan.every((action, i) => actions.includes(action) &&
              rows[i].seen === (action === 'update' || action === 'retry') &&
              (authoritative || rows[i].seen || action === 'keep'))) throw Error();
        resolve({actions:plan,capabilities:checked});
      } catch {
        reject(Error('Catalog reconciliation failed. Existing models were kept.'));
      }
    });
    sendFrame('PGL', {id, now, kind:p.kind, authoritative, selected, rows,features});
  });
}

function validate(row:Capabilities,input:Signals):Capabilities{
  const {context,output,reasoning,tools,images,score,priority}=row;
  const c=input.compatible;
  const bound=input.knownOutput||input.output||c?.maxOutput||c?.maxCompletion||c?.providerCompletion||input.priorOutput;
  const expectedContext=input.context||c?.contextWindow||c?.providerContext||input.knownContext||input.priorContext;
  if(context!==expectedContext||!Number.isSafeInteger(output)||output<0||
     (input.learned && (!output||output>input.learned))||
     (bound && (!output||output>bound))||(!bound&&!input.learned&&output!==0)||
     typeof reasoning!=='boolean'||tools!==(c?.parameterTools??input.tools)||images!==input.images||
     !Number.isInteger(score)||score<46||score>83||![100,150].includes(priority))throw Error();
  return {context,output,reasoning,tools,score,priority,...(images!==undefined?{images}:{})};
}
