import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { modelStore } from '../backend/storage/models';
import type { Model } from '../backend/types';

test('mid-refresh failure rolls back SQLite, memory and retirement markers', () => {
  const db = new Database(':memory:');
  try {
    db.exec('CREATE TABLE models(id TEXT PRIMARY KEY, data TEXT NOT NULL)');
    const store = modelStore(db);
    const old = {id:'demo/old', providerId:'demo'} as Model;
    const fresh = {...old, id:'demo/new'};
    store.saveModel(old);
    db.exec("CREATE TRIGGER stop_delete BEFORE DELETE ON models BEGIN SELECT RAISE(ABORT,'disk error'); END");
    expect(() => store.commitCatalog([fresh], [old.id])).toThrow('disk error');
    expect([...store.models.keys()]).toEqual([old.id]);
    expect([...modelStore(db).models.keys()]).toEqual([old.id]);
    db.exec('DROP TRIGGER stop_delete');
    store.commitCatalog([fresh], [old.id]);
    store.saveModel(old);
    expect([...store.models.keys()]).toEqual([fresh.id]);
    expect([...modelStore(db).models.keys()]).toEqual([fresh.id]);
  } finally { db.close(); }
});
