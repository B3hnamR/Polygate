import {openStream} from './stream';
import {spawn,spawnSync,type ChildProcess} from 'node:child_process';
import path from 'node:path';
import {StringDecoder} from 'node:string_decoder';
import {logEvent} from '../logbook';
import type {McpServer} from '../types';
import type {Channel} from './channels';
import type {Msg} from './types';
import {desktopHost,mcpStream} from '../state';
import {startProgram,stopProgram,publicEnvironment} from './program';
import {each} from './messages';

// A local program speaking MCP on its standard input and output. Its own error output goes to the log (a few lines a minute at most).
export class StdioChannel implements Channel {
  private lines?:ReturnType<typeof openStream<'stdio'>>;
  proc?: ChildProcess; protocolVersion?: string; onMessage?: (m: Msg) => void; onClose?: (why: string) => void; private buffer = ''; private outDecoder = new StringDecoder('utf8'); private errDecoder = new StringDecoder('utf8'); private errBuffer = ''; private noise = { at: 0, n: 0 };
  constructor(private s: McpServer) {}
  private standalone():ChildProcess {
    const win = process.platform === 'win32'; const args = this.s.args || [];
    // Polygate's own secrets (admin token, settings paths) are not passed on to the program.
    const env = { ...publicEnvironment(), ...(this.s.env || {}) } as Record<string, string>;
    // Spawn native Windows executables directly so cmd.exe never interprets quotes or %VAR%; use cmd quoting only for .cmd/.bat shims (npx, uvx).
    const resolved = win ? Bun.which(this.s.command!) : null;
    const directExe = win && !!resolved && /\.(exe|com)$/i.test(resolved);
    const quote = (a: string) => { const safe = a.replace(/%/g, '%%'); return /[\s"&|<>^%]/.test(safe) ? `"${safe.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, '$1$1')}"` : safe; };
    const proc = win && !directExe ? spawn([this.s.command!, ...args].map(quote).join(' '), [], { shell: true, cwd: this.s.cwd || undefined, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true })
      : spawn(directExe ? resolved! : this.s.command!, args, { cwd: this.s.cwd || undefined, env, stdio: ['pipe', 'pipe', 'pipe'], ...(win ? { windowsHide: true } : { detached: true }) });
    return proc;
  }
  async open(){
    const proc=desktopHost===undefined?this.standalone():startProgram(desktopHost,this.s);
    this.proc=proc;
    // Writing to a program that has just exited raises EPIPE on this stream; without a listener that would take the whole gateway down.
    proc.stdin!.on('error', e => this.onClose?.(`The program closed its input (${(e as NodeJS.ErrnoException).code || e.message})`));
    proc.stdout!.on('data', (chunk: Buffer) => {
      if(this.proc!==proc)return;
      if(mcpStream){
        try{
          this.lines??=openStream('stdio',mcpStream);
          for(const line of this.lines.feed(chunk)){
            try{each(JSON.parse(line),x=>this.onMessage?.(x));}catch{this.noisy(line);}
          }
        }catch{this.onClose?.('Unable to decode MCP server output');}
        return;
      }
      this.buffer += this.outDecoder.write(chunk); let i; // a multibyte character split between two chunks is held until its last byte arrives
      while ((i = this.buffer.indexOf('\n')) >= 0) {
        const line = this.buffer.slice(0, i).trim(); this.buffer = this.buffer.slice(i + 1); if (!line) continue;
        try { each(JSON.parse(line), x => this.onMessage?.(x)); } catch { this.noisy(line); }
      }
    });
    proc.stderr!.on('data', (chunk: Buffer) => { const lines = (this.errBuffer + this.errDecoder.write(chunk)).split(/\r?\n/); this.errBuffer = lines.pop() || ''; for (const line of lines) if (line.trim()) this.noisy(line.trim()); if (this.errBuffer.length > 8192) { this.noisy(this.errBuffer.trim()); this.errBuffer = ''; } });
    proc.on('exit', (code, signal) => this.onClose?.(`The program exited (${code ?? signal})`));
    await new Promise<void>((resolve, reject) => { proc.once('spawn', () => resolve()); proc.once('error', e => reject(new Error(`Could not start "${this.s.command}": ${e.message}`))); });
  }
  private noisy(line: string) { const now = Date.now(); if (now - this.noise.at > 60000) this.noise = { at: now, n: 0 }; if (++this.noise.n <= 20) logEvent('info', 'mcp', `${this.s.name}: ${line.slice(0, 500)}`, { server: this.s.name, stream: 'output' }); }
  async send(m: Msg) { if (!this.proc?.stdin?.writable) throw new Error('The program is not running'); await new Promise<void>((resolve, reject) => this.proc!.stdin!.write(JSON.stringify(m) + '\n', e => e ? reject(new Error(`The program is not running (${e.message})`)) : resolve())); }
  close() {
    this.lines?.close();this.lines=undefined;
    const p = this.proc; this.proc = undefined; if (!p || p.exitCode !== null || !p.pid) return;
    if(desktopHost!==undefined){stopProgram(p);return;}
    if (process.platform === 'win32') { const r = spawnSync(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'taskkill.exe'), ['/pid', String(p.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore', timeout: 5000 }); if (r.error || r.status) p.kill(); }
    else { try { process.kill(-p.pid, 'SIGTERM'); } catch { p.kill(); } }
  }
}
