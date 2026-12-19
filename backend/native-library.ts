import {isAbsolute} from 'node:path';

export function desktopLibrary(library:string){
  if(!isAbsolute(library))throw Error('Expected the desktop vault library beside PolyGate');
  const {dlopen}=require('bun:ffi') as typeof import('bun:ffi');
  const handle=dlopen(library,{
    pg_dashboard_gate_v1:{args:['buffer','buffer_length'],returns:'i32'},
    pg_dashboard_session_v1:{args:['buffer','buffer_length','buffer','buffer_length','buffer','buffer_length'],returns:'u32'},
    pg_provider_schedule_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_agent_undo_v1:{args:['u32','buffer','buffer_length','buffer','buffer_length','buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_workbuddy_balance_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_agent_prune_v1:{args:['buffer','buffer_length'],returns:'i32'},
    pg_agent_copy_v1:{args:['buffer','buffer_length','buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_agent_restore_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_agent_diff_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_mcp_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_freebuff_policy_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_deepai_reply_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_messages_frame_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_provider_payload_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_provider_catalog_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
    pg_model_order_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'u32'},
    pg_network_eligible_v1:{args:['buffer','buffer_length'],returns:'i32'},
    pg_network_route_v1:{args:['buffer','buffer_length'],returns:'i32'},
    pg_compatible_error_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'u32'},
    pg_compatible_refusal_v1:{args:['buffer','buffer_length'],returns:'i32'},
    pg_compatible_limit_v1:{args:['f64','f64','i32'],returns:'f64'},
    pg_compatible_chat_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'u32'},
    pg_compatible_page_v1:{args:['buffer','buffer_length'],returns:'u64'},
    pg_vault_commit_v1:{args:['buffer','buffer_length','buffer','buffer_length'],returns:'i32'},
  });
  return {
    gate:(input:Buffer)=>handle.symbols.pg_dashboard_gate_v1(input,input),
    session:(key:Buffer,input:Buffer,out:Buffer)=>handle.symbols.pg_dashboard_session_v1(key,key,input,input,out,out),
    commit:(path:Buffer,packet:Buffer)=>handle.symbols.pg_vault_commit_v1(path,path,packet,packet),
    schedule:(input:Buffer,out:Buffer)=>handle.symbols.pg_provider_schedule_v1(input,input,out,out),
    undo:(present:number,a:Buffer,b:Buffer,c:Buffer,out:Buffer)=>
      handle.symbols.pg_agent_undo_v1(present,a,a,b,b,c,c,out,out),
    buddyBalance:(input:Buffer,out:Buffer)=>handle.symbols.pg_workbuddy_balance_v1(input,input,out,out),
    agentPrune:(input:Buffer)=>handle.symbols.pg_agent_prune_v1(input,input),
    agentCopy:(input:Buffer,data:Buffer,out:Buffer)=>handle.symbols.pg_agent_copy_v1(input,input,data,data,out,out),
    agentRestore:(input:Buffer,data:Buffer)=>handle.symbols.pg_agent_restore_v1(input,input,data,data),
    agentDiff:(input:Buffer,out:Buffer)=>handle.symbols.pg_agent_diff_v1(input,input,out,out),
    mcpBridge:(input:Buffer,out:Buffer)=>handle.symbols.pg_mcp_v1(input,input,out,out),
    freebuffPolicy:(input:Buffer,out:Buffer)=>handle.symbols.pg_freebuff_policy_v1(input,input,out,out),
    deepaiReply:(input:Buffer,out:Buffer)=>handle.symbols.pg_deepai_reply_v1(input,input,out,out),
    frame:(input:Buffer,out:Buffer)=>handle.symbols.pg_messages_frame_v1(input,input,out,out),
    payload:(input:Buffer,out:Buffer)=>handle.symbols.pg_provider_payload_v1(input,input,out,out),
    catalog:(input:Buffer,out:Buffer)=>handle.symbols.pg_provider_catalog_v1(input,input,out,out),
    order:(input:Buffer,out:Buffer)=>handle.symbols.pg_model_order_v1(input,input,out,out),
    eligible:(bytes:Buffer)=>handle.symbols.pg_network_eligible_v1(bytes,bytes),
    pickRoute:(bytes:Buffer)=>handle.symbols.pg_network_route_v1(bytes,bytes),
    inspectError:(input:Buffer,output:Buffer)=>handle.symbols.pg_compatible_error_v1(input,input,output,output),
    classifyRefusal:(message:Buffer)=>handle.symbols.pg_compatible_refusal_v1(message,message),
    chatLimit:(requested:number,ceiling:number,retry:number)=>handle.symbols.pg_compatible_limit_v1(requested,ceiling,retry),
    encodeChat:(input:Buffer,output:Buffer)=>handle.symbols.pg_compatible_chat_v1(input,input,output,output),
    locatePage:(bytes:Buffer)=>handle.symbols.pg_compatible_page_v1(bytes,bytes),
  };
}
