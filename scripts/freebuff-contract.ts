import {strict as assert} from 'node:assert';
import {listFreebuffModels,resolveFreebuffModel,freebuffLegacyModelDigest,FREEBUFF_MODELS,
  FREEBUFF_CLI_COMPILED_EXTRAS,freebuffCatalogEntries,type LiveCatalogRowInput} from '../backend/providers/freebuff/models';
import {messagesToWebPrompt} from '../backend/providers/freebuff/prompt';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyFreebuff(bridge:ProviderBridge){
  let count=0;
  const compare=(actual:unknown,expected:unknown)=>{
    assert.deepEqual(actual,JSON.parse(JSON.stringify(expected)));
    count++;
  };
  const now=new Date('2026-03-09T09:59:59.999Z');
  const ids=[...FREEBUFF_MODELS,...FREEBUFF_CLI_COMPILED_EXTRAS].map(m=>m.id);
  for(const id of [...ids,'unknown','', '  '+ids[1]+'  ']){
    for(const chain of [[],['unknown',ids[1]],['bad']]){
      compare(resolveFreebuffModel(id,chain,now,bridge),resolveFreebuffModel(id,chain,now));
    }
  }
  const live:LiveCatalogRowInput={key:'new',handle:'private-handle',tagline:'',displayName:'Live',premium:false,
    multimodal:true,dataUse:'service',access:'locked',badges:[{kind:'info',label:'sample'}],reasoningEffort:'high',
    legacyDigests:[freebuffLegacyModelDigest(ids[1]),' '+freebuffLegacyModelDigest(ids[0]).toUpperCase()+' ']};
  const second:LiveCatalogRowInput={...live,key:'second',access:'open',legacyDigests:[],efforts:['low','high'],defaultEffort:'low'};
  for(const rows of [[],[live],[live,second,live],[second,live,{...live,key:'duplicate'}]]){
    for(const prices of [{},{new:0,[ids[0]]:3,second:1.75},{[ids[0]]:5}]){
      compare(listFreebuffModels(now,rows,prices,bridge),listFreebuffModels(now,rows,prices));
    }
    compare(freebuffCatalogEntries(undefined,rows,now,bridge),freebuffCatalogEntries(undefined,rows,now));
  }
  for(const messages of [[],[null,{}, {content:'  '}],[{content:'こんにちは'}],
    [{role:'system',content:'policy'},{role:'user',content:[{text:'A'},{image:'url'},{text:'B'}]},
    {role:'assistant',content:'response'}]]){
    compare(messagesToWebPrompt(messages,bridge),messagesToWebPrompt(messages));
  }
  return count;
}
