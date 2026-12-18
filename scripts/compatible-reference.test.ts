import {expect,test} from 'bun:test';
import {project,pickerIds,mergeManualIds} from '../backend/providers/openai/discovery';

test('export compatible model picker and refresh decisions for Rust',async()=>{
  const edge='🌐'.repeat(99)+'a';
  const cases=[];
  const samples=[[],['a'],[{id:'a'},{id:'a',name:'updated'},'b'],
    [{id:'b'},'a',null,42,'  ',{},'c'],[edge,edge+'b',{id:edge}]];
  for(const list of samples){
    const visible=new Set(await pickerIds(list));
    const rows:number[]=[];
    for(const [i,row] of list.entries()){
      const id=typeof row==='string'?row:row&&typeof row==='object'&&'id' in row?row.id:null;
      if(id&&visible.delete(id))rows.push(i);
    }
    cases.push({input:project(list),expected:{rows,manual:[]}});
    for(const selected of [[],['a'],['b','a'],['unknown']]){
      for(const models of [[],['a'],['a','b','a'],['c','d']]){
        const choice={selected,models};
        const found=mergeManualIds(list,choice);
        const rows:number[]=[],manual:number[]=[];
        for(const row of found){
          const index=(list as unknown[]).indexOf(row);
          if(index>=0)rows.push(index);
          else manual.push(models.indexOf((row as {id:string}).id));
        }
        cases.push({input:project(list,choice),expected:{rows,manual}});
      }
    }
  }
  expect(cases).toHaveLength(85);
  expect(JSON.stringify(cases)).not.toContain('updated');
  if(process.env.PG_PARITY_DIR)
    await Bun.write(process.env.PG_PARITY_DIR+'/compatible.json',JSON.stringify(cases));
});
