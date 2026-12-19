import {needsOf,type Needs} from './plan';
import { type ServerResponse } from 'node:http';
import * as adapters from '../vendor/protocols/adapters.mjs';
import { toChat, type Protocol } from './protocols';
import { GatewayError } from './queue';

import {cancelled,unavailable,hasParent,parentRequest} from './native-parent';
export {configureInput,clearInput} from './native-parent';

function reference(body:any,protocol:Protocol){
  const chat=toChat(body,protocol);
  return {chat,needs:needsOf(chat)};
}

// Runs only after client authentication and readJson's original byte limit.
// This connection uses no caller headers, proxy configuration or redirects.
export async function normalizeInput(body:any, protocol:Protocol, res:ServerResponse) {
  if (!hasParent()) return reference(body,protocol);
  const bytes=Buffer.from(JSON.stringify(body));
  if (bytes.length>8*1024*1024) return reference(body,protocol);
  if (res.destroyed) throw cancelled();
  const signal=new AbortController();
  const closed=()=>signal.abort();
  res.once('close',closed);
  try {
    const reply=await parentRequest(`/_v2/normalize/${protocol}`,bytes,signal.signal);
    if (signal.signal.aborted) throw cancelled();
    if (reply.status===204) return reference(body,protocol);
    if (reply.status===400) {
      const error=reply.data;
      if (typeof error?.message!=='string' || !['unsupported_parameter','invalid_request_error'].includes(error.type)) throw unavailable();
      throw new GatewayError(error.message,400,error.type);
    }
    const chat=reply.data?.chat;
    const needs:Needs=reply.data?.needs;
    if (typeof needs?.images!=='boolean'||typeof needs.tools!=='boolean'
      ||!Number.isSafeInteger(needs.tokens)||needs.tokens<0) throw unavailable();
    if (!Array.isArray(chat?.messages) || !chat.messages.length || typeof chat.model!=='string'
      || chat.model!==body.model || chat.stream!==true || chat.stream_options?.include_usage!==true) throw unavailable();
    if (protocol==='anthropic') {
      const prefix=adapters.anthropicToChatMessages(undefined,[])[0]?.content;
      if (prefix) {
        const first=chat.messages[0];
        if (first.role==='system') first.content=prefix+'\n\n'+first.content;
        else chat.messages.unshift({role:'system',content:prefix});
        return {chat,needs:needsOf(chat)};
      }
    }
    return {chat,needs};
  } finally {res.off('close',closed);}
}
