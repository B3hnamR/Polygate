import {expect,test} from 'bun:test';
import {verifyEconomy} from '../scripts/freebuff-economy-contract';
import {updateEconomy} from '../backend/providers/freebuff/economy';

test('partial Freebuff updates preserve missing sections and explicit zero balances',()=>{
  expect(verifyEconomy((input,out)=>{
    const req=JSON.parse(input.toString());
    const next:any=req.previous?{freebucks:req.previous}:{};
    updateEconomy(next,req);
    return out.write(JSON.stringify(next));
  })).toBe(24);
});

test('only economic fields cross the bridge and invalid updates are atomic',()=>{
  const acct={token:'secret',freebucksBalance:42};
  expect(()=>updateEconomy(acct,{token:'private',freebucks:{balance:1}},(input,out)=>{
    expect(JSON.parse(input.toString())).toEqual({op:'economy',previous:null,freebucks:{balance:1},subscription:null});
    return out.write(JSON.stringify({freebucksBalance:1,token:'bad'}));
  })).toThrow('Invalid native');
  expect(acct).toEqual({token:'secret',freebucksBalance:42});
});
