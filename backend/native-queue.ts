import { forget, listen, sendFrame } from './native-pipe';
import { GatewayError } from './queue';

// The gateway still owns request lifetimes. Rust alone decides who gets a slot.
export class NativeQueue {
  active = 0;
  private sequence = 0;
  private pending = new Set<number>();
  get waiting() { return { length: this.pending.size }; }

  constructor(public max: number, public capacity: number) {}

  private send(frame: object) { sendFrame('PGQ', frame); }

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
        forget(String(id));
        return this.pending.delete(id);
      };
      const abandon = (error: GatewayError) => {
        if (!finish()) return;
        // A grant can be in flight. Release also removes a still-waiting ticket.
        release();
        reject(error);
      };
      const cancel = () => abandon(new GatewayError('Request expired while queued', 408));
      this.pending.add(id);
      listen(String(id), decision => {
        // Only queued requests have a queue deadline. Never time out an immediate grant.
        if (decision === 'waiting') {
          if (wait > 0) timer = setTimeout(() => abandon(new GatewayError(
            'The gateway is busy; the request waited too long in the queue.', 429, 'queue_timeout', 3
          )), wait);
          return;
        }
        if (!finish()) return;
        if (decision === 'closed') return reject(new GatewayError('Admission unavailable', 503));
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
      if (!this.pending.has(id)) return;
      signal.addEventListener('abort', cancel, {once:true});
      this.send({op:'acquire', id, key, limit:bound(limit), max:bound(this.max), capacity:bound(this.capacity)});
    });
  }
}

function bound(value: number) {
  return Math.min(Number.MAX_SAFE_INTEGER, Math.max(0, Math.ceil(value || 0)));
}
