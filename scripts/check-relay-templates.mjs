// Execute the bundled serverless JavaScript with isolated transport and timer fixtures.
import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import { EventEmitter } from 'node:events'
import { readFileSync } from 'node:fs'
import { Readable } from 'node:stream'
import { runInNewContext } from 'node:vm'
import { gzipSync, gunzipSync } from 'node:zlib'

const text = 'data: 🌊\n\n'
const zipped = gzipSync(text)
const fields = { 'content-type': 'text/event-stream', 'content-encoding': 'gzip' }
const headers = { 'x-relay-key': 'fixture', 'x-relay-target': 'https://example.test' }
const https = {
  request(_, accept) {
    const req = new EventEmitter()
    req.end = () => accept(Object.assign(Readable.from([zipped]), { statusCode: 200, headers: fields }))
    return req
  },
}
function fixture(file, bun = false) {
  const timers = []
  const script = readFileSync(new URL('../relays/' + file, import.meta.url), 'utf8')
  const ctx = {
    exports: {}, crypto, https, Readable, ReadableStream, URL, Request, Response,
    Headers, AbortSignal, Buffer, Bun: bun ? { version: 'fixture' } : undefined,
    process: { env: { POLYGATE_RELAY_TOKEN: 'fixture' }, versions: process.versions },
    setTimeout: (_, ms) => timers.push(ms),
    clearTimeout() {},
    require(id) {
      if (id === 'node:crypto') return crypto
      if (id === 'node:https') return https
      throw Error('Unexpected import ' + id)
    },
    fetch: async url => String(url).endsWith('/cdn-cgi/trace')
      ? new Response('ip=192.0.2.1')
      : new Response(text, { headers: fields }),
  }
  runInNewContext(script.replace(/^import .*$/gm, '').replace('export default {', 'exports = {'), ctx, { filename: file })
  return { relay: ctx.exports, timers }
}

const netlify = fixture('netlify-relay.js').relay
const result = await netlify.handler({ httpMethod: 'GET', headers })
assert.equal(result.isBase64Encoded, true)
assert.equal(result.headers['content-encoding'], 'gzip')
const bytes = Buffer.from(result.body, 'base64')
assert.deepEqual(bytes, zipped)
assert.equal(gunzipSync(bytes).toString(), text)

for (const bun of [false, true]) {
  const { relay, timers } = fixture('vercel-bun/api/relay.js', bun)
  const send = extra => relay.fetch(new Request('https://relay.example', { headers: { ...headers, ...extra } }))
  const res = await send({})
  assert.equal(res.status, 200)
  const body = Buffer.from(await res.arrayBuffer())
  assert.equal(res.headers.get('content-encoding'), bun ? null : 'gzip')
  assert.deepEqual(body, bun ? Buffer.from(text) : zipped)
  const control = async id => (await send({ 'x-relay-control': 'recycle', 'x-relay-expected-instance': id })).json()
  const wrong = await control('different-instance')
  assert.equal(wrong.control, 'ping')
  assert.equal(timers.length, 0)
  assert.equal((await control(wrong.instance)).control, 'recycle')
  assert.ok(timers.length > 0)
}
console.log('Relay template gzip, decoded bodies and instance matching verified offline.')
