import { createHash, randomBytes } from 'node:crypto';
import { spawn, type ChildProcessByStdio } from 'node:child_process';
import type { Readable, Writable } from 'node:stream';
import path from 'node:path';
import { deepaiIdentity } from '../../state';
import { normalizeProofPolicy, validCallNoncePolicy } from './identity-policy';
import type { DeepaiProofMode } from '../../types';

const PROOF_TIMEOUT_MS = 5000;

export function isValidProofHelperPath(helperPath: string): boolean {
  const trimmed = helperPath.trim();
  if (!trimmed || trimmed.includes('\0')) return false;
  return path.isAbsolute(trimmed);
}

function normalizeProofValue(raw: string): string {
  return normalizeProofPolicy(raw, deepaiIdentity);
}

function sha256Hex(input: string | Buffer): string {
  return createHash('sha256').update(input).digest('hex');
}

type PendingLine = {
  resolve: (line: string | null) => void;
  timer: ReturnType<typeof setTimeout>;
};

class ProofWorker {
  readonly target: string;
  private child: ChildProcessByStdio<Writable, Readable, null> | null = null;
  private buffer = '';
  private closed = false;
  private pending: PendingLine | null = null;
  private queue: Promise<unknown> = Promise.resolve();

  constructor(target: string) {
    this.target = target;
  }

  private killChild() {
    const ch = this.child;
    this.child = null;
    this.buffer = '';
    if (this.pending) {
      clearTimeout(this.pending.timer);
      const p = this.pending;
      this.pending = null;
      p.resolve(null);
    }
    if (ch) {
      try { ch.stdin.end(); } catch { /* ignore */ }
      try { ch.kill(); } catch { /* ignore */ }
    }
  }

  private ensureChild(): ChildProcessByStdio<Writable, Readable, null> | null {
    if (this.closed) return null;
    if (this.child && this.child.exitCode === null && !this.child.killed) {
      return this.child;
    }
    this.killChild();
    try {
      const ch = spawn(this.target, ['--attest'], {
        stdio: ['pipe', 'pipe', 'ignore'],
        windowsHide: true,
      });
      this.child = ch;
      this.buffer = '';
      ch.stdout.setEncoding('utf8');
      ch.stdout.on('data', (chunk: string) => {
        this.buffer += chunk;
        const nl = this.buffer.indexOf('\n');
        if (nl >= 0 && this.pending) {
          const line = this.buffer.slice(0, nl);
          this.buffer = this.buffer.slice(nl + 1);
          const p = this.pending;
          this.pending = null;
          clearTimeout(p.timer);
          p.resolve(line);
        }
      });
      ch.on('exit', () => {
        if (this.child === ch) {
          const leftover = this.buffer.trim();
          this.buffer = '';
          this.child = null;
          if (this.pending) {
            const p = this.pending;
            this.pending = null;
            clearTimeout(p.timer);
            p.resolve(leftover || null);
          }
        }
      });
      ch.on('error', () => {
        if (this.child === ch) this.killChild();
      });
      ch.stdin.on('error', () => {
        if (this.child === ch) this.killChild();
      });
      return ch;
    } catch {
      return null;
    }
  }

  private async exchangeOnce(line: string, timeoutMs: number): Promise<{ value: string; retry: boolean }> {
    const reused = this.child !== null && this.child.exitCode === null && !this.child.killed;
    const ch = this.ensureChild();
    if (!ch) return { value: '', retry: false };

    const rawLine = await new Promise<string | null>(resolve => {
      const timer = setTimeout(() => {
        if (this.pending?.resolve === resolve) {
          this.pending = null;
        }
        this.killChild();
        resolve(null);
      }, timeoutMs);
      timer.unref?.();
      this.pending = { resolve, timer };

      try {
        const ok = ch.stdin.write(line);
        if (!ok) {
          ch.stdin.once('error', () => {
            if (this.pending?.resolve === resolve) {
              clearTimeout(timer);
              this.pending = null;
              this.killChild();
              resolve(null);
            }
          });
        }
      } catch {
        clearTimeout(timer);
        if (this.pending?.resolve === resolve) this.pending = null;
        this.killChild();
        resolve(null);
      }
    });

    if (rawLine === null) {
      return { value: '', retry: reused };
    }
    return { value: normalizeProofValue(rawLine), retry: false };
  }

  ask(payload: Record<string, unknown>, timeoutMs = PROOF_TIMEOUT_MS): Promise<string> {
    const raw = JSON.stringify(payload) + '\n';
    const next = this.queue.then(async () => {
      if (this.closed) return '';
      for (let attempt = 0; attempt < 2; attempt++) {
        const res = await this.exchangeOnce(raw, timeoutMs);
        if (!res.retry) return res.value;
      }
      return '';
    });
    this.queue = next.catch(() => '');
    return next;
  }

  close() {
    this.closed = true;
    this.killChild();
  }
}

const proofWorkers = new Map<string, ProofWorker>();

function getProofWorker(helperPath: string): ProofWorker | null {
  if (!isValidProofHelperPath(helperPath)) return null;
  const target = path.resolve(helperPath.trim());
  let w = proofWorkers.get(target);
  if (!w) {
    w = new ProofWorker(target);
    proofWorkers.set(target, w);
  }
  return w;
}

export function closeDeepaiProofHelpers() {
  for (const w of proofWorkers.values()) w.close();
  proofWorkers.clear();
}

async function signProof(
  mode: DeepaiProofMode | undefined,
  helperPath: string | undefined,
  input: Record<string, unknown>,
  timeoutMs = PROOF_TIMEOUT_MS,
): Promise<string> {
  if (mode === 'random') {
    return randomBytes(16).toString('hex');
  }
  if (mode === 'helper') {
    if (!helperPath) return '';
    const worker = getProofWorker(helperPath);
    if (!worker) return '';
    return worker.ask(input, timeoutMs);
  }
  return '';
}

export async function proofCheckIn(
  mode: DeepaiProofMode | undefined,
  helperPath: string | undefined,
  params: { nonce: string; apiKey: string; machineFP: string; instance: string; version: string },
  timeoutMs = PROOF_TIMEOUT_MS,
): Promise<string> {
  if (mode !== 'random' && mode !== 'helper') return '';
  return signProof(mode, helperPath, {
    n: params.nonce || '',
    a: sha256Hex(params.apiKey || ''),
    m: params.machineFP || '',
    i: params.instance || '',
    v: params.version || '',
  }, timeoutMs);
}

export async function proofCallTag(
  mode: DeepaiProofMode | undefined,
  helperPath: string | undefined,
  params: { nonce: string; body: Buffer | string },
  timeoutMs = PROOF_TIMEOUT_MS,
): Promise<string> {
  if (mode !== 'random' && mode !== 'helper') return '';
  if (!validCallNoncePolicy(params.nonce || '', deepaiIdentity)) return '';
  return signProof(mode, helperPath, {
    n: params.nonce,
    b: sha256Hex(params.body),
  }, timeoutMs);
}
