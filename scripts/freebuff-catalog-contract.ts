import {strict as assert} from 'node:assert';
import {CatalogSlot} from '../backend/providers/freebuff/catalog-slot';
import {freebuffLegacyModelDigest} from '../backend/providers/freebuff/models';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyFreebuffCatalog(bridge:ProviderBridge){
  let comparisons=0;
  const check=(actual:unknown,expected:unknown)=>{
    assert.deepEqual(actual,JSON.parse(JSON.stringify(expected)));
    comparisons++;
  };
  const slot=new CatalogSlot(bridge);
  const reference=new CatalogSlot();
  const other=new CatalogSlot(bridge);
  const catalog={
    protocol:1,version:'v2',issuedAt:10,refreshAt:100,fetchId:'fixture',
    recommendedKey:'future',fallbackKey:'locked',sections:[{id:'one'}],
    costLadder:{stops:[{},null,{stop:'a',label:'A',state:'paid'},{stop:'b',label:'B',state:'other'}]},
    rows:[
      null,{}, {key:'no-handle',displayName:'bad'},
      {key:'locked',handle:'h1',displayName:'Locked',access:'locked',warning:'wait',
        replacesKeys:['alias','real',7],badges:[null,{kind:'new',label:'New',tone:'neutral',besideName:true}]},
      {key:'real',handle:'h2',displayName:'Real Model',efforts:[0,'high'],multimodal:1,premium:'yes',
        legacyDigests:[freebuffLegacyModelDigest('old-id').toUpperCase()],contextWindow:128000,placement:{order:1}},
      {key:'future',handle:'h3',displayName:'Coming',opensAt:50,compaction:{lean:true},sortOrder:-1},
    ],
  };
  try{
    check(other.publish(JSON.stringify({...catalog,fetchId:'separate'}),15)?.fetchId,'separate');
    for(const input of [catalog,{...catalog,fetchId:undefined,recommendedKey:'',fallbackKey:''},
      {...catalog,rows:[catalog.rows[2]]},{...catalog,rows:[catalog.rows[4]]},
      {...catalog,protocol:2},null,'bad']){
      const body=input==='bad'?'{':JSON.stringify(input);
      check(slot.publish(body,15),reference.publish(body,15));
      for(const now of [15,50,100]){
        check(slot.status(now),reference.status(now));
        for(const name of ['',' h1 ','alias','real','old-id','REAL model','future','unknown']){
          check(slot.select(name,now),reference.select(name,now));
        }
      }
    }
    for(const now of [0,1,4999,5000,5001,10000])check(slot.reserve(now),reference.reserve(now));
    slot.clear();
    check(slot.read(),null);
    check(slot.reserve(10001),false);
    check(other.read()?.fetchId,'separate');
    slot.remove();
    check(slot.publish(JSON.stringify(catalog),20),null);
    check(other.select('real',20)?.wireModel,'h2');
    return comparisons;
  }finally{slot.remove();other.remove();}
}
