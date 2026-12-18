if(process.env.POLYGATE_HARNESS!=='1' || process.env.PG_V2_SMOKE!=='1' || process.env.POLYGATE_V2_QUEUE!=='synthetic')
  throw Error('Run using the isolated model pipe harness');

import assert from 'node:assert/strict';
const {verifyModelWrites}=await import('../backend/storage/model-smoke');
const {commitCatalog,models,db,record,clearRequests}=await import('../backend/state');
await verifyModelWrites();
const row={id:'fixture/old',providerId:'fixture'};
await commitCatalog([row],[]);
db.exec("CREATE TRIGGER stop_delete BEFORE DELETE ON models BEGIN SELECT RAISE(ABORT,'synthetic disk failure'); END");
await assert.rejects(commitCatalog([{...row,id:'fixture/new'}],[row.id]),/commit/);
assert.equal(models.get(row.id),row);
assert.equal(models.has('fixture/new'),false);
assert.deepEqual(db.query('SELECT id FROM models').all(),[{id:row.id}]);
db.exec('DROP TRIGGER stop_delete');
await commitCatalog([],[row.id]);
assert.equal(models.size,0);
await (await import('./activity-pipe.fixture.mjs')).verifyHistory(db,record);
await clearRequests();
assert.deepEqual(db.query('SELECT id FROM requests').all(),[]);
assert.deepEqual(db.query('SELECT requests FROM usage_hourly').get(),{requests:2});
process.exit(0);
