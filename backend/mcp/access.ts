import {createHash} from 'node:crypto';
import type {ApiKey,McpServer} from '../types';
import {settings,mcpBridge} from '../state';
import {mcpConfig,signature,AccessChanged} from './connections';
import type {McpTool} from './types';
import {accessDecision,visibleTools} from './access-policy';

// Agent sharing is opt-in for exact server configurations and tool definitions. New/changed tools never inherit consent.
export const agentFingerprint = (server: McpServer | undefined, tool: McpTool) => createHash('sha256').update(JSON.stringify([server ? signature(server) : 'polygate-builtin', tool])).digest('hex');
export type AdmittedKey = { key: ApiKey; id: string; fingerprint: string };
const keyFingerprint = (key: ApiKey) => createHash('sha256').update(key.value).digest('hex');
export const admitKey = (key: ApiKey | undefined): AdmittedKey | undefined => key ? { key, id: key.id, fingerprint: keyFingerprint(key) } : undefined;

const messages={
  required:'A client API key is required',
  changed:'The client API key changed or was removed',
  inactive:'The client API key is disabled, expired or has exhausted its budget',
  off:'The MCP hub is switched off',
};

// Revalidation reads the live key but never charges admission a second time.
export function checkAccess(key:ApiKey|undefined,admitted:AdmittedKey|undefined,via:'client'|'dashboard'){
  const current=admitted?settings.keys.find(k=>k.id===admitted.id):undefined;
  const decision=accessDecision({
    dashboard:via==='dashboard',admitted:!!admitted,presented:!!key,
    unchanged:!!current&&current===admitted?.key&&current===key&&keyFingerprint(current)===admitted.fingerprint,
    enabled:!!current?.enabled,expires:current?.expiresAt||0,now:Date.now(),
    used:current?.used||0,budget:current?.budget||0,hub:!!mcpConfig().enabled,
  },mcpBridge);
  if(decision!=='allow')throw new AccessChanged(messages[decision]);
}

export function permittedTools(key:ApiKey|undefined,server:McpServer|undefined,defs:McpTool[]){
  const cfg=mcpConfig(),id=server?.id??'polygate';
  const indices=visibleTools({
    enabled:!!cfg.enabled&&!!(server?server.enabled:cfg.builtin),
    caller:key?.id??null,keys:(server?server.keys:cfg.builtinKeys)??[],
    disabled:server?.disabledTools??[],
    shared:key?.agent?(cfg.agentTools??[]).filter(s=>s.server===id).map(s=>[s.tool,s.fingerprint]):null,
    tools:defs.map(t=>[t.name,key?.agent?agentFingerprint(server,t):'']),
  },mcpBridge);
  return indices.map(i=>defs[i]);
}
