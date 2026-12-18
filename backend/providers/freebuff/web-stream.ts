
/** SSE block encoder converting Freebuff `/api/chat/stream` events into OpenAI chunks. */
export class WebStreamEncoder {
  private toolIndex = new Map<string, number>();
  private nextToolIndex = 0;
  hasToolCalls = false;
  lastThreadId: string | null = null;
  upstreamError: string | null = null;

  private toolSlot(rawId?: string | null): { index: number; id: string } {
    const key = rawId && rawId.length > 0 ? rawId : `anon_${this.nextToolIndex}`;
    let index = this.toolIndex.get(key);
    if (index === undefined) {
      index = this.nextToolIndex++;
      this.toolIndex.set(key, index);
    }
    return { index, id: `call_${key}` };
  }

  finishChunk(): string {
    const reason = this.hasToolCalls ? 'tool_calls' : 'stop';
    return `data: ${JSON.stringify({
      object: 'chat.completion.chunk',
      choices: [{ index: 0, delta: {}, finish_reason: reason }],
    })}\n\n`;
  }

  encodeBlock(block: string): { output: string; done: boolean } {
    const textParts: string[] = [];
    const reasoningParts: string[] = [];
    const toolParts: Array<Record<string, unknown>> = [];
    let done = false;

    for (const rawLine of block.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line.startsWith('data:')) continue;
      const jsonStr = line.slice(5).trim();
      if (!jsonStr || jsonStr === '[DONE]') continue;
      let ev: any;
      try {
        ev = JSON.parse(jsonStr);
      } catch {
        continue;
      }
      if (!this.upstreamError && ev && ev.error !== undefined && ev.error !== null) {
        this.upstreamError = typeof ev.error === 'string' ? ev.error : JSON.stringify(ev.error);
        const errOut = `data: ${JSON.stringify({
          error: { message: this.upstreamError, type: 'upstream_error' },
        })}\n\n`;
        return { output: errOut, done: true };
      }
      const type = String(ev?.type || '');
      if (type === 'delta' && typeof ev.text === 'string') {
        textParts.push(ev.text);
      } else if (type === 'agent_delta' && typeof ev.text === 'string') {
        textParts.push(ev.text);
      } else if (type === 'reasoning_delta' && typeof ev.text === 'string') {
        reasoningParts.push(ev.text);
      } else if (type === 'agent_tool' && typeof ev.toolName === 'string' && ev.toolName) {
        const { index, id } = this.toolSlot(typeof ev.toolCallId === 'string' ? ev.toolCallId : null);
        this.hasToolCalls = true;
        toolParts.push({
          index,
          id,
          type: 'function',
          function: { name: ev.toolName, arguments: '{}' },
        });
      } else if (type === 'meta' || type === 'title') {
        const tid = ev.threadId ?? ev.thread_id;
        if (typeof tid === 'string' && tid) this.lastThreadId = tid;
      } else if (type === 'done') {
        done = true;
      }
    }

    let out = '';
    for (const r of reasoningParts) {
      out += `data: ${JSON.stringify({
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: { reasoning_content: r }, finish_reason: null }],
      })}\n\n`;
    }
    for (const t of textParts) {
      out += `data: ${JSON.stringify({
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: { content: t }, finish_reason: null }],
      })}\n\n`;
    }
    for (const tc of toolParts) {
      out += `data: ${JSON.stringify({
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: { tool_calls: [tc] }, finish_reason: null }],
      })}\n\n`;
    }
    if (done) {
      out += this.finishChunk();
      out += 'data: [DONE]\n\n';
    }
    return { output: out, done };
  }
}

export function findDoubleNewline(buf: Buffer): number {
  const lf = buf.indexOf('\n\n');
  const crlf = buf.indexOf('\r\n\r\n');
  if (lf >= 0 && crlf >= 0) return Math.min(lf + 2, crlf + 4);
  if (lf >= 0) return lf + 2;
  if (crlf >= 0) return crlf + 4;
  return -1;
}
