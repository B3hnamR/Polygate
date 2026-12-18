import assert from 'node:assert/strict';

export async function verifyHistory(db,record,inject){
  const time=Date.now();
  const entry={id:'first',time,model:'beta',provider:'demo',protocol:'chat',route:'direct',
    status:200,ms:123,input:20,output:7,error:'',keyId:'fixture',accountId:'pool',
    session:'example',detail:'{"v":1}',secret:'private-value',
    spent:[{model:'alpha',route:'retry',input:3,output:1,secret:'private-value'},
      {model:'beta',route:'direct',input:17,output:6}]};
  inject.exec("CREATE TRIGGER stop_account BEFORE INSERT ON usage_accounts_daily BEGIN SELECT RAISE(ABORT,'rollup error'); END");
  await assert.rejects(record(entry),/commit/);
  for(const name of ['requests','usage_daily','usage_hourly','usage_keys_daily','usage_accounts_daily'])
    assert.deepEqual(db.query('SELECT * FROM '+name).all(),[]);
  inject.exec('DROP TRIGGER stop_account');
  const failure={...entry,id:'second',input:1,output:0,status:503,fault:true,error:'x'.repeat(812),
    spent:[],accountId:undefined,detail:undefined,session:undefined};
  await Promise.all([record(entry),record(failure)]);
  assert.deepEqual(db.query('SELECT model,requests,errors,input,output FROM usage_daily ORDER BY model').all(),[
    {model:'alpha',requests:0,errors:0,input:3,output:1},
    {model:'beta',requests:2,errors:1,input:18,output:6},
  ]);
  assert.deepEqual(db.query('SELECT requests,input,output FROM usage_accounts_daily').get(),
    {requests:1,input:20,output:7});
  for(const summary of ['usage_hourly','usage_keys_daily'])
    assert.deepEqual(db.query('SELECT requests,errors,input,output FROM '+summary).get(),
      {requests:2,errors:1,input:21,output:7});
  assert.deepEqual(db.query('SELECT id,fault,length(error) n,session FROM requests ORDER BY id').all(),[
    {id:'first',fault:0,n:0,session:'example'},{id:'second',fault:1,n:800,session:null},
  ]);
}
