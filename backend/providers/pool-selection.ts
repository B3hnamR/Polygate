import {decision} from '../dispatch/decision';
import {nativeEnabled} from '../native-pipe';
import {qwenSelection} from './qwenwork/selection';
import {workbuddySelection} from './workbuddy/selection';

type Kind='qwenwork'|'workbuddy';
type Entry={id:string;paidVariantOf?:unknown};
let sequence=0;

export async function poolSelection<T extends Entry>(kind:Kind,list:T[],ids?:string[]):Promise<T[]>{
  if(!nativeEnabled)return kind==='workbuddy'?workbuddySelection(list,ids):qwenSelection(list,ids);
  const allow=new Set(ids);
  const restricted=allow.size>0;
  const rows=list.map(row=>({selected:allow.has(row.id),paid:kind==='workbuddy'&&!!row.paidVariantOf}));
  const reply=await decision('PGF',{id:++sequence,kind,restricted,rows},AbortSignal.timeout(15000));
  try{
    const indexes:unknown=JSON.parse(reply);
    if(!Array.isArray(indexes))throw Error();
    // Reject partial selections before an authoritative refresh can remove models.
    const expected=rows.reduce((n,r)=>n+Number(restricted?r.selected:!r.paid),0);
    if(indexes.length!==expected)throw Error();
    return indexes.map((index,i)=>{
      if(!Number.isSafeInteger(index)||index<0||index>=list.length||
        (i>0&&index<=indexes[i-1]))throw Error();
      const row=rows[index];
      if(restricted?!row.selected:row.paid)throw Error();
      return list[index];
    });
  }catch{
    throw Error('Invalid pool selection. Existing models were kept.');
  }
}
