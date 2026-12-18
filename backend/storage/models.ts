import type { Database } from 'bun:sqlite';
import type { Model } from '../types';

export function modelStore(db: Database) {
  const models = new Map<string, Model>();
  const generations = new Map<string, number>();
  const instances = new WeakMap<Model, number>();
  const upsert = db.query('INSERT OR REPLACE INTO models(id,data) VALUES (?,?)');
  const remove = db.query('DELETE FROM models WHERE id=?');

  function publish(m: Model) {
    models.set(m.id, m);
    instances.set(m, generations.get(m.id) ?? 0);
  }
  for (const row of db.query('SELECT data FROM models').all() as {data: string}[]) {
    try {
      const m = JSON.parse(row.data);
      if (typeof m?.id === 'string') publish(m);
    } catch { /* Leave broken rows for the next catalog refresh. */ }
  }

  function retire(id: string) {
    generations.set(id, (generations.get(id) ?? 0) + 1);
    models.delete(id);
  }

  function saveModel(m: Model) {
    const previous = instances.get(m);
    if (previous !== undefined && previous !== (generations.get(m.id) ?? 0)) return;
    upsert.run(m.id, JSON.stringify(m));
    publish(m);
  }

  function removeModel(id: string) {
    remove.run(id);
    retire(id);
  }

  const replace = db.transaction((updates: Model[], removed: string[]) => {
    for (const m of updates) upsert.run(m.id, JSON.stringify(m));
    for (const id of removed) remove.run(id);
  });

  // Publish only after commit. A failed refresh must leave both views unchanged.
  function commitCatalog(updates: Model[], removed: string[]) {
    replace.immediate(updates, removed);
    for (const m of updates) publish(m);
    for (const id of removed) retire(id);
  }

  function removeModels(providerId: string) {
    const ids = [...models.values()].filter(m => m.providerId === providerId).map(m => m.id);
    commitCatalog([], ids);
  }
  return {models, saveModel, removeModel, removeModels, commitCatalog};
}
