import { strict as assert } from 'node:assert';
import {
  checkClientHelloBaselinePolicy,
  displayBridgeProxyHostPolicy,
  effectiveMaxTokensPolicy,
  parseBridgeProxyUrlPolicy,
  parseClientHelloPolicy,
} from '../backend/providers/opencode/bridge-policy';
import type { ProviderBridge } from '../backend/providers/native-transform';

function buildClientHello(ciphers: string[], extensions: string[]): Buffer {
  const bodyParts: Buffer[] = [
    Buffer.from([0x03, 0x03]),
    Buffer.alloc(32, 0xaa),
    Buffer.from([0]),
  ];
  const cs = Buffer.alloc(2 + ciphers.length * 2);
  cs.writeUInt16BE(ciphers.length * 2, 0);
  ciphers.forEach((c, i) => cs.writeUInt16BE(parseInt(c, 16), 2 + i * 2));
  bodyParts.push(cs, Buffer.from([1, 0]));
  const ext = Buffer.alloc(2 + extensions.length * 4);
  ext.writeUInt16BE(extensions.length * 4, 0);
  extensions.forEach((e, i) => {
    ext.writeUInt16BE(parseInt(e, 16), 2 + i * 4);
    ext.writeUInt16BE(0, 4 + i * 4);
  });
  bodyParts.push(ext);
  const body = Buffer.concat(bodyParts);
  const hs = Buffer.concat([
    Buffer.from([0x01, (body.length >> 16) & 0xff, (body.length >> 8) & 0xff, body.length & 0xff]),
    body,
  ]);
  const hdr = Buffer.alloc(5);
  hdr[0] = 0x16;
  hdr.writeUInt16BE(0x0301, 1);
  hdr.writeUInt16BE(hs.length, 3);
  return Buffer.concat([hdr, hs]);
}

export function verifyOpencodeBridgePolicy(bridge: ProviderBridge) {
  let count = 0;
  const baseline = require('../vendor/bridge/transport-baseline.json');
  const goodHello = buildClientHello(baseline.ciphers, baseline.extensions);
  const driftedHello = buildClientHello(baseline.ciphers.slice(0, 5), baseline.extensions);
  const badRecord = Buffer.from([0x15, 0x03, 0x01, 0x00, 0x02]);

  for (const buf of [goodHello, driftedHello, badRecord]) {
    assert.deepEqual(parseClientHelloPolicy(buf, bridge), parseClientHelloPolicy(buf));
    assert.deepEqual(
      checkClientHelloBaselinePolicy(buf, bridge),
      checkClientHelloBaselinePolicy(buf),
    );
    count += 2;
  }

  for (const [req, reasoning, effort, maxOut] of [
    [100, true, undefined, 16384],
    [100, false, undefined, 16384],
    [100, false, 'high', 4000],
    [null, false, 'none', undefined],
    ['2048', true, undefined, 65536],
    [-5, false, undefined, 32768],
  ] as const) {
    assert.equal(
      effectiveMaxTokensPolicy(req, reasoning, effort, maxOut, bridge),
      effectiveMaxTokensPolicy(req, reasoning, effort, maxOut),
    );
    count++;
  }

  for (const raw of [
    '',
    'http://127.0.0.1:8080',
    'http://u:p@127.0.0.1:8080',
    'https://proxy.example.com:8443/',
    'http://127.0.0.1:8080/path',
    'socks5://127.0.0.1:1080',
    'not-a-url',
  ]) {
    assert.deepEqual(parseBridgeProxyUrlPolicy(raw, bridge), parseBridgeProxyUrlPolicy(raw));
    assert.equal(displayBridgeProxyHostPolicy(raw, bridge), displayBridgeProxyHostPolicy(raw));
    count += 2;
  }

  return count;
}
