import {test,expect} from 'bun:test';
import {configureInput,clearInput} from '../backend/native-parent';
import {readUsage,readRelays,recentLogs} from '../backend/storage/usage-lookup';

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

test('native relay and MCP log reads preserve filters and reject malformed rows',async()=>{
  const counts={ok:2,refused:0,usedUp:1,redirected:3,failed:1,activeDays:2};
  const event={id:1,time:40,level:'warn' as const,message:'test',source:'fixture',detail:null};
  const filter={limit:1,q:'fixture'};
  const server=Bun.serve({hostname:'127.0.0.1',port:0,async fetch(req){
    const body:any=await req.json();
    if(body.kind==='logs')return Response.json(body.filter.q===filter.q?[event]:[{...event,time:-1}]);
    const row={...counts,route:'r1',extra:true};
    return Response.json(body.days===7?[row]:[row,row]);
  }});
  try{
    configureInput('127.0.0.1:'+server.port,'synthetic');
    expect((await readRelays(7))?.get('r1')).toEqual(counts);
    expect(await recentLogs(filter,()=>[])).toEqual([event]);
    await expect(recentLogs({},()=>[])).rejects.toThrow('history unavailable');
    await expect(readRelays(30)).rejects.toThrow('history unavailable');
  }finally{clearInput();server.stop(true);}
  expect(await readRelays(7)).toBeUndefined();
  expect(await recentLogs(filter,()=>[])).toEqual([]);
});
