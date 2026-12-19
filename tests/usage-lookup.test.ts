import {test,expect} from 'bun:test';
import {configureInput,clearInput} from '../backend/native-parent';
import {readUsage} from '../backend/storage/usage-lookup';

test('private usage lookups validate the response and never silently use stale totals',async()=>{
  const counts={requests:2,errors:1,input:40,output:20};
  const calls:any[]=[];
  const server=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const body:any=await req.json();
    calls.push([new URL(req.url).pathname,req.headers.get('x-pg-input'),body]);
    if(body.id==='bad')return Response.json({...counts,ms:-1});
    if(body.id==='moved')return Response.redirect(req.url,307);
    return Response.json({...counts,ms:99,last:100,routes:[{route:'Local',requests:2,ignored:true}]});
  }});
  const fallback=()=>{throw Error('unexpected fallback');};
  try{
    configureInput('127.0.0.1:'+server.port,'synthetic');
    expect(await readUsage('account','fixture',fallback)).toEqual({...counts,ms:99});
    expect(await readUsage('agent','session',fallback)).toEqual({...counts,last:100,routes:[{route:'Local',requests:2}]});
    expect(calls[0]).toEqual(['/_v2/usage','synthetic',{kind:'account',id:'fixture'}]);
    for(const id of ['bad','moved'])await expect(readUsage('account',id,fallback)).rejects.toThrow('history unavailable');
    expect(calls.length).toBe(4);
  }finally{clearInput();server.stop(true);}
  expect(await readUsage('agent','session',()=>42)).toBe(42);
});
