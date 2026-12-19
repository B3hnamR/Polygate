import type {Model} from '../types';

export type ModelOrder=(input:Buffer,output:Buffer)=>number;
type Row=Pick<Model,'id'|'priority'|'score'|'latency'|'cooldownUntil'>;

const finite=(n:number)=>Number.isFinite(n)?n:0;

export function orderModels<T extends Row>(rows:T[],penalties:ReadonlyMap<string,number>,now:number,native?:ModelOrder){
  if(rows.length<2)return rows;
  const score=(m:T)=>finite(m.score)-(penalties.get(m.id)||0);
  const cooling=(m:T)=>Number(m.cooldownUntil>now);
  const latency=(m:T)=>finite(m.latency)||1e9;
  if(!native)return rows.slice().sort((a,b)=>cooling(a)-cooling(b)||finite(a.priority)-finite(b.priority)||
    score(b)-score(a)||latency(a)-latency(b));

  const input=Buffer.alloc(rows.length*32);
  rows.forEach((row,i)=>{
    const offset=i*32;
    input.writeDoubleLE(cooling(row),offset);
    input.writeDoubleLE(finite(row.priority),offset+8);
    input.writeDoubleLE(score(row),offset+16);
    input.writeDoubleLE(latency(row),offset+24);
  });
  const result=Buffer.alloc(rows.length*4,255);
  if(native(input,result)!==rows.length)throw Error('Incomplete model order');
  const seen=new Uint8Array(rows.length);
  return rows.map((_,i)=>{
    const position=result.readUInt32LE(i*4);
    if(position>=rows.length||seen[position])throw Error('Invalid model order');
    seen[position]=1;
    return rows[position];
  });
}
