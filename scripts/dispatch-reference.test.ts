import {nextHealth} from '../backend/dispatch/health';
import {outputAllowance} from '../backend/dispatch/allowance';
import {freebuffState} from '../backend/providers/freebuff/pool';
import type {Provider,Model} from '../backend/types';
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
  const bounds=[];
  const settings=freebuffState();
  const prior=settings.transportMode;
  try {
    for(const mode of ['openai','kilo','deepai','zai','workbuddy','qwenwork','workspace','bearer'] as const){
      const kind=mode==='workspace'||mode==='bearer'?'freebuff':mode;
      if(mode==='workspace'||mode==='bearer')settings.transportMode=mode;
      for(const output of [0,64]){
        const m={id:'fixture/a',upstreamId:'fixture',output} as Model;
        for(const limits of [{max_tokens:5},{max_completion_tokens:100},{max_tokens:3,max_completion_tokens:10}]){
          for(const input of [0,15]){
            const {allowance,bound}=outputAllowance({kind} as Provider,m,{...limits,n:2,best_of:3});
            expect(allowance).toBeGreaterThan(0);
            bounds.push({bound:{...bound,input},expected:allowance+input});
          }
        }
      }
    }
  } finally {settings.transportMode=prior;}
  expect(bounds).toHaveLength(96);
  const health=[];
  for(const status of [200,400,401,403,404,410,429,503]){
    for(const failCount of [0,1,2,3]){
      const current={state:'cooldown' as const,failCount,cooldownUntil:123};
      for(const quota of [true,false])for(const cooldowns of [true,false]){
        for(const firstPause of [120000,900000])for(const retryAfter of [0,86400000]){
          const event={status,quota,cooldowns,firstPause,retryAfter,now:100};
          health.push({current,event,expected:nextHealth(current,event)});
        }
      }
    }
  }
  expect(health).toHaveLength(512);
  if(process.env.PG_PARITY_DIR)await Bun.write(process.env.PG_PARITY_DIR+'/dispatch.json',
    JSON.stringify({decisions,charges,bounds,health}));
});
