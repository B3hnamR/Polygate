// Load first in a dedicated bun test process. Use the real loader and DLL, replacing only the
// three absent bindings in the isolated standalone state before providers loads.
import {test,expect,mock} from 'bun:test';
import {installOpenCodePolicies} from '../backend/providers/opencode/runtime';
import {resolve} from 'node:path';
import {desktopLibrary} from '../backend/native-library';
import type {ProviderBridge} from '../backend/providers/native-transform';

const library=process.env.PG_OPENCODE_TEST_DLL;
if(!library)throw Error('Set PG_OPENCODE_TEST_DLL to the compiled debug library.');
const state=await import('../backend/state');
const bindings=desktopLibrary(resolve(library));
const calls=new Set<string>();
const trace=(delegate:ProviderBridge):ProviderBridge=>(input,out)=>{
  const request = JSON.parse(input.toString());
  if (request.op === 'get_tool_name') {
    expect(request.tool?.function?.parameters).toBeUndefined();
    expect(request.tool?.parameters).toBeUndefined();
  }
  calls.add(request.op);
  return delegate(input,out);
};
const patched={...state,
  opencodeBridgePolicy:trace(bindings.opencodeBridgePolicy),
  opencodeIdentityPolicy:trace(bindings.opencodeIdentityPolicy),
  opencodeServerPolicy:trace(bindings.opencodeServerPolicy),
};
mock.module('../backend/state',()=>patched);
await import('../backend/providers');

test('production provider entry installs all three DLL adapters before serving requests',()=>{
  const server=require('../vendor/bridge/server.js');
  const identity=server.identity;
  const proxy=require('../vendor/bridge/proxy.js');
  const budget=require('../vendor/bridge/token-budget.js');
  const versions=identity.parseVersions('<title>v2.6.3</title><title>١.٢.٣</title>');
  expect(versions).toEqual(['2.6.3']);
  expect(identity.sortVersions(['1.0.0','١.٢.٣'])).toEqual(['1.0.0']);
  expect(identity.compareVersions('2.1.1','2.1.0')).toBe(1);
  identity.selectVersion(versions);
  expect(identity.parseVersionFloor('2.6.3 or newer')).toBe('2.6.3');
  identity.parseCatalogData({opencode:{api:'https://opencode.ai/v1',models:{
    fixture:{cost:{input:'0x0',output:0},tool_call:true},
  }}});
  expect(identity.isIpAbuseRejection(403,'abusive traffic')).toBe(true);
  expect(proxy.parseProxyUrl('http://localhost:9000')).toEqual({ok:true,url:'http://localhost:9000'});
  expect(proxy.displayHost('http://user:fixture@localhost:9000')).toBe('localhost:9000');
  expect(budget.effectiveMaxTokens(1,'fixture',{})).toBe(512);
  expect(server.isFreeTierCliGateError(426,'','')).toBe(true);
  expect(server.isValidV2UserAgent('opencode/cli/2.6.3/win32')).toBe(true);
  server.prepareChatTools([{type:'function',function:{name:'fixture',parameters:{}}}]);
  server.prepareChatTools(server.CANONICAL_TOOLS_CHAT);
  for(const name of ['stable_stringify','without_platform','parse_versions','sort_versions','compare_versions','select_version',
      'parse_version_floor','is_trusted_catalog_base_url','is_valid_price','is_ip_abuse_rejection',
      'parse_proxy_url','display_proxy_host','effective_max_tokens','is_free_tier_cli_gate_error',
      'is_valid_v2_user_agent','get_tool_name','build_placeholder_note']){
    expect(calls.has(name),name).toBe(true);
  }
});

test('partial bindings and invalid native replies never silently fall back',()=>{
  const identity=require('../vendor/bridge/identity.js');
  expect(()=>installOpenCodePolicies({opencodeIdentityPolicy:bindings.opencodeIdentityPolicy})).toThrow('Incomplete');
  try {
    installOpenCodePolicies({...patched,opencodeIdentityPolicy:()=>0});
    expect(()=>identity.sortVersions(['1.0.0'])).toThrow('Invalid native');
  } finally {
    installOpenCodePolicies(patched);
  }
});
