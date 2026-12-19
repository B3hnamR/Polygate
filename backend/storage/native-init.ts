import type {Model} from '../types';
import { forget, listen, nativeEnabled, sendFrame } from '../native-pipe';

let scores:ReadonlyMap<string,number>|undefined;
export function nativePenalties(){
  if(!scores)throw Error('Missing native reliability snapshot');
  return scores;
}
function replaceScores(raw:string){
  try{
    const data=JSON.parse(raw);
    if(!data||typeof data!=='object'||Array.isArray(data))return;
    const entries=Object.entries<number>(data);
    if(entries.some(([,n])=>![0,4,8].includes(n)))return;
    scores=new Map(entries);
  }catch{ /* a malformed update never replaces the last verified snapshot */ }
}

let ready = false;
let snapshot:Model[]|undefined;
export function takeSnapshot(){
  if(!snapshot)throw Error('Missing native model snapshot');
  const models=snapshot;
  snapshot=undefined;
  return models;
}
let startup: Promise<void> | undefined;
export const databaseReady = () => ready;

// The preloaded fixture harness and normal worker share exactly one handshake.
export function prepareDatabase() {
  if (!nativeEnabled) return;
  return startup ??= new Promise<void>((resolve, reject) => {
    const rows:Model[]=[];
    listen('P',replaceScores);
    listen('I', decision => {
      if(decision.startsWith('row ')){
        try {
          const model=JSON.parse(JSON.parse(decision.slice(4)));
          if(typeof model?.id==='string'){rows.push(model);return;}
        } catch { /* reject the incomplete snapshot below */ }
      }
      forget('I');
      if (!scores || decision !== 'ok '+rows.length) return reject(new Error('Native database initialization failed'));
      snapshot=rows;
      ready = true;
      resolve();
    });
    sendFrame('PGI', {});
  });
}
