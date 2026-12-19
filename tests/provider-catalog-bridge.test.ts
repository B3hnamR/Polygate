import {expect,test} from 'bun:test';
import {verifyProviderCatalog} from '../scripts/provider-catalog-contract';
import {parseQwenModels} from '../backend/providers/qwenwork/catalog';
import {workbuddyModels} from '../backend/providers/workbuddy/catalog';
import type {CatalogBridge} from '../backend/providers/native-catalog';

test('catalog bridge validates 31 reference snapshots and retries short buffers',()=>{
  let grew=0;
  const scripted:CatalogBridge=(bytes,out)=>{
    const {kind,rows,region}=JSON.parse(bytes.toString());
    let reply;
    try{
      reply={models:kind==='workbuddy'?workbuddyModels(rows,region):parseQwenModels({catalog:rows})};
    }catch(error){
      const message=(error as Error).message;
      reply={error:kind==='qwenwork'?'unsupported':message.includes('invalid')?'invalid_id':
        message.includes('chat models')?'no_chat':'empty'};
    }
    const result=Buffer.from(JSON.stringify(reply));
    if(result.length>out.length){grew++;return -result.length;}
    return result.copy(out);
  };
  expect(verifyProviderCatalog(scripted)).toBe(31);
  expect(grew).toBeGreaterThan(0);
});

test('rejects duplicate IDs, wrong regions, malformed data and excessive buffer requests',()=>{
  const models=workbuddyModels([{id:'first'}],'cn');
  const read=(fn:CatalogBridge)=>workbuddyModels([{id:'a'},{id:'b'}],'global',fn);
  for(const reply of [{models},{models:[]},{models:[models[0],models[0]]},{error:'unknown'}])
    expect(()=>read((_,out)=>out.write(JSON.stringify(reply)))).toThrow('Invalid native');
  for(const n of [0,-999999999,NaN])expect(()=>read(()=>n)).toThrow('Invalid native');
  expect(()=>read((_,out)=>out.write('{'))).toThrow('Invalid native');
});
