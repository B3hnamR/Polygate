import path from 'node:path';

type Copy=(request:Buffer,data:Buffer,out:Buffer)=>number;
const empty=Buffer.alloc(0);
const valid=(hash:string)=>/^[a-f0-9]{64}$/.test(hash);

export function saveNativeCopy(copy:Copy,root:string,bytes:Buffer){
  const out=Buffer.alloc(64);
  if(!path.isAbsolute(root)||copy(Buffer.from(JSON.stringify({action:'save',root})),bytes,out)!==64)
    throw Error('Could not save an Agent working copy.');
  const id=out.toString('utf8');
  if(!valid(id))throw Error('Invalid agent backup checksum.');
  return id;
}

export function readNativeCopy(copy:Copy,root:string,id:string){
  if(!path.isAbsolute(root)||!valid(id))throw Error('Invalid agent backup checksum.');
  const request=(action:string)=>Buffer.from(JSON.stringify({action,root,id}));
  const size=copy(request('size'),empty,empty);
  if(!Number.isSafeInteger(size)||size<0||size>0x7fffffff)throw Error('Agent backup unavailable.');
  const out=Buffer.alloc(size);
  if(copy(request('read'),empty,out)!==size)
    throw Error('The agent backup failed its checksum check. Nothing was undone.');
  return out;
}
