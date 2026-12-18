import type {Model} from '../types';
import {decision} from '../dispatch/decision';

export type ModelWriter=(updates:Model[],removed:string[])=>Promise<void>;
let sequence=0;

// No timeout or local retry. A missing acknowledgement has an unknown commit
// outcome. Never switch to a second SQLite writer in the same process.
export const nativeWrite:ModelWriter=async (models,removed)=>{
  const updates=models.map(m=>[m.id,JSON.stringify(m)]);
  const result=await decision('PGM',{id:++sequence,updates,removed});
  if(result!=='ok') throw Error('Could not commit the model catalog');
};

export function orderedWrites(write:ModelWriter|undefined){
  let tail=Promise.resolve();
  const enqueue=(operation:()=>void|Promise<void>)=>{
    if(!write)return operation();
    const pending=tail.then(operation);
    tail=pending.catch(()=>{});
    return pending;
  };
  return Object.assign(enqueue,{drain:()=>tail});
}
