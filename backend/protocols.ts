import type { IncomingMessage, ServerResponse } from 'node:http';
import * as adapters from '../vendor/protocols/adapters.mjs';
import { GatewayError } from './queue';
import { settings } from './state';
export type Protocol = 'chat' | 'responses' | 'anthropic';
adapters.config.agentTools=false;
export function toChat(body: any, protocol: Protocol) {
  if(!body||typeof body!=='object'||Array.isArray(body))throw new GatewayError('A JSON request object is required',400,'invalid_request_error');
  if(protocol==='responses' && body.previous_response_id) throw new GatewayError('Send the conversation in input; previous_response_id continuation is not supported by this gateway.',400,'unsupported_parameter');
  if(protocol==='anthropic' && (!Array.isArray(body?.messages) || !body.messages.length)) throw new GatewayError('A non-empty messages/input conversation is required',400,'invalid_request_error');
  if(protocol==='responses' && (body?.input==null || (typeof body.input==='string' && !body.input.trim()) || (Array.isArray(body.input) && !body.input.length))) throw new GatewayError('A non-empty messages/input conversation is required',400,'invalid_request_error');
  const b = protocol==='anthropic' ? adapters.anthropicToChatBody(body,body.model) : protocol==='responses' ? adapters.responsesInputToChatBody(body) : {...body};
  if(!b || !Array.isArray(b.messages) || !b.messages.length || (protocol!=='chat' && !b.messages.some((m: any) => m?.role !== 'system'))) throw new GatewayError('A non-empty messages/input conversation is required',400,'invalid_request_error');
  if(typeof b.model!=='string'||!b.model.trim()) throw new GatewayError('model is required; use auto or a model from /v1/models',400,'invalid_request_error');
  b.stream=true; b.stream_options={include_usage:true}; return b;
}
export function fromChat(chat: any, protocol: Protocol, model: string) { return protocol==='anthropic' ? adapters.chatToAnthropic(chat,model,model) : protocol==='responses' ? adapters.chatToResponses(chat,model,model) : {...chat,model}; }
// Passes bytes through untouched while reporting each SSE `data:` payload. Handles CRLF framing and an unterminated final event.
export function observeSse(onData: (raw: string) => void, onFirstChunk?: () => void, onEveryChunk?: () => void) {
  let scan = ''; let first = false; const decoder = new TextDecoder();
  const consume = (block: string) => { const lines=block.split('\n').filter(line=>line.startsWith('data:'));if(lines.length)onData(lines.map(line=>line.slice(5).replace(/^ /,'')).join('\n')); };
  return new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, controller) {
      controller.enqueue(chunk); if (!first) { first = true; onFirstChunk?.(); } onEveryChunk?.();
      scan = (scan + decoder.decode(chunk, { stream: true })).replace(/\r\n/g, '\n');
      let i; while ((i = scan.indexOf('\n\n')) >= 0) { consume(scan.slice(0, i)); scan = scan.slice(i + 2); }
    },
    flush() { scan += decoder.decode(); if (scan.trim()) consume(scan); }
  });
}
// Providers may end SSE lines with CRLF (events then end in \r\n\r\n) or a lone CR. The adapters split events on "\n\n", so the body is turned into LF
// framing before they see it. A CR at the end of a chunk waits for the next one, so a CRLF split between two chunks is still one line end.
function lfFraming() {
  let heldCr = false;
  return new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, controller) {
      const out = new Uint8Array(chunk.length + 1); let n = 0;
      for (const b of chunk) {
        if (heldCr) { heldCr = false; out[n++] = 10; if (b === 10) continue; }
        if (b === 13) { heldCr = true; continue; }
        out[n++] = b;
      }
      if (n) controller.enqueue(out.subarray(0, n));
    },
    flush(controller) { if (heldCr) controller.enqueue(new Uint8Array([10])); }
  });
}
export function lfBody(response: Response): Response {
  if (!response.body || !/text\/event-stream/i.test(response.headers.get('content-type') || '')) return response;
  return new Response(response.body.pipeThrough(lfFraming()), { status: response.status, statusText: response.statusText, headers: response.headers });
}
export async function collect(response: Response) { return await adapters.collectChatCompletion(lfBody(response)); }
// `choices` is how many answers were asked for (n); a stream that ends without [DONE] is complete only when that many have finished.
export type RelayOptions = { onBackpressure?: (waiting: boolean) => void; timeoutMs?: number };
export async function stream(req: IncomingMessage, res: ServerResponse, raw: Response, protocol: Protocol, model: string, choices = 1, options: RelayOptions = {}) {
  options = { timeoutMs: Math.max(1000, Number(settings.timeoutMs) || 120000), ...options };
  const response = lfBody(raw);
  if(protocol==='anthropic') return await adapters.relayAnthropicStream(req,res,adapters.sseChunks(response),model,model,false,null,null,options);
  if(protocol==='responses') return await adapters.relayChatAsResponsesStream(req,res,response,model,false,null,null,options);
  return await adapters.relayStream(req,res,response,model,false,null,null,choices,options);
}
