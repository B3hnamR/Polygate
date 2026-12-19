import {GatewayError} from '../queue';

export type CatalogBridge=(input:Buffer,out:Buffer)=>number;
type Request={kind:'workbuddy',region:string,rows:unknown[]}|{kind:'qwenwork',rows:unknown[]};

const errors:Record<string,string>={
  invalid_id:'WorkBuddy returned an invalid or duplicate model ID.',
  empty:'WorkBuddy returned no models. Check your account status and model access.',
  no_chat:'WorkBuddy did not list any chat models.',
  unsupported:'QwenWork returned no supported models. Check plan access.',
};
const invalid=()=>new GatewayError('Invalid native provider catalog.',502);

export function nativeCatalog(request:Request,bridge:CatalogBridge){
  const input=Buffer.from(JSON.stringify(request));
  let out=Buffer.alloc(Math.min(1024*1024,input.length*2+4096));
  let length=bridge(input,out);
  if(Number.isSafeInteger(length)&&-length>out.length&&-length<=64*1024*1024){
    out=Buffer.alloc(-length);
    length=bridge(input,out);
  }
  if(!Number.isSafeInteger(length)||length<1||length>out.length)throw invalid();
  let data;
  try{data=JSON.parse(out.toString('utf8',0,length));}catch{throw invalid();}
  if(typeof data?.error==='string'&&Object.hasOwn(errors,data.error))
    throw new GatewayError(errors[data.error],502);
  const rows=data?.models;
  if(!Array.isArray(rows)||!rows.length||rows.length>request.rows.length)throw invalid();
  const seen=new Set<string>();
  for(const row of rows){
    if(typeof row?.id!=='string'||!row.id||row.id.length>=200||/\s/.test(row.id)||seen.has(row.id)||
      typeof row.name!=='string'||!Number.isFinite(row.context_length)||!Number.isFinite(row.maxOutput)||
      typeof row.reasoning!=='boolean'||typeof row.tool_call!=='boolean')throw invalid();
    if(request.kind==='workbuddy'&&!row.id.startsWith(request.region+':'))throw invalid();
    if(request.kind==='qwenwork'&&(!Array.isArray(row.aliases)||
      !['anthropic/messages','openai/chat-completions'].includes(row.format)))throw invalid();
    seen.add(row.id);
  }
  return rows;
}
