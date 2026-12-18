import {Database} from 'bun:sqlite';
import {expect,test} from 'bun:test';
import {activityStore} from '../backend/storage/activity';
import {initializeLegacy} from '../backend/storage/legacy-schema';

test('failure in the last usage rollup leaves no partial request or debit',()=>{
  const db=new Database(':memory:');
  try{
    initializeLegacy(db);
    const record=activityStore(db);
    const row={id:'a',time:Date.now(),model:'second',provider:'demo',protocol:'chat',
      route:'final',status:200,ms:99,input:12,output:4,error:'',keyId:'fixture',accountId:'account',
      spent:[{model:'first',route:'failed',input:5,output:1},{model:'second',route:'final',input:7,output:3}]};
    db.exec("CREATE TRIGGER stop_account BEFORE INSERT ON usage_accounts_daily BEGIN SELECT RAISE(ABORT,'disk error'); END");
    expect(()=>record(row)).toThrow('disk error');
    for(const table of ['requests','usage_daily','usage_hourly','usage_keys_daily','usage_accounts_daily'])
      expect(db.query('SELECT * FROM '+table).all()).toEqual([]);
    db.exec('DROP TRIGGER stop_account');
    record(row);
    expect(db.query('SELECT model,route,requests,input,output FROM usage_daily ORDER BY model').all()).toEqual([
      {model:'first',route:'failed',requests:0,input:5,output:1},
      {model:'second',route:'final',requests:1,input:7,output:3},
    ]);
    expect(()=>record(row)).toThrow();
    expect(db.query('SELECT requests,input,output FROM usage_hourly').get()).toEqual({requests:1,input:12,output:4});
  }finally{db.close();}
});
