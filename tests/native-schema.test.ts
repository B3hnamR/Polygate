import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { readFileSync } from 'node:fs';
import { initializeLegacy } from '../backend/storage/legacy-schema';

function sql(name: string) {
  return readFileSync(new URL('../native/src/storage/schema/' + name + '.sql', import.meta.url), 'utf8');
}

test('native SQL preserves historical counters and matches worker migration', () => {
  const hour = Math.floor(Date.now() / 3600000);
  const reference = new Database(':memory:');
  const native = new Database(':memory:');
  try {
    for (const db of [reference, native]) {
      db.exec(sql('base'));
      db.exec('ALTER TABLE requests ADD COLUMN accountId TEXT');
      const insert = db.prepare('INSERT INTO requests(id,time,model,route,status,input,output,ms,keyId,accountId) VALUES (?,?,?,?,?,?,?,?,?,?)');
      insert.run('one', hour*3600000, 'alpha', 'local', 429, 1, 0, 40, 'key', 'abc');
      insert.run('two', (hour-1)*3600000, 'beta', '', 200, 3, 5, 120, null, null);
      db.exec('CREATE TABLE usage_hourly(hour INTEGER PRIMARY KEY, requests INTEGER, errors INTEGER, input INTEGER, output INTEGER, ms INTEGER)');
      db.run('INSERT INTO usage_hourly VALUES (?,9,3,200,30,123)', [hour-1]);
    }
    initializeLegacy(reference);
    native.exec(sql('fault'));
    native.exec('ALTER TABLE requests ADD COLUMN detail TEXT; ALTER TABLE requests ADD COLUMN session TEXT');
    native.exec(sql('rollups'));
    for (const name of ['models','keys','accounts']) native.exec(sql(name));
    for (let i=0; i<2; i++) native.run(sql('hourly'), [(hour-72)*3600000]);
    for (const name of ['usage_daily','usage_keys_daily','usage_accounts_daily','usage_hourly','requests']) {
      const query = 'SELECT * FROM ' + name + ' ORDER BY 1,2';
      expect(native.query(query).all()).toEqual(reference.query(query).all());
    }
  } finally {
    reference.close();
    native.close();
  }
});
