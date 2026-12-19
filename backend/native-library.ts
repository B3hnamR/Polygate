import {isAbsolute} from 'node:path';

export function desktopLibrary(library:string){
  if(!isAbsolute(library))throw Error('Expected the desktop vault library beside PolyGate');
  const {dlopen}=require('bun:ffi') as typeof import('bun:ffi');
  const handle=dlopen(library,{
    pg_compatible_chat_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'u32'},
    pg_compatible_page_v1:{args:['buffer','buffer_length'],returns:'u64'},
    pg_vault_commit_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
  });
  return {
    commit:(path:Buffer,packet:Buffer)=>handle.symbols.pg_vault_commit_v1(path,path,packet,packet),
    encodeChat:(input:Buffer,output:Buffer)=>handle.symbols.pg_compatible_chat_v1(input,input,output,output),
    locatePage:(bytes:Buffer)=>handle.symbols.pg_compatible_page_v1(bytes,bytes),
  };
}
