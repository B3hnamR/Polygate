// Sliding-window failure counter used for login attempts and invalid API keys.
// IPv6 clients are counted per /64 (one customer's allocation), so cycling through addresses in one network does not reset the count.
export function gateKey(ip: string) {
  const v4 = ip.match(/^(?:::ffff:)?(\d+\.\d+\.\d+\.\d+)$/i); if (v4) return v4[1];
  if (!ip.includes(':')) return ip;
  const [head, tail = ''] = ip.toLowerCase().split('%')[0].split('::'); const left = head ? head.split(':') : []; const right = tail ? tail.split(':') : [];
  const full = ip.includes('::') ? [...left, ...Array(Math.max(0, 8 - left.length - right.length)).fill('0'), ...right] : left;
  return full.slice(0, 4).map(x => x.replace(/^0+(?=.)/, '')).join(':') + '::/64';
}
export class FailureGate {
  private hits = new Map<string, number[]>();
  constructor(private max: number, private windowMs: number, private capacity = 5000) {}
  private recent(key: string) { const cutoff = Date.now() - this.windowMs; const list = (this.hits.get(key) || []).filter(t => t > cutoff); if (list.length) this.hits.set(key, list); else this.hits.delete(key); return list; }
  retryAfter(ip: string) { const list = this.recent(gateKey(ip)); return list.length >= this.max ? Math.max(1, Math.ceil((list[0] + this.windowMs - Date.now()) / 1000)) : 0; }
  // At capacity the least recently failing addresses are dropped. The map used to be cleared, which reset every lockout at once.
  fail(ip: string) {
    const key = gateKey(ip); const list = [...this.recent(key), Date.now()]; this.hits.delete(key); this.hits.set(key, list);
    for (const old of this.hits.keys()) { if (this.hits.size <= this.capacity) break; this.hits.delete(old); }
  }
  clear(ip: string) { this.hits.delete(gateKey(ip)); }
  reset() { this.hits.clear(); }
  // Module-only test isolation: preserve both existing lockouts and nested timestamp arrays.
  __captureTestState() {
    const hits = structuredClone(this.hits);
    return () => { this.hits = structuredClone(hits); };
  }
}

export type GateBridge=(input:Buffer)=>number;
type Scope='login'|'key';

export class DesktopGate {
  constructor(private scope:Scope,private bridge:GateBridge,private clock:()=>number=Date.now){}
  private apply(op:'wait'|'fail'|'clear'|'reset',ip:string){
    const value=this.bridge(Buffer.from(JSON.stringify({scope:this.scope,op,ip,now:this.clock()})));
    if(!Number.isSafeInteger(value)||value<0||(op!=='wait'&&value!==0))
      throw Error('Authentication counter unavailable');
    return value;
  }
  retryAfter(ip:string){return this.apply('wait',ip);}
  fail(ip:string){this.apply('fail',ip);}
  clear(ip:string){this.apply('clear',ip);}
  reset(){this.apply('reset','');}
  __captureTestState():()=>void{
    throw Error('Native authentication counters require an isolated test process');
  }
}
