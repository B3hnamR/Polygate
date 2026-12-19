import {createHash,randomUUID} from 'node:crypto';
import {lstatSync,mkdirSync,readFileSync,realpathSync} from 'node:fs';
import path from 'node:path';
import {enginePaths} from './agent-engine';
import {inspectTrust} from './agent-trust';
import {agentPolicy,writeFileAtomic} from './state';
import {isProjectSourcePolicy,validateProjectPreferencesPolicy} from './agent-policy';

export type ProjectTemplate={id:string;kind:'command'|'skill';name:string;text:string};
export type ProjectPreferences={instructions:string;templates:ProjectTemplate[];revision:string};
const digest=(s:string)=>createHash('sha256').update(s).digest('hex');
const fileFor=(folder:string,root=enginePaths().root)=>path.join(root,'projects',digest(realpathSync(folder).replace(/\\/g,'/').toLowerCase())+'.json');
export function projectPreferences(folder:string,root?:string):ProjectPreferences{
  try{const p=JSON.parse(readFileSync(fileFor(folder,root),'utf8'));return {...p,revision:digest(JSON.stringify([p.instructions,p.templates]))};}
  catch(e:any){if(e.code!=='ENOENT')throw new Error('Project preferences could not be read. Do not overwrite them until the file is repaired.');return {instructions:'',templates:[],revision:digest(JSON.stringify(['',[]]))};}
}
export function saveProjectPreferences(folder:string,input:any,root?:string){
  const current=projectPreferences(folder,root);
  const check=validateProjectPreferencesPolicy({revision:input?.revision,currentRevision:current.revision,instructions:input?.instructions,templates:input?.templates},agentPolicy);
  if(!check.ok)throw new Error(check.error);
  const templates:ProjectTemplate[]=check.templates.map(t=>({id:t.id??randomUUID(),kind:t.kind,name:t.name,text:t.text}));
  const file=fileFor(folder,root);mkdirSync(path.dirname(file),{recursive:true});writeFileAtomic(file,JSON.stringify({instructions:input.instructions,templates}));
  return projectPreferences(folder,root);
}
export function projectSources(folder:string){
  return inspectTrust(folder).files.filter(f=>isProjectSourcePolicy(f.path,f.bytes,agentPolicy)).map(f=>({path:f.path,hash:f.hash,bytes:f.bytes}));
}
export function readProjectSource(folder:string,relative:string,hash:string){
  const source=projectSources(folder).find(f=>f.path===relative&&f.hash===hash);if(!source)throw new Error('This source changed or is not in the reviewed project inventory. Refresh and review it again.');
  const full=path.resolve(folder,relative);
  // Recheck path components immediately before reading, not just during the earlier inventory.
  for(let current=full;;current=path.dirname(current)){
    if(lstatSync(current).isSymbolicLink())throw new Error('Linked project sources are not imported.');
    if(current===path.dirname(current))break;
  }
  const text=readFileSync(full,'utf8');if(Buffer.byteLength(text)>32000||digest(text)!==hash||text.includes('\0'))throw new Error('Project source changed or is not valid text. Refresh and review it again.');
  return {path:relative,text};
}
