import {test,expect} from 'bun:test';
import {verifyFreebuff} from '../scripts/freebuff-contract';
import {listFreebuffModels,resolveFreebuffModel} from '../backend/providers/freebuff/models';
import {messagesToWebPrompt} from '../backend/providers/freebuff/prompt';

test('Freebuff adapter excludes handles and preserves inventory, fallback and prompt contracts',()=>{
  let retries=0;
  const count=verifyFreebuff((input,out)=>{
    expect(input.toString()).not.toContain('private-handle');
    const req=JSON.parse(input.toString());
    const result=req.op==='list'?listFreebuffModels(new Date(req.now),req.rows,req.prices):
      req.op==='resolve'?resolveFreebuffModel(req.requested,req.chain,new Date(req.now)):messagesToWebPrompt(req.messages);
    const bytes=Buffer.from(JSON.stringify(result));
    if(bytes.length>out.length){retries++;return -bytes.length;}
    return bytes.copy(out);
  });
  expect(retries).toBeGreaterThan(0);
  expect(count).toBeGreaterThan(80);
});

test('bad native output fails without substituting a default model',()=>{
  expect(()=>resolveFreebuffModel('model',[],new Date(),()=>0)).toThrow('Invalid native');
  expect(()=>listFreebuffModels(new Date(),[],{},(_,out)=>out.write('[]'))).toThrow('Invalid native');
});
