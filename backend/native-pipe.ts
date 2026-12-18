// Multiplex admission, token and authorization requests over one anonymous pipe. Use temporary fingerprints and policy metadata. Never send client credentials or prompts.
const secret = process.env.POLYGATE_V2_QUEUE;
export const nativeEnabled = Boolean(secret);
type Reply = (decision: string) => void;
const replies = new Map<string, Reply>();
let closed = false;

if (nativeEnabled) {
  let buffer = '';
  process.stdin.on('data', chunk => {
    buffer += chunk.toString();
    let end: number;
    while ((end = buffer.indexOf('\n')) >= 0) {
      const [id, decision] = buffer.slice(0, end).split(' ');
      buffer = buffer.slice(end + 1);
      replies.get(id)?.(decision);
    }
  });
  process.stdin.once('end', () => {
    closed = true;
    for (const reply of replies.values()) reply('closed');
    replies.clear();
  });
}

export function listen(id: string, reply: Reply) {
  if (closed) { reply('closed'); return; }
  replies.set(id, reply);
}

export function forget(id: string) { replies.delete(id); }

export function sendFrame(channel: 'PGQ' | 'PGT' | 'PGA' | 'PGI' | 'PGR' | 'PGL' | 'PGX' | 'PGD' | 'PGH' | 'PGM', frame: object) {
  if (closed) return;
  process.stdout.write('\n' + channel + ' ' + secret + ' ' + JSON.stringify(frame) + '\n');
}
