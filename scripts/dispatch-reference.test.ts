import {test,expect} from 'bun:test';
import {referenceFailure,type Failure} from '../backend/dispatch/failure';
import {debit,type Evidence} from '../backend/dispatch/usage';

test('export dispatch and metering decisions for the native comparison',async()=>{
  const decisions=[];
  for(const kind of ['http','route','transport'] as const){
    for(const status of (kind==='http'?[400,401,403,404,410,429,500,502,503]:[0])){
      for(let bits=0;bits<32;bits++){
        const f:Failure={kind,status,remaining:!!(bits&1),chain:!!(bits&2),later:!!(bits&4),
          pool:!!(bits&8),refused:!!(bits&16)};
        const action=referenceFailure(f);
        if(!f.remaining)expect(['retry','repeat']).not.toContain(action);
        if(action==='next')expect(f.later).toBe(true);
        if(action==='retry')expect(kind==='transport'||status>=500).toBe(true);
        decisions.push({frame:{id:decisions.length,...f},action});
      }
    }
  }
  expect(decisions).toHaveLength(352);
  const charges=[];
  for(const characters of [0,1,4,5,45,1000]){
    for(const reported of [{input:0,output:0},{input:80,output:11}]){
      for(const terminal of [undefined,{input:0,output:0},{input:10,output:9}]){
        for(const refused of [undefined,{input:2},{output:0},{input:0,output:12}]){
          const sample:Evidence={estimated:40,characters,reported,terminal,refused};
          const {input,output}=debit(sample);
          const tokens=input+output;
          expect(Number.isSafeInteger(tokens)).toBe(true);
          charges.push({sample,tokens});
        }
      }
    }
  }
  expect(charges).toHaveLength(144);
  if(process.env.PG_PARITY_DIR)await Bun.write(process.env.PG_PARITY_DIR+'/dispatch.json',
    JSON.stringify({decisions,charges}));
});
