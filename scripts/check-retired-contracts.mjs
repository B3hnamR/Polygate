// Run historical pure verifier functions against the fixture checked by Rust.
// Only the pinned revision is evaluated. Never load the retired service or DLL.
import {execFileSync} from 'node:child_process'
import {readFileSync} from 'node:fs'
import {gunzipSync} from 'node:zlib'
import {createRequire} from 'node:module'
import {posix} from 'node:path'
import {fileURLToPath} from 'node:url'
import assert from 'node:assert/strict'
import ts from 'typescript'

process.chdir(fileURLToPath(new URL('../', import.meta.url)))
const base='cf81e39016ca0e762a36c0be4136bafab7432616'
const git=args=>execFileSync('git',args,{maxBuffer:32e6}).toString()
const require=createRequire(import.meta.url)
const files=new Set(git(['ls-tree','-r','--name-only',base,'backend','scripts','shared','vendor/bridge']).trim().split('\n'))
const selected=[...files].filter(f=>/\.(?:json|ts|js)$/.test(f))
const data=execFileSync('git',['cat-file','--batch'],{input:selected.map(f=>base+':'+f+'\n').join(''),maxBuffer:32e6})
let offset=0
const sources=new Map(selected.map(f=>{
  const end=data.indexOf(10,offset)
  const size=Number(data.subarray(offset,end).toString().split(' ')[2])
  offset=end+size+2
  return [f,data.subarray(end+1,offset-1).toString()]
}))
const cache=new Map()
function load(spec,parent='scripts/root.ts'){
  if(spec==='node:fs')return {}
  if(spec==='node:net')return {isIP:require(spec).isIP}
  if (/^(node:)?(assert(\/strict)?|path|crypto|buffer|util|url|stream|string_decoder|os|zlib)$/.test(spec)) return require(spec)
  if(!spec.startsWith('.')) throw Error('Unsupported module '+spec+' in '+parent)
  const stem=posix.join(posix.dirname(parent),spec)
  const file=[stem,stem+'.ts',stem+'/index.ts'].find(f=>files.has(f))
  if(!file) throw Error(stem)
  if(cache.has(file)) return cache.get(file)
  const source=sources.get(file)
  if(!source)throw Error(file)
  if(file.endsWith('.json')) return JSON.parse(source)
  const js=ts.transpileModule(source,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2022,esModuleInterop:true}}).outputText
  const exports={}
  cache.set(file,exports)
  try {
    if(file.startsWith('vendor/bridge/')){
      const ast=ts.createSourceFile(file,source,ts.ScriptTarget.Latest,true)
      for(const node of ast.statements){
        if(ts.isFunctionDeclaration(node)&&['parseClientHello','parseProxyUrl','displayHost'].includes(node.name?.text))
          exports[node.name.text]=Function('nativePolicy','return ('+node.getText()+')')({current:null})
      }
      return exports
    }
    // Resolve only the pure helpers actually called by these historical tests.
    // Avoid loading storage, network and process dependencies at module import.
    const dependency = path => {
      if(path.startsWith('../../../shared/')) return load(path,file)
      return new Proxy({}, {
        get(_,key) {
          if(key==='__esModule') return true
          const dep=load(path,file)
          return key==='default' ? dep.default ?? dep : dep[key]
        }
      })
    }
    Function('exports','require','process','fetch','Bun','Date',js)(
      exports,dependency,{env:{},platform:'win32'},undefined,undefined,FixtureDate
    )
  } catch(e) { cache.delete(file); throw e }
  return exports
}
const source=git(['show',base+':scripts/check-vault-library.ts'])
const modules=new Map()
for(const [,names,path] of source.matchAll(/import\s*{([^}]+)}\s*from\s*'([^']+)'/g)){
  for(const name of names.split(',')) modules.set(name.trim(),path)
}
const rows=gunzipSync(readFileSync('native/fixtures/parity/contracts.jsonl.gz')).toString().trim().split('\n').map(l=>JSON.parse(l))
let index=0
class FixtureDate extends Date {
  static now(){
    if(rows[index]?.[0]==='mcpBridge'){
      const input=JSON.parse(Buffer.from(rows[index][1][0],'hex').toString())
      if(input.op==='session')return input.now
    }
    return Date.now()
  }
}
const slots=new Map()
const permutations=[]
let mismatch
function bridge(name){
  return (...args)=>{
    try {
      const [binding,input,result,capacity,output]=rows[index++]
      assert.equal(binding,name)
      const out=args.length>input.length ? args.pop():name==='mcpStream'&&args[0]===4?args[2]:null
      if(name==='mcpStream' && args[0]===4) args[2]=''
      let bytes=Buffer.from(output,'hex')
      if(name==='order'){
        // The former recorder saved count bytes. Each position needs four.
        const source=Array.from({length:Number(result)},(_,i)=>{
          const col=j=>args[0].readDoubleLE(i*32+j*8)
          return {id:i,cooldownUntil:col(0),priority:col(1),score:col(2),latency:col(3)}
        })
        const order=load('../backend/routing/model-order').orderModels(source,new Map(),0)
        const full=Buffer.alloc(capacity)
        order.forEach((r,i)=>full.writeUInt32LE(r.id,i*4))
        assert(full.subarray(0,bytes.length).equals(bytes))
        permutations.push(order.map(r=>r.id))
        bytes=full
      }
      if(name==='deepaiReply'){
        const {head}=JSON.parse(args[0].toString())
        const prior=JSON.parse(Buffer.from(input[0],'hex').toString()).head
        bytes=Buffer.from(bytes.toString().replaceAll(prior.id,head.id).replaceAll(String(prior.created),String(head.created)))
        assert.match(head.id,/^chatcmpl-[a-f0-9]{16}$/)
        assert(Number.isInteger(head.created))
        args[0]=Buffer.from(args[0].toString().replace(head.id,prior.id).replace('"created":'+head.created,'"created":'+prior.created))
      }
      if(name==='frame'){
        const req=JSON.parse(args[0].toString())
        const prior=JSON.parse(Buffer.from(input[0],'hex').toString())
        assert(Number.isInteger(req.created))
        if(/^chatcmpl-[a-f0-9]{24}$/.test(req.state.id)){
          assert.match(prior.state.id,/^chatcmpl-[a-f0-9]{24}$/)
          bytes=Buffer.from(bytes.toString().replaceAll(prior.state.id,req.state.id))
          req.state.id=prior.state.id
        }
        bytes=Buffer.from(bytes.toString().replaceAll(String(prior.created),String(req.created)))
        req.created=prior.created
        args[0]=Buffer.from(JSON.stringify(req))
      }
      if(name==='freebuffPolicy'){
        const req=JSON.parse(args[0].toString())
        if(req.op==='catalog' && req.slot){
          const {slot}=JSON.parse(Buffer.from(input[0],'hex').toString())
          if(!slots.has(req.slot)){
            assert.match(req.slot,/^[a-f0-9-]{36}$/)
            assert(![...slots.values()].includes(slot))
            slots.set(req.slot,slot)
          }
          args[0]=Buffer.from(args[0].toString().replace(req.slot,slots.get(req.slot)))
        }
      }
      assert.deepEqual(args.map(a=>ArrayBuffer.isView(a)?Buffer.from(a).toString('hex'):String(a)),input,'input row '+index)
      assert.equal(out?.length??0,capacity,'capacity row '+index)
      if(out) out.set(bytes)
      return name==='locatePage'?BigInt(result):Number(result)
    } catch (error) { mismatch ??= error; throw error }
  }
}
const checks=[]
for(const [,name,params] of source.matchAll(/^(?:await )?(verify\w+)\((bindings\.[^)]+)\)/gm)){
  const fn=load(modules.get(name))[name]
  const first=index
  const count=await fn(...params.split(',').map(p=>bridge(p.trim().split('.')[1])))
  if(mismatch)throw mismatch
  assert(index>first,name)
  checks.push([name,modules.get(name),first+1,index,count])
}
assert.equal(index,rows.length)
assert.deepEqual(permutations,JSON.parse(readFileSync('native/fixtures/parity/model-order.json','utf8')))
const manifest='native/fixtures/parity/verifiers.json'
assert.deepEqual(JSON.parse(JSON.stringify(checks)),JSON.parse(readFileSync(manifest,'utf8')))
console.log(checks.length,'contracts verified against',index,'rows')
