import {expect,test} from 'bun:test';
import {parsePage,readPage} from '../backend/providers/openai/page';
import {verifyPages} from '../scripts/page-contract';

test('standalone model pages satisfy the desktop contract',()=>verifyPages());

test('decode native UTF-8 byte ranges and reject bad offsets',()=>{
  const bytes=Buffer.from('{"name":"模型","data":["🌐"]}');
  const start=BigInt(bytes.indexOf('[')),end=BigInt(bytes.indexOf(']')+1);
  const position=(start<<32n)|end;
  expect(parsePage(bytes,()=>position)).toEqual({list:['🌐'],partial:false});
  expect(parsePage(bytes,()=>position|(1n<<63n))).toEqual({list:['🌐'],partial:true});
  for(const invalid of [0n,position-1n,position+100n,(end<<32n)|start,1n<<32n]){
    expect(()=>parsePage(bytes,()=>invalid)).toThrow('no model list');
  }
});

test('a next link protects unlisted models without following server URLs',async()=>{
  for(const link of ['</other>; rel="next"', '</last>; rel=last, </2>; rel=next']){
    const response=Response.json({models:['m']},{headers:{link}});
    expect(await readPage(response)).toEqual({list:['m'],partial:true});
  }
  expect((await readPage(Response.json({models:[]},{headers:{link:'</1>; rel="prev"'}}))).partial).toBe(false);
});
