import { existsSync, lstatSync, mkdirSync, renameSync } from 'node:fs';
import { join } from 'node:path';

import priorPaths from '../../shared/storage/provider-layout.json';
export type Integration = keyof typeof priorPaths;

export function dataPath(root: string, kind: Integration) {
  if (!/^[a-z0-9]+$/.test(kind) || !Object.hasOwn(priorPaths, kind)) throw Error('Unknown provider');
  return join(root, 'providers', kind, 'data');
}

function ensureChild(parent: string, name: string) {
  const child = join(parent, name);
  if (!existsSync(child)) mkdirSync(child, { mode: 0o700 });
  const info = lstatSync(child);
  if (info.isSymbolicLink() || !info.isDirectory()) throw Error('Invalid provider data directory');
  return child;
}

// The only migration source is this v2 profile. Never inspect a sibling installation.
export function prepareProviderData(root: string) {
  const moves:[string,string][]=[];
  const base = ensureChild(root, 'providers');
  for (const kind of Object.keys(priorPaths) as Integration[]) {
    if(!/^[a-z0-9]+$/.test(kind))throw Error('Invalid provider folder');
    const data = ensureChild(ensureChild(base, kind), 'data');
    for (const relative of priorPaths[kind]) {
      const nested=relative.startsWith('proxies/');
      const leaf=nested?relative.slice(8):relative;
      if(leaf==='.'||leaf==='..'||!/^[a-zA-Z0-9._-]+$/.test(leaf))throw Error('Invalid provider data path');
      if(nested){
        const parent=lstatSync(join(root,'proxies'),{throwIfNoEntry:false});
        if(!parent)continue;
        if(!parent.isDirectory()||parent.isSymbolicLink())throw Error('Invalid proxy folder');
      }
      const old=join(root,relative);
      const info=lstatSync(old,{throwIfNoEntry:false});
      if(!info)continue;
      if(info.isSymbolicLink()||(!info.isDirectory()&&!info.isFile()))throw Error('Refusing to relocate linked provider data');
      if(nested)ensureChild(data,'proxies');
      const target=join(data,relative);
      if(lstatSync(target,{throwIfNoEntry:false}))
        throw Error('Both old and new v2 data exist for '+kind+'. Neither copy was overwritten.');
      moves.push([old,target]);
    }
  }
  for(const [old,target] of moves){
    if(lstatSync(target,{throwIfNoEntry:false}))throw Error('Provider destination changed during migration');
    renameSync(old,target);
  }
}
