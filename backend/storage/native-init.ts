import type {Model} from '../types';
import { forget, listen, nativeEnabled, sendFrame } from '../native-pipe';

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
    listen('I', decision => {
      if(decision.startsWith('row ')){
        try {
          const model=JSON.parse(JSON.parse(decision.slice(4)));
          if(typeof model?.id==='string'){rows.push(model);return;}
        } catch { /* reject the incomplete snapshot below */ }
      }
      forget('I');
      if (decision !== 'ok '+rows.length) return reject(new Error('Native database initialization failed'));
      snapshot=rows;
      ready = true;
      resolve();
    });
    sendFrame('PGI', {});
  });
}
