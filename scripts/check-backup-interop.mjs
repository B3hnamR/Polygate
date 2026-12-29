// Read only the synthetic Rust test output, never a user backup.
import { createDecipheriv, scryptSync } from 'node:crypto'
import { strict as assert } from 'node:assert'
import { readFileSync } from 'node:fs'

const output = readFileSync(0, 'utf8')
const lines = output.split(/\r?\n/).filter(s=>s.startsWith('PG_SYNTHETIC_BACKUP='))
assert.equal(lines.length, 1, 'Expected exactly one synthetic envelope')
assert.match(output, /test result: ok\. 1 passed/)
const envelope = JSON.parse(lines[0].slice('PG_SYNTHETIC_BACKUP='.length))
const {kdf, iv, tag, data} = envelope
assert.equal(envelope.format, 'polygate-backup')
assert.equal(envelope.app, 'fixture')
assert.equal(kdf.name, 'scrypt')
assert.deepEqual([kdf.N, kdf.r, kdf.p], [32768, 8, 1])
const bytes = s=>Buffer.from(s, 'base64')
const key = scryptSync('synthetic-backup-passphrase', bytes(kdf.salt), 32,
  {N:kdf.N, r:kdf.r, p:kdf.p, maxmem:128*1024*1024})
const reader = createDecipheriv('aes-256-gcm', key, bytes(iv))
reader.setAuthTag(bytes(tag))
const plain = Buffer.concat([reader.update(bytes(data)),reader.final()])
assert.deepEqual(JSON.parse(plain), {providers:[{id:'p1'}],routes:[{id:'direct'}],keys:[]})
console.log('Node opened the synthetic Rust backup and verified its contents.')
