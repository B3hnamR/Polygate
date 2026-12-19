import {randomUUID} from 'node:crypto';
import {referenceFeed,streamFailure} from './messages-reference';
import {transform,type ProviderBridge} from './native-transform';

function nativeFeed(bridge:ProviderBridge,model:string,id:string,created:number,includeUsage:boolean,label:string){
  let state:any={id};
  const invalid=()=>new Error(label+' returned an invalid native stream frame.');
  return (event:any,out:(chunk:any)=>void)=>{
    const data=transform({state,model,created,includeUsage,event},bridge,invalid);
    if(data?.error){
      const {message,code,retryable}=data.error;
      if(typeof message!=='string'||typeof code!=='string'||typeof retryable!=='boolean')throw invalid();
      throw Object.assign(new Error(label+': '+message+' (code '+code+')'),{retryable});
    }
    const chunk=data?.chunk;
    if(typeof data?.state?.id!=='string'||(chunk!==null&&
      (chunk?.id!==data.state.id||chunk?.model!==model||chunk?.created!==created||
       chunk?.object!=='chat.completion.chunk'||!Array.isArray(chunk?.choices))))throw invalid();
    state=data.state;
    if(chunk)out(chunk);
  };
}

export const SSE_BOUNDARY = /\r\n\r\n|\n\n|\r\r|\r\n\n|\n\r\n/;
export const sseData = (block: string) => block.split(/\r\n|\r|\n/)
  .filter(line => line.startsWith('data:')).map(line => line.slice(5).replace(/^ /, '')).join('\n');

export function convertMessages(upstream: ReadableStream<Uint8Array>, model: string, onDone?: () => void, includeUsage = true, providerLabel = 'Z.ai',bridge?:ProviderBridge): ReadableStream<Uint8Array> {
  const enc = new TextEncoder(), dec = new TextDecoder();
  let buf = '', stopped = false, settled = false;
  const finish = () => { if (!settled) { settled = true; onDone?.(); } };
  const prelude: any[] = [];
  let committed = false;
  const id = 'chatcmpl-' + randomUUID().replace(/-/g, '').slice(0, 24);
  const created = Math.floor(Date.now() / 1000);
  const frame = (o: any) => enc.encode(`data: ${JSON.stringify(o)}\n\n`);
  const feed=bridge?nativeFeed(bridge,model,id,created,includeUsage,providerLabel)
    :referenceFeed(model,id,created,includeUsage,providerLabel);
  const processBlock = (raw: string, ctrl: ReadableStreamDefaultController<Uint8Array>): boolean => {
    const data = sseData(raw);
    if (!data.trim() || data === '[DONE]') return false;
    let event: any;
    try { event = JSON.parse(data); } catch { throw new Error(`${providerLabel} returned malformed SSE data.`); }
    if (event?.type === 'error' || (!event?.type && event?.error)) {
      if(bridge)feed(event,()=>{});
      throw streamFailure(event,providerLabel);
    }
    if (!committed && ['message_start', 'ping'].includes(event?.type)) { prelude.push(event); return false; }
    let emitted = false;
    const out = (o: any) => { ctrl.enqueue(frame(o)); emitted = true; };
    if (!committed) { committed = true; for (const held of prelude) feed(held, out); prelude.length = 0; }
    feed(event, out);
    if(event?.type==='message_stop')stopped=true;
    return emitted;
  };
  const reader = upstream.getReader();
  return new ReadableStream<Uint8Array>({
    async pull(ctrl) {
      for (;;) {
        let next: Awaited<ReturnType<typeof reader.read>>;
        try { next = await reader.read(); }
        catch (error) { finish(); ctrl.error(Object.assign(error instanceof Error ? error : new Error(String(error)), { retryable: true })); return; }
        const { value, done } = next;
        if (done) {
          buf += dec.decode();
          if (buf.trim()) { try { processBlock(buf, ctrl); } catch (e) { finish(); ctrl.error(e); return; } buf = ''; }
          finish();
          if (!stopped) { ctrl.error(Object.assign(new Error(`${providerLabel}'s answer ended before it was complete.`), { retryable: true })); return; }
          ctrl.enqueue(enc.encode('data: [DONE]\n\n'));
          ctrl.close();
          return;
        }
        buf += dec.decode(value, { stream: true });
        let sent = false;
        let match: RegExpExecArray | null;
        while (!stopped && (match = SSE_BOUNDARY.exec(buf))) {
          const raw = buf.slice(0, match.index);
          buf = buf.slice(match.index + match[0].length);
          try { if (processBlock(raw, ctrl)) sent = true; }
          catch (e) { finish(); ctrl.error(e); reader.cancel().catch(() => {}); return; }
        }
        if (stopped) { finish(); void reader.cancel().catch(() => {}); ctrl.enqueue(enc.encode('data: [DONE]\n\n')); ctrl.close(); return; }
        if (sent) return;
      }
    },
    cancel(reason) { finish(); return reader.cancel(reason); },
  });
}
