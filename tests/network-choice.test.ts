import {expect,test} from 'bun:test';
import {networkIndex} from '../backend/routing/network';

const rows=[
  {available:true,excluded:false,direct:true,latency:0},
  {available:true,excluded:false,preferred:true,latency:22},
  {available:true,excluded:false,warp:true},
];

test('network decisions use distinct rotation, standby and fastest ordering',()=>{
  expect(networkIndex(rows,'ordered',0)).toBe(0);
  expect(networkIndex(rows,'preferred',0)).toBe(1);
  expect(networkIndex(rows,'standby',0)).toBe(2);
  expect(networkIndex(rows,'fastest',0)).toBe(2);
  expect(networkIndex(rows,'rotate',4294967297)).toBe(2);
  const known=[...rows.slice(0,2),{...rows[2],latency:0}];
  expect(networkIndex(known,'fastest',0)).toBe(0);
  const tried=[...rows.slice(0,2),{...rows[2],excluded:true}];
  expect(networkIndex(tried,'standby',0)).toBe(1);
});

test('native snapshots omit route identity and reject inactive or invalid choices',()=>{
  const pool=rows.map((r,i)=>({...r,id:'private',token:'private',url:'private',available:i!==0,excluded:i===1}));
  expect(networkIndex(pool,'ordered',0,bytes=>{
    expect(bytes.toString()).not.toContain('private');
    return 2;
  })).toBe(2);
  for(const index of [-2,-1,0,1,3,NaN,0.5]){
    expect(()=>networkIndex(pool,'ordered',0,()=>index)).toThrow('Invalid network route');
  }
  expect(networkIndex([], 'rotate',0,()=>-1)).toBe(-1);
});
