import {test,expect} from 'bun:test';
import {verifyFreebuffCatalog} from '../scripts/freebuff-catalog-contract';
import {CatalogSlot} from '../backend/providers/freebuff/catalog-slot';
import {FreebuffCatalogManager} from '../backend/providers/freebuff/catalog';
import {freebuffState} from '../backend/providers/freebuff/pool';

test('catalog contract checks normalization, precedence, release times and independent cooldowns',()=>{
  const slots=new Map<string,CatalogSlot>();
  const comparisons=verifyFreebuffCatalog((input,out)=>{
    const {op,slot,command:c}=JSON.parse(input.toString());
    expect(op).toBe('catalog');
    const entry=slots.get(slot)??new CatalogSlot();
    slots.set(slot,entry);
    let value;
    switch(c.action){
      case 'publish':value=!!entry.publish(c.body,c.now);break;
      case 'status':value=entry.status(c.now);break;
      case 'select':value=entry.select(c.requested,c.now);break;
      case 'reserve':value=entry.reserve(c.now);break;
      case 'clear':entry.clear();value=true;break;
      case 'remove':slots.delete(slot);value=true;break;
      case 'read':value=entry.read();break;
      default:throw Error('Unknown command');
    }
    return out.write(JSON.stringify(value));
  });
  expect(comparisons).toBe(208);
  expect(slots.size).toBe(0);
});

test('native responses cannot substitute a handle or return a model before its opening',()=>{
  const row={key:'a',handle:'one',displayName:'A',opensAt:50};
  for(const [wireModel,now] of [['two',60],['one',49]] as const){
    const slot=new CatalogSlot((_,out)=>out.write(JSON.stringify({catalogMode:true,catalogKey:'a',wireModel,row})));
    expect(()=>slot.select('a',now)).toThrow('Invalid native');
  }
});

test('removing an account while fetching cannot republish its old catalog',async()=>{
  const state=freebuffState();
  const signing=state.deviceSigningEnabled;
  state.deviceSigningEnabled=false;
  try{
    let release!:(r:Response)=>void;
    let calls=0;
    const response=(version:string)=>Response.json({protocol:1,issuedAt:0,refreshAt:20,version,
      rows:[{key:'a',handle:version,displayName:'A'}]});
    const manager=new FreebuffCatalogManager({now:()=>1,fetch:async()=>{
      if(++calls===1)return new Promise<Response>(resolve=>{release=resolve;});
      return response('current');
    }});
    const acct={id:'a',kind:'bearer' as const,token:'fixture',enabled:true,name:'A',addedAt:1};
    const old=manager.fetchForAccount(acct,'direct');
    manager.removeAccount('a');
    await manager.fetchForAccount(acct,'direct');
    release(response('obsolete'));
    expect((await old).kind).toBe('unsupported');
    expect(manager.get('a')?.version).toBe('current');
  }finally{state.deviceSigningEnabled=signing;}
});
