import {afterAll,expect,test} from 'bun:test';
import {compatibleCatalog,detectProviderModels} from '../backend/providers/openai/catalog';
import type {Provider} from '../backend/types';

let payload:unknown;
const server=Bun.serve({hostname:'127.0.0.1',port:0,fetch:()=>Response.json(payload)});
afterAll(()=>server.stop(true));
const p:Provider={id:'fixture',kind:'openai',name:'Fixture',enabled:true,routeId:'direct',
  baseUrl:'http://127.0.0.1:'+server.port,apiKey:'',models:['manual']};
const read=()=>compatibleCatalog(p,()=>p.routeId);

test('malformed rows cannot retire a previously listed model',async()=>{
  payload={models:[null,{id:' '},{id:1},{id:'valid',name:'Valid'}]};
  expect(await read()).toEqual({authoritative:false,found:[{id:'valid',name:'Valid'},{id:'manual'}]});
  expect(await detectProviderModels(p)).toEqual(['valid']);
});

test('data takes precedence and an invalid envelope falls back only to manual IDs',async()=>{
  payload={data:[],models:['ignored']};
  expect(await read()).toEqual({authoritative:true,found:[{id:'manual'}]});
  payload={data:{error:true},models:['ignored']};
  expect(await read()).toEqual({authoritative:false,found:[{id:'manual'}]});
  await expect(compatibleCatalog({...p,models:[]},()=>p.routeId)).rejects.toThrow('no model list');
  await expect(detectProviderModels(p)).rejects.toThrow('not with a model list');
});

test('picker counts UTF-16 units while discovery preserves longer IDs',async()=>{
  const edge='🌐'.repeat(99)+'a', long=edge+'b';
  payload={models:[long,edge,{id:edge}]};
  expect(await detectProviderModels(p)).toEqual([edge]);
  expect((await read()).found).toEqual([long,edge,{id:edge},{id:'manual'}]);
});

test('paginated discovery keeps the first page and leaves missing models alone',async()=>{
  payload={data:['visible'],has_more:true};
  expect(await read()).toEqual({authoritative:false,found:['visible',{id:'manual'}]});
  expect(await detectProviderModels(p)).toEqual(['visible']);
});
