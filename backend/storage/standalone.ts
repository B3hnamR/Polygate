import {Database} from 'bun:sqlite';
import {existsSync} from 'node:fs';
import {join} from 'node:path';
import {initializeLegacy} from './legacy-schema';

export function openStandalone(dir:string,readOnly:boolean){
  const databasePath=join(dir,'activity.sqlite');
  const db=readOnly ? snapshot(databasePath) : new Database(databasePath,{create:true});
  initializeLegacy(db);
  return db;
}

// Inspect a consistent SQLite snapshot in memory; migrations must not modify a live gateway's database.
function snapshot(databasePath:string){
  if (!existsSync(databasePath)) return new Database(':memory:');
  const source = new Database(databasePath, { readonly: true });
  try {
    const snapshot = source.serialize();
    // serialize includes committed WAL pages, but its header still asks SQLite to open a WAL file.
    // An in-memory snapshot has no sidecar: mark its read/write format as rollback-journal.
    snapshot[18] = 1; snapshot[19] = 1;
    return Database.deserialize(snapshot);
  } finally { source.close(); }
}
