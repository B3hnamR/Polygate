import type {ProviderBridge} from '../native-transform';
import * as identity from './identity-policy';
import * as server from './server-policy';
import * as bridge from './bridge-policy';

type Bindings = {
  opencodeIdentityPolicy?: ProviderBridge;
  opencodeServerPolicy?: ProviderBridge;
  opencodeBridgePolicy?: ProviderBridge;
};

// The vendored CommonJS modules read this object before their warm-cache imports.
// Standalone Bun and synthetic worker fixtures have no DLL.
export function installOpenCodePolicies(bindings: Bindings) {
  const {opencodeIdentityPolicy:i, opencodeServerPolicy:s, opencodeBridgePolicy:b} = bindings;
  if (!i && !s && !b) return;
  if (!i || !s || !b) throw Error('Incomplete OpenCode desktop policy bindings');
  const runtime = require('../../../vendor/bridge/native-policy.js');
  runtime.current = Object.freeze({
    stringify: (value:unknown) => identity.stableStringifyPolicy(value,i),
    sort: (list:unknown[]) => identity.sortVersionsPolicy(list,i),
    parse: (text:string) => identity.parseVersionsPolicy(text,i),
    select: (versions:string[],major?:string) => identity.selectVersionPolicy(versions,major,i),
    compare: (a:string,bv:string) => identity.compareVersionsPolicy(a,bv,i),
    floor: (message:string) => identity.parseVersionFloorPolicy(message,i),
    trusted: (url:string) => identity.isTrustedCatalogBaseUrlPolicy(url,i),
    price: (value:unknown) => identity.isValidPricePolicy(value,i),
    rejected: (status:number,msg:string) => identity.isIpAbuseRejectionPolicy(status,msg,i),

    gate: (status:number,type:string,msg:string) => server.isFreeTierCliGateErrorPolicy(status,type,msg,s),
    userAgent: (ua:string) => server.isValidV2UserAgentPolicy(ua,s),
    throttle: (status:number,msg:string,mode?:string) => server.resolveIpThrottleStatusPolicy(status,msg,mode,s),
    headers: (msg:string,ms:number,ok?:boolean,id?:string) => server.buildIpThrottleHeadersPolicy(msg,ms,ok,id,s),
    description: (text:string) => server.withoutPlatformPolicy(text,s),
    placeholders: (names:string[]) => server.buildPlaceholderNotePolicy(names,s),
    // Only names enter the adapter. Parameters and tool content stay with the caller.
    toolName: (tool: {name?:unknown, function?:{name?:unknown}} | null) =>
      server.getToolNamePolicy({
        name: typeof tool?.name === 'string' ? tool.name : undefined,
        function: typeof tool?.function?.name === 'string' ? {name:tool.function.name} : undefined,
      },s),

    budget: (requested:unknown,reasoning:boolean,limit?:number) =>
      bridge.effectiveMaxTokensPolicy(requested,reasoning,undefined,limit,b),
    proxy: (raw:string) => bridge.parseBridgeProxyUrlPolicy(raw,b),
    proxyHost: (url:string) => bridge.displayBridgeProxyHostPolicy(url,b),
    // Offline diagnostic only. This never changes the TLS client.
    hello: (bytes:Uint8Array) => {
      const result = bridge.parseClientHelloPolicy(bytes,b);
      if (!result.ok) throw Error(result.error);
      const {legacyVersion,ciphers,extensions} = result;
      return {legacyVersion,ciphers,extensions};
    },
  });
}
