import { GatewayError } from './queue';

// The gateway still owns request lifetimes. Rust alone decides who gets a slot.
export class NativeQueue {
  active = 0;
  private sequence = 0;
  private pending = new Map<number, (decision: string) => void>();
  get waiting() { return { length: this.pending.size }; }

  constructor(public max: number, public capacity: number, private secret: string) {
    let buffer = '';
    process.stdin.on('data', chunk => {
      buffer += chunk.toString();
      let end: number;
      while ((end = buffer.indexOf('\n')) >= 0) {
        const [id, decision] = buffer.slice(0, end).split(' ');
        buffer = buffer.slice(end + 1);
        this.pending.get(Number(id))?.(decision);
      }
    });
  }

  private send(frame: object) {
    process.stdout.write('\nPGQ ' + this.secret + ' ' + JSON.stringify(frame) + '\n');
  }

  drain() { this.send({op:'configure', max: bound(this.max)}); }

  acquire(key: string, limit: number, signal: AbortSignal, wait = 0): Promise<() => void> {
    if (signal.aborted) return Promise.reject(new GatewayError('Request cancelled', 499));
    const id = ++this.sequence;
    const release = () => this.send({op:'release', id});
    return new Promise((resolve, reject) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const finish = () => {
        if (timer) clearTimeout(timer);
        signal.removeEventListener('abort', cancel);
        return this.pending.delete(id);
      };
      const abandon = (error: GatewayError) => {
        if (!finish()) return;
        // A grant can be in flight. Release also removes a still-waiting ticket.
        release();
        reject(error);
      };
      const cancel = () => abandon(new GatewayError('Request expired while queued', 408));
      this.pending.set(id, decision => {
        // Only queued requests have a queue deadline. Never time out an immediate grant.
        if (decision === 'waiting') {
          if (wait > 0) timer = setTimeout(() => abandon(new GatewayError(
            'The gateway is busy; the request waited too long in the queue.', 429, 'queue_timeout', 3
          )), wait);
          return;
        }
        if (!finish()) return;
        if (decision !== 'true') return reject(new GatewayError('Gateway queue is full. Retry shortly.', 429, 'queue_full', 3));
        this.active++;
        let done = false;
        resolve(() => {
          if (done) return;
          done = true;
          this.active--;
          release();
        });
      });
      signal.addEventListener('abort', cancel, {once:true});
      this.send({op:'acquire', id, key, limit:bound(limit), max:bound(this.max), capacity:bound(this.capacity)});
    });
  }
}

function bound(value: number) {
  return Math.min(Number.MAX_SAFE_INTEGER, Math.max(0, Math.ceil(value || 0)));
}
