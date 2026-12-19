import {inspectNativeGit} from './agent-native-git';
import {nativeUndo} from './agent-native-merge';
import {readUsage} from './storage/usage-lookup';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, statSync, unlinkSync } from 'node:fs';
import { createHash, randomUUID } from 'node:crypto';
import path from 'node:path';
import os from 'node:os';
import { agentPrune, desktopHost, agentUndo, models, sessionUsage, settings, stateDir, writeFileAtomic } from './state';
import { GatewayError } from './queue';
import { logEvent } from './logbook';
import { ENGINE_MODES, engineConnection, enginePaths, engineStatus, freeIdentityProblem, syncEngineModels } from './agent-engine';
import { discover, presentedOpenCodeVersion } from './providers';
import { backupBytes, beforeFile, byteDiff, captureBackup, fileKey, filePath, pruneBackups, restoreFile, saveBytes, type Backup, type FileBackup } from './agent-backup';
import { inspectionCommands, permissionDecision, projectRules, removeProjectRule, saveProjectRule } from './agent-permissions';
import { grantTrust, inspectTrust, revokeTrust, trustedFolders } from './agent-trust';
import { pausedAgents, setAgentPause } from './agent-recovery';
import { mergeUndo } from './agent-merge';
import { plainError } from './plain-error';
import { engineFiles } from './agent-attachments';
import { agentFiles } from './agent-attachments-native';
import { agentMcpCatalog, saveAgentMcpSelection } from './mcp';
import { inspectGit } from './agent-git';
import {clearTerminal,startTerminal,stopAllTerminals,stopTerminal,terminalState,terminalInFolder} from './agent-terminal';
import {projectPreferences,projectSources,readProjectSource,saveProjectPreferences} from './agent-project';
import {agentChains} from './agent-chains';
import {agentLibrary,isBuiltinSkill,saveAgentLibrary,skillProblems,syncSkills} from './agent-library';
import {folderKey,foldersOverlap} from './agent-paths';
// The agent controller (docs/agent/PLAN.md, Phase 2a): the only part of Polygate that talks to the agent's engine. The Agent page uses it
// through the desktop-only admin API (admin.ts); the engine's password never reaches the page. It keeps one event stream per working
// folder open to the engine (opened again after an engine restart), hands each session's events to the page, and answers approvals:
// once, for this session (remembered here, for the exact request), or deny. OpenCode's own "always" is never used: it saves a
// permanent rule for the whole project with a broad pattern (`shell: node *` from approving one `node -e …`).

const MAX_RETRIES = 3;
type Mode = keyof typeof ENGINE_MODES;
type Pending = { id: string; action: string; resources: string[]; note: string; input?: unknown };
type Session = { id: string; folder: string; parent?:string; allowed: Set<string>; pending: Map<string, Pending>; retries: number; paused?: string; busy?: boolean; stepFiles: Set<string>; toolNames: Map<string, string>; toolFiles:Map<string,Set<string>>; turns?: Turn[]; backup?: Backup; completions: PendingCompletion[]; pendingError?: string; pendingDirty?: boolean; executionEpoch: number; recording?: Promise<void>; recovering?: Promise<'committed'|'rolledback'|undefined>; undoing?: boolean; sending?: boolean; mode?: Mode; fullEngine?: string; unsafeTurn?:Unsafe; turnMessage?:string; toolBefore?: Map<string, Map<string, string | null | undefined>>; agentHashes?: Map<string, string | null | undefined> };
// Why a turn's files cannot be told apart from other writers: queued messages, delegated work, a dropped event stream, or edits made outside the agent.
type Unsafe = 'busy' | 'delegated' | 'gap' | 'foreign';
const UNSAFE: Unsafe[] = ['busy', 'delegated', 'gap', 'foreign'];
const sessions = new Map<string, Session>();
const listeners = new Map<string, Set<ServerResponse>>();
const eventEpoch = randomUUID();
const eventJournals = new Map<string, { seq: number; bytes: number; entries: { seq: number; text: string }[] }>();
const eventJournal = (sid: string) => { let journal = eventJournals.get(sid); if (!journal) { journal = { seq: 0, bytes: 0, entries: [] }; eventJournals.set(sid, journal); } return journal; };
const streamStates = new Map<string, { connected: boolean; generation: number }>();
const folders = new Map<string, { abort: AbortController; ready: Promise<void> }>();
const parentChecked=new Set<string>();
const interruptedTurns=new Set<string>();
const sameFolder=(a:string,b:string)=>folderKey(a)===folderKey(b);
const folderConflict=(s:Session)=>[...sessions.values()].some(other=>other.id!==s.id&&foldersOverlap(other.folder,s.folder)&&(other.busy||other.sending||other.undoing||other.recording));

async function activeInFolder(folder: string) {
  const epochs = new Map([...sessions.values()].map(s => [s.id, s.executionEpoch]));
  const active = await engine('GET', '/api/session/active');
  for (const s of sessions.values()) if (foldersOverlap(folder, s.folder) && epochs.get(s.id) === s.executionEpoch) s.busy = !!active?.[s.id];
  const overlapping = new Set<string>();
  for (const id of Object.keys(active || {}).filter(id => active[id])) {
    const location = sessions.get(id)?.folder || (await engine('GET', `/api/session/${enc(id)}`))?.location?.directory;
    if (location && foldersOverlap(folder, location)) {
      const s = session(id, location);
      if (epochs.get(id) === s.executionEpoch || !epochs.has(id) && s.executionEpoch === 0) s.busy = true;
      overlapping.add(id);
    }
  }
  // Include starts delivered during either the inventory request or location lookups.
  for (const s of sessions.values()) if (s.busy && foldersOverlap(folder, s.folder)) overlapping.add(s.id);
  return [...overlapping];
}

function invalidateOverlappingBackups(s: Session) {
  for (const other of sessions.values()) {
    if (other.id === s.id || !foldersOverlap(s.folder, other.folder) || !(other.busy || other.sending || other.backup)) continue;
    s.unsafeTurn = s.unsafeTurn || 'busy';
    other.unsafeTurn = other.unsafeTurn || 'busy';
    persistPending(other);
  }
}

// --- Engine calls ---
async function engine(method: string, route: string, body?: unknown, envelope = false): Promise<any> {
  const c = engineConnection(); if (!c) throw new GatewayError('Start the agent engine first.', 409, 'agent_engine_not_running');
  const r = await fetch(c.url + route, { method, headers: { authorization: c.auth, ...(body === undefined ? {} : { 'content-type': 'application/json' }) }, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(30000) });
  if (r.status === 404 && /^\/api\/session\/[^/?]+(?:\/(?:message|prompt|interrupt|abort|revert))?(?:\?|$)/.test(route)) throw new GatewayError('The agent has no such session.', 404, 'agent_session_not_found');
  if (r.status === 404) throw new GatewayError((await r.text().catch(() => '')).slice(0, 300) || 'The requested agent item was not found.', 404, 'agent_not_found');
  if (!r.ok) throw new GatewayError(`The agent engine answered ${r.status}: ${(await r.text().catch(() => '')).slice(0, 300)}`, 502, 'agent_engine_error');
  // OpenCode 2.x wraps its answers as {data: …} (a list also carries a cursor); callers get what is inside.
  const answer: any = r.status === 204 ? undefined : await r.json().catch(() => undefined);
  return !envelope && answer && typeof answer === 'object' && !Array.isArray(answer) && 'data' in answer ? answer.data : answer;
}
// Context is the model's compacted working set, not the transcript. Read every chronological history page instead.
async function history(sid: string) {
  const out: any[] = [], seen = new Set<string>(); let cursor = '';
  do {
    const page = await engine('GET', `/api/session/${enc(sid)}/message?limit=200&${cursor ? `cursor=${enc(cursor)}` : 'order=asc'}`, undefined, true);
    if (!Array.isArray(page?.data)) throw new GatewayError('The agent returned an invalid message history.', 502, 'agent_engine_error');
    out.push(...page.data);
    cursor = page.cursor?.next || '';
    if (cursor && seen.has(cursor)) throw new GatewayError('The agent repeated a message history page.', 502, 'agent_engine_error');
    if (cursor) seen.add(cursor);
  } while (cursor);
  return out;
}
async function requireSharedMcp(folder: string) {
  if (!settings.mcp?.agentTools?.length) return;
  const end = Date.now() + 30000;
  while (Date.now() < end) {
    const servers = await engine('GET', `/api/mcp?location[directory]=${encodeURIComponent(folder)}`);
    const state = servers?.find((s: any) => s.name === 'polygate_shared')?.status;
    // 2.2.5 debounces registry updates for 100 ms after discovery reports connected.
    if (state?.status === 'connected') { await Bun.sleep(250); return; }
    if (state?.status && state.status !== 'pending') throw new GatewayError('Shared MCP tools could not connect. Check the MCP hub and Agent settings, then try again.', 409, 'agent_mcp_unavailable');
    await Bun.sleep(100);
  }
  throw new GatewayError('Shared MCP tools are still connecting. Check the MCP hub and try again.', 409, 'agent_mcp_unavailable');
}
const q = (folder: string) => `?directory=${encodeURIComponent(folder)}`;
const reply = (sid: string, request: string, decision: 'once' | 'reject', message?: string) =>
  engine('POST', `/api/session/${encodeURIComponent(sid)}/permission/${encodeURIComponent(request)}/reply`, message ? { decision, message } : { decision });

// --- Events from the engine ---
// 2.2.5's stream is volatile and server-wide; onEvent filters each session to its own working-folder stream.
// Its durable session log has an `after` sequence, but message history has no matching event watermark.
function watchFolder(folder: string) {
  const key = folderKey(folder);
  const known = folders.get(key); if (known) return Promise.race([known.ready, Bun.sleep(5000)]);
  const abort = new AbortController(); let opened!: () => void; const ready = new Promise<void>(r => (opened = r));
  const watcher = { abort, ready }; folders.set(key, watcher);
  (async () => {
    while (!abort.signal.aborted) {
      const c = engineConnection();
      if (!c) { await Bun.sleep(1000); continue; }
      try {
        const r = await fetch(`${c.url}/api/event${q(folder)}`, { headers: { authorization: c.auth }, signal: abort.signal });
        if (!r.ok || !r.body) throw new Error(`events answered ${r.status}`);
        const generation = (streamStates.get(key)?.generation || 0) + 1;
        streamStates.set(key, { connected: true, generation });
        for (const s of sessions.values()) if (sameFolder(s.folder, folder)) publish(s.id, { type: 'agent.stream', data: { sessionID: s.id, connected: true, generation } });
        // One decoder for the whole stream: a character split across two chunks is joined, not turned into a replacement mark.
        const reader = r.body.getReader(), decoder = new TextDecoder(); let buf = '';
        for (;;) {
          const { value, done } = await reader.read(); if (done) break;
          buf += decoder.decode(value, { stream: true }); let i;
          while ((i = buf.indexOf('\n\n')) >= 0) {
            const lines = buf.slice(0, i).split('\n').filter(l => l.startsWith('data:')); buf = buf.slice(i + 2);
            if (!lines.length) continue; opened();
            try { onEvent(JSON.parse(lines.map(l => l.slice(5).trimStart()).join('\n')), folder); } catch { /* one bad event is skipped */ }
          }
        }
      } catch { /* the engine stopped or restarted: open the stream again once it is back */ }
      const state = streamStates.get(key);
      if (state?.connected) {
        state.connected = false;
        watcher.ready = new Promise<void>(r => (opened = r));
        for (const s of sessions.values()) if (sameFolder(s.folder, folder)) {
          s.executionEpoch++;
          // Events lost while the stream was down may have named changed files: a turn in progress can no longer list all of them.
          if (s.busy || s.backup || s.turnMessage) { interruptedTurns.add(s.id); s.unsafeTurn = s.unsafeTurn || 'gap'; try { persistPending(s); } catch { /* reported when the turn is recorded */ } }
          publish(s.id, { type: 'agent.stream', data: { sessionID: s.id, ...state } });
        }
      }
      if (!abort.signal.aborted) await Bun.sleep(500);
    }
  })();
  return Promise.race([ready, Bun.sleep(5000)]);
}
function session(id: string, folder = '') {
  let s = sessions.get(id);
  if (!s) {
    s = { id, folder, allowed: new Set(), pending: new Map(), retries: 0, stepFiles: new Set(), toolNames: new Map(), toolFiles:new Map(), completions: [], executionEpoch: 0, paused: pausedAgents().find(s => s.id === id)?.paused };
    try {
      const saved = decodePending(JSON.parse(readFileSync(pendingFile(id), 'utf8')));
      s.backup = saved.backup; s.turnMessage = saved.turnMessage; s.unsafeTurn = saved.unsafeTurn; s.completions = saved.completions;
    } catch (err: any) { if (err.code !== 'ENOENT') s.pendingError = 'The saved turn recording could not be read. It was left untouched.'; }
    sessions.set(id, s);
  }
  if (folder && !s.folder) s.folder = folder;
  return s;
}
const keyOf = (action: string, resources: string[]) => `${action}\n${resources.join('\n')}`;
// The consent note on an approval card (docs/agent/PERMISSIONS.md): approving a command lets it run with the user's own access, and a
// command that runs the project's own code (tests, scripts, installs) runs whatever that code does.
const PROJECT_CODE = /\b(npm|pnpm|yarn|bunx?|npx|node|deno|tsx|ts-node|python3?|py|pip3?|pytest|jest|vitest|mocha|make|cmake|cargo|go|dotnet|gradlew?|mvn|php|composer|ruby|bundle|rake|java)\b|(^|[\s;&|(])\.{1,2}[\\/]/i;
export function noteFor(action: string, resources: string[]) {
  if (action.startsWith('polygate_shared_')) return 'This calls a shared MCP tool. It can access the server’s files or services with its configured credentials. Sharing a tool does not make it read-only or sandboxed.';
  if (action === 'shell') return resources.some(r => PROJECT_CODE.test(r)) ? 'This runs the project\'s code with your account\'s access: whatever its scripts do, they can do as you.' : 'This command runs with your account\'s access.';
  if (action === 'external_directory') return 'This is outside the working folder.';
  if (action === 'webfetch' || action === 'websearch') return 'This goes to the internet.';
  return '';
}
// Polygate's own events get an id like the engine's, so the page keeps each one apart.
let published = 0;
function publish(sid: string, event: any) {
  const journal = eventJournal(sid), seq = ++journal.seq;
  const text = `id: ${eventEpoch}:${seq}\ndata: ${JSON.stringify({ ...(event && typeof event === 'object' && !event.id ? { id: `pg_${++published}`, ...event } : event), controller: { epoch: eventEpoch, seq } })}\n\n`;
  journal.entries.push({ seq, text }); journal.bytes += Buffer.byteLength(text);
  while (journal.entries.length > 2048 || journal.bytes > 1024 * 1024) journal.bytes -= Buffer.byteLength(journal.entries.shift()!.text);
  for (const res of listeners.get(sid) || []) { try { res.write(text); } catch { /* the page went away; its close handler removes it */ } }
}
function onEvent(e: any, folder: string) {
  const d = e?.data || {}; const sid = d.sessionID || d.form?.sessionID; if (!sid || e.type === 'server.heartbeat') return;
  // Some 2.2.5 events reach every open folder stream. Process a session only on its own stream, once.
  const known = sessions.get(sid); const owner = known?.folder || e.location?.directory;
  if (owner && !sameFolder(owner, folder)) return;
  const s = session(sid, folder);
  const captured=s;
  if(!parentChecked.has(sid)){parentChecked.add(sid);void engine('GET',`/api/session/${enc(sid)}`).then(info=>{if(info.parentID){captured.parent=info.parentID;const parent=session(info.parentID,folder);parent.unsafeTurn='delegated';for(const file of captured.stepFiles)parent.stepFiles.add(file);persistPending(parent);}}).catch(()=>parentChecked.delete(sid));}
  if(e.type==='session.created'&&d.parentID){s.parent=d.parentID;const parent=session(d.parentID,folder);parent.unsafeTurn='delegated';persistPending(parent);}
  if(e.type==='session.inbox.delivered'){s.executionEpoch++;if(!s.turnMessage)s.turnMessage=d.inboxID;else if(s.turnMessage!==d.inboxID)s.unsafeTurn=s.unsafeTurn||'busy';persistPending(s);}
  if (e.type === 'permission.asked') {
    const resources = Array.isArray(d.resources) ? d.resources.map(String) : []; const key = keyOf(d.action, resources);
    try { requireTrust(s.folder); }
    catch (err: any) {
      s.paused = err.message; setAgentPause(s.id, s.paused); s.allowed.clear(); if (s.mode === 'full') expireFull(s);
      reply(sid, d.id, 'reject', 'Working folder consent is missing.').catch(() => {});
      engine('POST', `/api/session/${enc(s.id)}/interrupt`).catch(() => {});
      publish(sid, { type: 'agent.paused', data: { sessionID: sid, message: s.paused } }); return;
    }
    const full = s.mode === 'full' && s.fullEngine === engineConnection()?.url;
    if (s.mode === 'full' && !full) { expireFull(s); }
    let decision: 'allow' | 'deny' | 'ask' = 'ask';
    try { decision = permissionDecision(full ? 'full' : s.mode || 'ask', d.action, resources, projectRules(s.folder)); }
    catch (err: any) { s.paused = err.message; setAgentPause(s.id, s.paused); engine('POST', `/api/session/${enc(s.id)}/interrupt`).catch(() => {}); publish(sid, { type: 'agent.paused', data: { sessionID: sid, message: s.paused } }); reply(sid, d.id, 'reject').catch(() => {}); return; }
    if (decision === 'deny') {
      reply(sid, d.id, 'reject', 'Blocked by the current permission mode or a saved project rule.').catch(err => logEvent('warn', 'agent', String(err)));
      publish(sid, { type: 'agent.approval.blocked', data: { sessionID: sid, requestID: d.id, action: d.action, resources } }); return;
    }
    if (decision === 'allow' || s.allowed.has(key)) {
      reply(sid, d.id, 'once').catch(err => logEvent('warn', 'agent', `An approval for this session could not be applied: ${err?.message || err}`));
      publish(sid, { type: 'agent.approval.auto', data: { sessionID: sid, requestID: d.id, action: d.action, resources, reason: full ? 'Full access' : decision === 'allow' ? 'Permission rule' : 'Allowed for this session' } }); return;
    }
    const pending: Pending = { id: String(d.id), action: String(d.action), resources, note: noteFor(d.action, resources), ...(String(d.action).startsWith('polygate_shared_') ? { input: d.metadata?.input } : {}) };
    s.pending.set(pending.id, pending);
    // OpenCode's suggested permanent rule (`save`) is not passed on: the page never offers it.
    const { save, ...rest } = d; publish(sid, { ...e, data: { ...rest, resources, note: pending.note, ...(pending.input !== undefined ? { input: pending.input } : {}) } }); return;
  }
  if (e.type === 'permission.replied') s.pending.delete(String(d.requestID));
  if (e.type === 'session.execution.started') { s.executionEpoch++; s.retries = 0; s.paused = undefined; setAgentPause(s.id); s.busy = true; invalidateOverlappingBackups(s); persistPending(s); }
  // OpenCode 2.2.5 reports step files only in Git projects. File tools still identify their targets in every folder.
  if (e.type === 'session.tool.input.started') s.toolNames.set(d.id, d.name);
  if(e.type==='session.tool.called'&&s.toolNames.get(d.id)==='subagent'){s.unsafeTurn='delegated';persistPending(s);}
  if (e.type === 'session.tool.called' && /^(write|edit|multiedit|patch|apply_patch)$/.test(s.toolNames.get(d.id) || '')) {
    const input = d.input || {};
    const targets=new Set<string>();s.toolFiles.set(d.id,targets);
    const add = (raw: unknown) => {
      if (typeof raw !== 'string' || !raw.trim()) return;
      const rel = path.relative(s.folder, path.resolve(s.folder, raw));
      if (rel && rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)) targets.add(rel.replace(/\\/g, '/'));
    };
    add(input.path ?? input.filePath);
    if (Array.isArray(input.edits)) for (const edit of input.edits) add(edit?.path ?? edit?.filePath);
    const patch = input.patchText ?? input.patch;
    if (typeof patch === 'string') for (const match of patch.matchAll(/^\*\*\* (?:Add File|Update File|Delete File|Move to): (.+)\r?$/gm)) add(match[1].trim());
    // What each target held as the tool started. Compared at success, it shows an edit made outside the agent just before this write.
    const pre = new Map<string, string | null | undefined>(); for (const file of targets) pre.set(file, hashNow(s.folder, file));
    (s.toolBefore ||= new Map()).set(d.id, pre);
  }
  if (e.type === 'session.tool.success') {
    const pre = s.toolBefore?.get(d.id);
    const toolName = (s.toolNames.get(d.id) || '').toLowerCase();
    for (const file of s.toolFiles.get(d.id) || []) {
      s.stepFiles.add(file);
      const concurrent = [...s.toolFiles.entries()].some(([id, files]) => id !== d.id && files.has(file));
      noteAgentWrite(s, file, concurrent ? undefined : pre?.get(file));
    }
    // Shell or Code Mode tools can write files without firing file-tool pre/post hooks; clear tracked agentHashes so later edits aren't misread as foreign.
    if (/^(?:bash|shell|terminal|code_mode|codemode|execute)$/.test(toolName)) s.agentHashes?.clear();
  }
  if (/^session\.tool\.(success|failed)$/.test(e.type)) { s.toolFiles.delete(d.id); s.toolBefore?.delete(d.id); }
  // Nested Code Mode leaf calls retain their own success/failure and inputs in final metadata.
  if (/^session\.tool\.(progress|success|failed)$/.test(e.type) && Array.isArray(d.metadata?.toolCalls)) for (const call of d.metadata.toolCalls) {
    if (/^(?:tools\.)?subagent$/.test(call.tool || '')) { s.unsafeTurn = 'delegated'; persistPending(s); }
    if (call.status !== 'completed' || !/^(?:tools\.)?(write|edit|multiedit|patch|apply_patch)$/.test(call.tool || '')) continue;
    const edits = Array.isArray(call.input?.edits) ? call.input.edits : [];
    const patch = call.input?.patchText ?? call.input?.patch;
    const targets = [call.input?.path ?? call.input?.filePath, ...edits.map((x: any) => x.path ?? x.filePath), ...(typeof patch === 'string' ? [...patch.matchAll(/^\*\*\* (?:Add File|Update File|Delete File|Move to): (.+)\r?$/gm)].map(m => m[1].trim()) : [])];
    for (const raw of targets) if (typeof raw === 'string') {
      const rel = path.relative(s.folder, path.resolve(s.folder, raw));
      if (rel && rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)) {
        const norm = rel.replace(/\\/g, '/');
        s.stepFiles.add(norm);
        (s.agentHashes ||= new Map()).set(fileKey(norm), hashNow(s.folder, norm));
      }
    }
  }
  if (e.type === 'session.step.ended' && Array.isArray(d.files)) for (const f of d.files) if (typeof f === 'string' && f) {
    const rel = path.relative(s.folder, path.resolve(s.folder, f));
    if (rel && rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)) s.stepFiles.add(rel.replace(/\\/g, '/'));
  }
  if(s.parent&&s.stepFiles.size){const parent=sessions.get(s.parent);if(parent){parent.unsafeTurn='delegated';for(const file of s.stepFiles)parent.stepFiles.add(file);persistPending(parent);}}
  if (/^session\.execution\.(succeeded|failed|interrupted)$/.test(e.type)) {
    s.busy = false;
    s.pending.clear();
    s.toolNames.clear();
    s.toolFiles.clear();
    s.toolBefore?.clear();
    try { captureTurnCompletion(s); }
    catch (err: any) { logEvent('warn', 'agent', `The completed turn could not be saved for recovery: ${err?.message || err}`); }
    void recordTurn(s).catch(err => logEvent('warn', 'agent', `Turn recording is pending; reconnect to retry: ${err?.message || err}`));
  }
  publish(sid, e);
  // The engine retries a failing model request for a long time on its own; after a few tries the turn is stopped and the page told why,
  // so the user can wait, resume or pick another model. A tool action that already ran is never repeated by this.
  if (e.type === 'session.retry.scheduled' && ++s.retries >= MAX_RETRIES && !s.paused) {
    s.paused = plainError(d.error?.message || 'The model kept failing.');
    setAgentPause(s.id, s.paused);
    engine('POST', `/api/session/${encodeURIComponent(sid)}/interrupt`).catch(() => {});
    publish(sid, { type: 'agent.paused', data: { sessionID: sid, message: s.paused, status: d.error?.status } });
    logEvent('warn', 'agent', `Agent session paused after ${s.retries} failed model requests: ${s.paused}`);
  }
}

// Called when a file tool reports success. The bytes on disk at the end of a turn are not necessarily the bytes the agent wrote: an editor can
// save the same file in between. `pre` is what the file held as the tool started; it should equal the agent's own previous write this turn,
// or the pre-turn backup. When it equals neither (and is not already the tool's result), someone else changed the file, and the turn is
// marked so Undo refuses it instead of reverting the user's edit along with the agent's.
function noteAgentWrite(s: Session, file: string, pre: string | null | undefined) {
  const key = fileKey(file), hashes = (s.agentHashes ||= new Map()), post = hashNow(s.folder, file);
  const saved = beforeFile(s.backup, file);
  const expected = hashes.has(key) ? hashes.get(key) : saved === undefined ? undefined : saved?.hash ?? null;
  if (pre !== undefined && expected !== undefined && post !== undefined && pre !== expected && pre !== post) { s.unsafeTurn = s.unsafeTurn || 'foreign'; persistPending(s); }
  hashes.set(key, post);
}

function expireFull(s: Session) {
  s.fullEngine = undefined; s.mode = 'ask'; s.allowed.clear();
  engine('POST', `/api/session/${enc(s.id)}/agent`, { agent: ENGINE_MODES.ask.agent }).catch(err => logEvent('warn', 'agent', `Full access expired; resetting the engine agent failed: ${err?.message || err}`));
  publish(s.id, { type: 'agent.mode', data: { sessionID: s.id, mode: 'ask', reason: 'Full access ended. Ask for approval is active.' } });
}

// --- Changes and undo ---
// What each turn changed, kept per session in the agent's folder so it outlives a restart: the files the engine's steps reported, the
// exact pre/post-turn bytes. Undo reverses turns in private scratch copies, merging non-overlapping user edits, then checks the working
// files before writing. Engine snapshots are not used because their Git index can normalize working-tree content.
type FileChange = { file: string; status: string; additions: number; deletions: number; patch: string; after?: string | null; hashOnly?: true; before?: FileBackup };
// noBackup: no backup was taken before the turn, because folder backups were off or the message was queued while the agent was working.
type Turn = { message: string; at: number; files: FileChange[]; noBackup?: 'off' | Unsafe; completionID?: string };
type PendingCompletion = { id: string; at: number; message?: string; files: FileChange[]; noBackup?: Turn['noBackup'] };
type PendingTurns = { version: 1; backup?: Backup; turnMessage?: string; unsafeTurn?: Session['unsafeTurn']; completions: PendingCompletion[] };
// Only live, uninterrupted capture boundaries may use the engine's latest context/diff.
const completionEpochs = new WeakMap<PendingCompletion, number>();
const enc = encodeURIComponent;
const turnsFile = (sid: string) => path.join(enginePaths().root, 'turns', `${sid.replace(/[^A-Za-z0-9_-]/g, '')}.json`);
const pendingFile = (sid: string) => turnsFile(sid) + '.pending';
const journalFile=(sid:string)=>turnsFile(sid)+'.undo';
function decodePending(value: any): PendingTurns {
  const savedFile = (f: any) => f && /^[a-f0-9]{64}$/.test(f.hash) && Number.isInteger(f.mode);
  const validBackup = (b: any) => b && b.files && typeof b.files === 'object' && !Array.isArray(b.files) && Object.values(b.files).every(savedFile) && Array.isArray(b.excluded) && b.excluded.every((x: any) => typeof x === 'string');
  if (value && value.version === undefined && validBackup(value)) return { version: 1, backup: value, completions: [] };
  if (!value || value.version !== 1 || value.backup !== undefined && !validBackup(value.backup) ||
      value.turnMessage !== undefined && typeof value.turnMessage !== 'string' ||
      value.unsafeTurn !== undefined && !UNSAFE.includes(value.unsafeTurn) ||
      !Array.isArray(value.completions) || !value.completions.every((c: any) => c && typeof c.id === 'string' && c.id && Number.isFinite(c.at) &&
        (c.message === undefined || typeof c.message === 'string') && (c.noBackup === undefined || c.noBackup === 'off' || UNSAFE.includes(c.noBackup)) &&
        Array.isArray(c.files) && c.files.every((f: any) => f && typeof f.file === 'string' && typeof f.status === 'string' && typeof f.patch === 'string' && Number.isFinite(f.additions) && Number.isFinite(f.deletions) &&
          (f.hashOnly === undefined || f.hashOnly === true) && (f.after === undefined || f.after === null || typeof f.after === 'string' && /^[a-f0-9]{64}$/.test(f.after)) &&
          (f.before === undefined || f.before === null || savedFile(f.before))))) throw new Error('Invalid pending turn record.');
  return value;
}
function persistPending(s: Session, completions = s.completions) {
  s.pendingDirty = true;
  if (s.pendingError) throw new GatewayError(s.pendingError, 409, 'agent_recording_pending');
  if (s.backup || s.turnMessage || s.unsafeTurn || completions.length) {
    mkdirSync(path.dirname(pendingFile(s.id)), { recursive: true });
    const saved: PendingTurns = { version: 1, backup: s.backup, turnMessage: s.turnMessage, unsafeTurn: s.unsafeTurn, completions };
    writeFileAtomic(pendingFile(s.id), JSON.stringify(saved));
  } else {
    try { unlinkSync(pendingFile(s.id)); } catch (err: any) { if (err.code !== 'ENOENT') throw err; }
  }
  s.pendingDirty = false;
}
type UndoJournal={message:string;phase:'staged'|'restoring'|'committing';rollback:[string,FileBackup][];target:[string,FileBackup][];history:string[];remaining:Turn[]};
function recoverUndo(s:Session, ownsUndo=false):Promise<'committed'|'rolledback'|undefined>{
  if(s.recovering)return s.recovering;
  if(!existsSync(journalFile(s.id)))return Promise.resolve(undefined);
  if(s.undoing&&!ownsUndo)return Promise.reject(new GatewayError('Undo is already working in this session. Wait for it to finish before recovery.',409,'agent_busy'));
  const undoing=s.undoing;
  s.undoing=true;
  // Publish one transaction to all readers; commit reconciliation keeps its caller's Undo lock.
  s.recovering=(async()=>{
  if(!existsSync(journalFile(s.id)))return;
  const journal:UndoJournal=JSON.parse(readFileSync(journalFile(s.id),'utf8'));
  const info=await engine('GET',`/api/session/${enc(s.id)}`);
  const messages=(await history(s.id)).map(m=>m.id);
  const unchanged=JSON.stringify(messages)===JSON.stringify(journal.history);
  const boundary=journal.history.indexOf(journal.message);
  const committed=!info.revert&&boundary>=0&&messages.length<journal.history.length&&messages.every((id,i)=>id===journal.history[i])&&messages.length<=boundary+1;
  const desired=committed?journal.target:journal.rollback;
  if(!committed&&(!unchanged||info.revert&&info.revert.messageID!==journal.message))throw new GatewayError('Undo outcome is uncertain. Files and history were left untouched; resolve the saved Undo transaction before continuing.',409,'agent_undo_recovery');
  const active = await activeInFolder(s.folder);
  if(s.busy||s.sending||s.recording||terminalInFolder(s.folder)||folderConflict(s)||active.length)throw new GatewayError('An agent or terminal in this folder is working. Stop it or wait until it is done before Undo recovery. Recovery information is saved.',409,'agent_busy');
  // Never overwrite an edit made after the interrupted transaction.
  for(const [file]of desired){const hash=hashOf(s.folder,file);if(hash!==(new Map(journal.target).get(file)?.hash??null)&&hash!==(new Map(journal.rollback).get(file)?.hash??null))throw new GatewayError('A file changed during interrupted Undo recovery. Nothing was overwritten. Resolve the saved Undo transaction before continuing.',409,'agent_undo_recovery');}
  let uncertain=false;
  // Checked again per file right before it is replaced, so an edit saved during recovery is not overwritten.
  const targets=new Map(journal.target),rollbacks=new Map(journal.rollback);
  for(const [file,saved]of desired){try{if(!restoreUndoFile(s.folder,file,saved,(committed?rollbacks:targets).get(file)!))uncertain=true;}catch{uncertain=true;}}
  if(!committed&&info.revert){try{await engine('DELETE',`/api/session/${enc(s.id)}/revert`);}catch{uncertain=true;}}
  for(const [file,bytes]of desired){try{if(!matchesBackup(s.folder,file,bytes))uncertain=true;}catch{uncertain=true;}}
  if(uncertain)throw new GatewayError('Undo recovery could not restore and verify every file or cancel staged history. Recovery information is saved; resolve the saved Undo transaction before continuing.',409,'agent_undo_recovery');
  if(committed)saveTurns(s,journal.remaining);
   unlinkSync(journalFile(s.id));
   if(committed&&!ownsUndo)publish(s.id,{type:'agent.undone',data:{sessionID:s.id,message:journal.message,files:journal.target.map(([file])=>file)}});
   return committed?'committed' as const:'rolledback' as const;
  })().finally(()=>{s.recovering=undefined;s.undoing=undoing;});
  return s.recovering;
}
// Every saved copy a turn record or a backup waiting for its turn refers to; null when one cannot be read, and then nothing is pruned.
function referencedCopies(): Set<string> | null {
  const dir = path.join(enginePaths().root, 'turns'), refs = new Set<string>();
  let names: string[] = [];
  // Desktop retention reads persisted turns and recovery journals directly. Only live references cross the bridge.
  if(!agentPrune) { try { names = readdirSync(dir); } catch (e: any) { if (e.code !== 'ENOENT') return null; } }
  for (const name of names.filter(n => n.endsWith('.json') || n.endsWith('.json.pending') || n.endsWith('.json.undo'))) {
    try {
      const v = JSON.parse(readFileSync(path.join(dir, name), 'utf8'));
      if(name.endsWith('.undo')){for(const [,f]of [...v.rollback,...v.target])if(f?.hash)refs.add(f.hash);for(const t of v.remaining||[])for(const f of t.files||[]){if(f.before?.hash)refs.add(f.before.hash);if(f.after&&!f.hashOnly)refs.add(f.after);}}
      else if (name.endsWith('.pending')) {
        const pending = decodePending(v);
        for (const f of Object.values(pending.backup?.files || {})) refs.add(f.hash);
        for (const c of pending.completions) for (const f of c.files) { if (f.before?.hash) refs.add(f.before.hash); if (f.after && !f.hashOnly) refs.add(f.after); }
      }
      else for (const t of Array.isArray(v) ? v : []) for (const f of t?.files || []) { if (typeof f?.before?.hash === 'string') refs.add(f.before.hash); if (typeof f?.after === 'string' && !f.hashOnly) refs.add(f.after); }
    } catch { return null; }
  }
  for (const s of sessions.values()) {
    if (s.pendingError) return null;
    for (const f of Object.values(s.backup?.files || {})) refs.add(f.hash);
    for (const c of s.completions) for (const f of c.files) { if (f.before?.hash) refs.add(f.before.hash); if (f.after && !f.hashOnly) refs.add(f.after); }
  }
  return refs;
}
// Old backup copies are removed after a turn or an undo, at most every ten minutes (or now, when folder backups were switched off). With
// folder backups off, the folders' last backups are dropped too: only the copies turn records still need are kept.
let prunedAt = 0;
export function pruneAgentBackups(now = false) {
  if (!now && Date.now() - prunedAt < 600000) return; prunedAt = Date.now();
  pruneBackups(referencedCopies(), Date.now(), settings.agentBackups === true).catch(err => logEvent('warn', 'agent', `Old agent backups could not be removed: ${err?.message || err}`));
}
const prune = () => pruneAgentBackups();
function loadTurns(s: Session): Turn[] {
  if (!s.turns) {
    try {
      const v = JSON.parse(readFileSync(turnsFile(s.id), 'utf8'));
      if (!Array.isArray(v)) throw new Error('Invalid saved turn history.');
      s.turns = v;
    } catch (err: any) { if (err.code === 'ENOENT') s.turns = []; else throw err; }
  }
  return s.turns;
}
function saveTurns(s: Session, turns = loadTurns(s)) { mkdirSync(path.dirname(turnsFile(s.id)), { recursive: true }); writeFileAtomic(turnsFile(s.id), JSON.stringify(turns)); s.turns = turns; }
// null only for a verified missing file; any other read failure throws, so it can never be taken for "absent".
const hashOf = (folder: string, rel: string) => { const full = filePath(folder, rel); try { return createHash('sha256').update(readFileSync(full)).digest('hex'); } catch (err: any) { if (err?.code === 'ENOENT') return null; throw err; } };
// For live event tracking: undefined when the file cannot be read now (nothing can be concluded from it).
const hashNow = (folder: string, rel: string) => { try { return hashOf(folder, rel); } catch { return undefined; } };
function matchesBackup(folder: string, file: string, saved: FileBackup) {
  const full = filePath(folder, file);
  try {
    const stat = statSync(full);
    return saved !== null && stat.isFile() && (stat.mode & 0o777) === saved.mode && createHash('sha256').update(readFileSync(full)).digest('hex') === saved.hash;
  } catch (err: any) { if (err.code === 'ENOENT') return saved === null; throw err; }
}
function restoreUndoFile(folder: string, file: string, desired: FileBackup, other: FileBackup) {
  if (matchesBackup(folder, file, desired)) return true;
  const hash = hashOf(folder, file);
  if (hash !== (desired?.hash ?? null) && hash !== (other?.hash ?? null)) return false;
  restoreFile(folder, file, desired, undefined, hash);
  return true;
}
// undoable: every file the turn changed has an exact copy from before it; when not, `why` says so in plain words.
const NO_BACKUP: Record<'off' | Unsafe, string> = { off: 'Folder backups were off when this turn ran, so it cannot be undone from Polygate.', busy: 'This execution includes queued or steering messages without separate backup boundaries, so it cannot be safely undone from Polygate.', delegated:'This task includes delegated work with separate child history. Changes are shown, but combined parent/child Undo is unavailable.', gap: 'The connection to the agent engine dropped while this turn ran, so Polygate may have missed some of the files it changed. It cannot be undone from Polygate.', foreign: 'A file this turn changed was also edited outside the agent while it worked (or between two runs of the same message), so Undo cannot tell your edits from the agent’s. It cannot be undone from Polygate.' };
function publicTurn(t: Turn) {
  const why = t.noBackup ? NO_BACKUP[t.noBackup] : t.files.some(f => f.after === undefined) ? 'Some post-turn files could not be captured exactly, so this turn cannot be undone from Polygate.' : t.files.some(f => f.before === undefined || f.hashOnly) ? 'Some of these files were not in the backup (the folder is bigger than one backup covers, or the file is left out of backups), so this turn cannot be undone from Polygate.' : '';
  return { message: t.message, at: t.at, undoable: !why, ...(why ? { why } : {}), files: t.files.map(({ after, before, hashOnly, ...f }) => f) };
}
// The engine's diff route answers for the latest turn that changed something, so a turn that changed nothing could be handed the previous
// turn's files: which files a turn changed comes from its own steps, and only the patches from the diff.
function captureTurnCompletion(s: Session) {
  s.executionEpoch++;
  const reported = [...s.stepFiles];
  const backup = s.backup, noBackup = s.unsafeTurn || (s.parent?'delegated' as const:backup ? undefined : settings.agentBackups === true ? 'busy' as const : 'off' as const);
  const displayPaths = new Map(Object.keys(backup?.files || {}).map(file => [fileKey(file), file]));
  const changed = [...new Map(reported.map(file => [fileKey(file), displayPaths.get(fileKey(file)) || path.posix.normalize(file.replace(/\\/g, '/'))])).values()];
  const files: FileChange[] = changed.map(file => {
    const before = beforeFile(backup, file);
    const hashOnly = !!noBackup || before === undefined;
    let after: string | null | undefined;
    try {
      const full = filePath(s.folder, file);
      let content: Buffer | undefined;
      try {
        const stat = statSync(full);
        if (!stat.isFile() || stat.size > 256 * 1024 * 1024) throw new Error('The changed file cannot be captured safely.');
        content = readFileSync(full);
      } catch (err: any) { if (err.code === 'ENOENT') after = null; else throw err; }
      if (content) {
        if (content.length > 256 * 1024 * 1024) throw new Error('The changed file is too large.');
        after = hashOnly ? createHash('sha256').update(content).digest('hex') : saveBytes(content);
      }
    } catch { /* An unavailable post-image is not a deletion and cannot authorize Undo. */ }
    return { file, status: before === null ? 'added' : before !== undefined && after === null ? 'deleted' : 'modified', additions: 0, deletions: 0, patch: '', before, after, ...(hashOnly ? { hashOnly: true as const } : {}) };
  });
  // A file that no longer holds the agent's last write was saved by someone else after it: its post-turn bytes mix both.
  const written = s.agentHashes;
  const foreign = !!written && files.some(f => { const key = fileKey(f.file); return written.has(key) && written.get(key) !== undefined && f.after !== undefined && f.after !== written.get(key); });
  s.agentHashes = undefined;
  if (files.length) {
    const completion: PendingCompletion = { id: randomUUID(), at: Date.now(), message: s.turnMessage, files, noBackup: noBackup || (foreign ? 'foreign' : undefined) };
    if(noBackup!=='gap'&&!interruptedTurns.has(s.id))completionEpochs.set(completion, s.executionEpoch);
    s.completions.push(completion);
  }
  s.stepFiles.clear(); s.backup = undefined; s.turnMessage = undefined; s.unsafeTurn = undefined;
  interruptedTurns.delete(s.id);
  persistPending(s);
}
function recordTurn(s: Session): Promise<void> {
  if (s.recording) return s.recording;
  const recording = Promise.resolve().then(async () => {
    if (s.pendingError) throw new GatewayError(s.pendingError, 409, 'agent_recording_pending');
    if (s.pendingDirty) persistPending(s);
    while (s.completions.length) {
      const completion = s.completions[0], turns = loadTurns(s);
      const committed = turns.find(t => t.completionID === completion.id);
      let turn = committed;
      if (!committed) {
        const unchangedBoundary = () => completionEpochs.has(completion) && completionEpochs.get(completion) === s.executionEpoch && !s.busy;
        // Missing identity may only be resolved while this live execution is still the latest one.
        if (!completion.message && completion.files.some(f => f.before === undefined || f.after === undefined || f.after !== (f.before?.hash ?? null)) && unchangedBoundary()) {
          const ctx = await engine('GET', `/api/session/${enc(s.id)}/context`);
          if (unchangedBoundary()) {
            completion.message = [...(Array.isArray(ctx) ? ctx : [])].reverse().find((m: any) => m?.type === 'user')?.id;
            persistPending(s);
          }
        }
        const known = turns.find(t => t.message === completion.message);
        // A second run of the same message: a file it starts from must be the one the first run left. When it is not, the file was edited
        // between the two runs, and merging both into one turn would undo that edit too.
        const between = !!known && completion.files.some(f => { const old = known.files.find(x => fileKey(x.file) === fileKey(f.file)); if (!old || old.after === undefined || f.before === undefined || old.before === undefined) return false; const start = f.before?.hash ?? null; return start !== (old.before?.hash ?? null) && old.after !== start; });
        let files = [...(known?.files.filter(f => !completion.files.some(n => fileKey(n.file) === fileKey(f.file))) || []), ...completion.files.map(f => {
          const old = known?.files.find(x => fileKey(x.file) === fileKey(f.file));
          const before = old ? old.before : f.before;
          return { ...f, file: old?.file || f.file, before, status: before === null ? 'added' : before !== undefined && f.after === null ? 'deleted' : 'modified' };
        })].filter(f => !!known || f.before === undefined || f.after === undefined || f.after !== (f.before?.hash ?? null));
        if (files.length && !completion.message) throw new GatewayError('The completed turn has no confirmed message identity. Its captured files are saved; no later message was substituted.', 409, 'agent_recording_pending');
        // The latest diff is optional display metadata, never a source of file identity or bytes.
        let diff: any[] = [];
        if (files.some(f => f.before === undefined || f.hashOnly) && unchangedBoundary()) {
          const result = await engine('GET', `/api/session/${enc(s.id)}/diff`).catch(() => []);
          if (unchangedBoundary() && Array.isArray(result)) diff = result;
        }
        files = files.map(f => {
          if (!f.hashOnly && f.before !== undefined && f.after !== undefined) {
            try { return { ...f, ...byteDiff(f.file, f.before === null ? Buffer.alloc(0) : backupBytes(f.before), f.after === null ? Buffer.alloc(0) : backupBytes({ hash: f.after, mode: 0o600 })) }; }
            catch { return { ...f, after: undefined }; }
          }
          const metadata = diff.find(d => typeof d?.file === 'string' && fileKey(d.file) === fileKey(f.file));
          return metadata ? { ...f, additions: Number(metadata.additions) || 0, deletions: Number(metadata.deletions) || 0, patch: String(metadata.patch || '').slice(0, 200000) } : f;
        });
        if (completion.message && (files.length || known)) {
          turn = { message: completion.message, at: completion.at, files, noBackup: known?.noBackup || completion.noBackup || (between ? 'foreign' : undefined), completionID: completion.id };
          saveTurns(s, known ? turns.map(t => t === known ? turn! : t) : [...turns, turn]);
        }
      }
      // Write the latest envelope: another run may have appended a completion during metadata awaits.
      persistPending(s, s.completions.slice(1));
      s.completions.shift();
      if (turn) publish(s.id, { type: 'agent.changes', data: { sessionID: s.id, turn: publicTurn(turn) } });
    }
  }).finally(() => { if (s.recording === recording) s.recording = undefined; prune(); });
  s.recording = recording;
  return recording;
}
async function undoTurn(s: Session, message: string) {
  if (s.busy || s.undoing || s.sending || s.recording || terminalInFolder(s.folder)||folderConflict(s)) throw new GatewayError('An agent or terminal in this folder is working. Stop it or wait until it is done, then undo.', 409, 'agent_busy');
  s.undoing = true;
  try {
  const active = await activeInFolder(s.folder);
  if(active.length||s.busy||s.sending||s.recording||terminalInFolder(s.folder)||folderConflict(s))throw new GatewayError('An agent in this folder is still working. Stop it before Undo.',409,'agent_busy');
  await recordTurn(s);
  const turns = loadTurns(s); const from = turns.findIndex(t => t.message === message);
  if (from < 0) throw new GatewayError('Polygate has no recorded changes for that turn.', 404, 'agent_undo_unknown');
  // Undo goes back through every later turn too, so one of them without a backup stops it as well.
  const unbacked = turns.slice(from).find(t => t.noBackup);
  if (unbacked) throw new GatewayError(`${NO_BACKUP[unbacked.noBackup!]}${unbacked.message !== message ? ' (A later turn, which undo would have to go back through.)' : ''}${unbacked.noBackup === 'off' ? ' Switch on folder backups in Agent settings to be able to undo later turns.' : ''}`, 409, 'agent_undo_unavailable');
  const files = [...new Map(turns.slice(from).flatMap(t => t.files.map(f => [fileKey(f.file), f.file] as const))).values()];
  // Only a verified missing file counts as absent; a file that cannot be read stops Undo before anything is written.
  const rollback = new Map(files.map(file => { const full = filePath(s.folder, file); let stat; try { stat = statSync(full); } catch (err: any) { if (err?.code === 'ENOENT') return [file, null] as const; throw err; } return [file, { hash: saveBytes(readFileSync(full)), mode: stat.mode & 0o777 }] as const; }));
  const target = new Map<string, FileBackup>(), conflicts: { file: string; reason: string }[] = [];
  let merged = 0;
  for (const file of files) {
    try {
      let saved: FileBackup = rollback.get(file) ?? null;
      let current: Buffer | null = saved === null ? null : backupBytes(saved);
      for (const turn of turns.slice(from).reverse()) {
        const change = turn.files.find(f => fileKey(f.file) === fileKey(file)); if (!change) continue;
        if (change.before === undefined || change.after === undefined || change.hashOnly) throw new Error('No exact backup exists for this file. Older turns cannot be safely undone.');
        const before = change.before === null ? null : backupBytes(change.before);
        const exact = change.after === (current === null ? null : saveBytes(current));
        const after = exact ? current : change.after === null ? null : backupBytes({ hash: change.after, mode: 0o600 });
        current = agentUndo ? nativeUndo(agentUndo, before, after, current) : mergeUndo(before, after, current);
        if (!exact) merged++;
        saved = current === null ? null : { hash: saveBytes(current), mode: saved?.mode ?? change.before?.mode ?? 0o644 };
      }
      target.set(file, saved);
    } catch (e: any) { conflicts.push({ file, reason: e.message || 'The file could not be safely merged.' }); }
  }
  if (conflicts.length) return { conflicts };
  const journal:UndoJournal={message,phase:'staged',rollback:[...rollback],target:[...target],history:(await history(s.id)).map(m=>m.id),remaining:turns.slice(0,from)};
   const restore = new Map(files.map(file => { const saved = target.get(file)!; return [file, saved === null ? undefined : backupBytes(saved)] as const; }));
   const saveJournal=()=>writeFileAtomic(journalFile(s.id),JSON.stringify(journal));saveJournal();
  const written: string[] = [];
  try {
    // Stage history only. OpenCode's file snapshots can contain normalized rather than actual bytes.
    await engine('POST', `/api/session/${enc(s.id)}/revert/stage`, { messageID: message, files: false });
    for (const file of files) {
      if (hashOf(s.folder, file) !== (rollback.get(file)?.hash ?? null)) throw new GatewayError('A file changed while undo was starting. Nothing was committed.', 409, 'agent_undo_conflict');
    }
    journal.phase='restoring';saveJournal();
    try {
      // Enrol before restore: replacement may succeed even when its final chmod fails.
      // Each file is checked again right before it is replaced: an editor may have saved it after the check above.
      for (const file of files) {
        if (hashOf(s.folder, file) !== (rollback.get(file)?.hash ?? null)) throw new GatewayError('A file changed while Undo was restoring. The files restored so far were put back.', 409, 'agent_undo_conflict');
        written.push(file); restoreFile(s.folder, file, target.get(file)!, restore.get(file), rollback.get(file)?.hash ?? null);
      }
      for (const file of files) if (!matchesBackup(s.folder, file, target.get(file)!)) throw new Error('The restored file failed verification.');
      journal.phase='committing';saveJournal();
      await engine('POST', `/api/session/${enc(s.id)}/revert/commit`);
    } catch (err) {
      if(journal.phase==='committing'){
        let outcome;try{outcome=await recoverUndo(s,true);}catch{throw new GatewayError('Undo commit or recovery could not be confirmed. Recovery information is saved. Retry after the engine reconnects.',409,'agent_undo_recovery');}
        if(outcome!=='committed')throw err;
      }else throw err;
    }
  } catch (err) {
    if(journal.phase!=='committing'){
      let uncertain=false;
      // Put back only files that still hold what Undo wrote (or their original bytes); a newer edit is never overwritten, and the journal is kept.
      for(const file of [...written].reverse()){try{if(!restoreUndoFile(s.folder,file,rollback.get(file)!,target.get(file)!))uncertain=true;}catch{uncertain=true;}}
      try{await engine('DELETE', `/api/session/${enc(s.id)}/revert`);}catch{uncertain=true;}
      for(const file of written){try{if(!matchesBackup(s.folder,file,rollback.get(file)!))uncertain=true;}catch{uncertain=true;}}
      if(!uncertain){try{unlinkSync(journalFile(s.id));}catch{uncertain=true;}}
      if(uncertain)throw new GatewayError('Undo failed and rollback could not be fully verified or staged history could not be cancelled. Recovery information is saved; reconnect when the engine is idle to recover it safely.',409,'agent_undo_recovery');
    }
    throw err;
  }
  saveTurns(s, turns.slice(0, from)); prune();
  try{unlinkSync(journalFile(s.id));}catch{}
  publish(s.id, { type: 'agent.undone', data: { sessionID: s.id, message, files } });
  logEvent('info', 'agent', `Agent turn undone: ${files.length} file(s) restored${merged ? ', non-overlapping edits preserved' : ''}`);
  return { files, merged: merged > 0 };
  } finally { s.undoing = false; }
}

// --- What the page asks for ---
// Reasoning effort, offered for models that reason: OpenCode names these variants of the model (its default when none is chosen).
const EFFORTS = ['low', 'medium', 'high'];
// Models the agent can be pinned to: able to call tools, from an enabled provider, not known to be gone. OpenCode Free only while the
// bridge presents the engine's own OpenCode version (agent-engine.ts).
export function agentModels() {
  const presented = presentedOpenCodeVersion();
  const individual=[...models.values()].filter(m => m.tools && m.state !== 'unavailable').flatMap(m => {
    const p = settings.providers.find(x => x.id === m.providerId && x.enabled); if (!p) return [];
    const reason = p.kind === 'free' ? freeIdentityProblem(presented) : '';
    return [{ id: m.id, name: m.name, provider: p.name, context: m.context, output: m.output, reasoning: m.reasoning, efforts: m.reasoning ? EFFORTS : [], usable: !reason, ...(reason ? { reason } : {}) }];
  });
  const chains=agentChains().map(c=>{const reason=c.reason||(c.free?freeIdentityProblem(presented):'');return {...c,usable:!reason,reason};});
  return [...individual,...chains].sort((a, b) => a.provider.localeCompare(b.provider) || a.name.localeCompare(b.name));
}
const inside = (folder: string, parent: string) => { const rel = path.relative(folderKey(parent), folderKey(folder)); return rel === '' || (rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel)); };
function checkFolder(raw: unknown) {
  const folder = String(raw || '').trim();
  if (!folder || !path.isAbsolute(folder)) throw new GatewayError('Choose the working folder by its full path.', 400, 'agent_folder');
  if (!existsSync(folder) || !statSync(folder).isDirectory()) throw new GatewayError('That folder does not exist.', 400, 'agent_folder');
  const p = enginePaths();
  if ([stateDir, p.root, p.data].some(own => inside(folder, own) || inside(own, folder))) throw new GatewayError('That is Polygate\'s own folder, or holds it. Choose a project folder.', 400, 'agent_folder');
  return realpathSync(folder);
}
// Folders sessions were started in, so every session can be listed whatever its folder. Folders given consent before this list existed
// come from the consent records. Gone folders are left out.
const foldersFile = () => path.join(enginePaths().root, 'folders.json');
function knownFolders(): string[] {
  let saved: unknown = [];
  try { saved = JSON.parse(readFileSync(foldersFile(), 'utf8')); } catch {}
  const out = new Map<string, string>();
  for (const f of [...(Array.isArray(saved) ? saved : []), ...trustedFolders()]) {
    if (typeof f !== 'string') continue;
    try { const key=folderKey(f); if (!out.has(key) && statSync(f).isDirectory()) out.set(key, f); } catch {}
  }
  return [...out.values()];
}
function rememberFolder(folder: string) {
  let saved: unknown = [];
  try { saved = JSON.parse(readFileSync(foldersFile(), 'utf8')); } catch {}
  const unique = new Map<string, string>();
  for (const f of [folder, ...(Array.isArray(saved) ? saved : [])]) if (typeof f === 'string' && !unique.has(folderKey(f))) unique.set(folderKey(f), f);
  const list = [...unique.values()].slice(0, 100);
  mkdirSync(path.dirname(foldersFile()), { recursive: true }); writeFileAtomic(foldersFile(), JSON.stringify(list));
}
// "No folder": a session that is not about a project gets an empty folder of its own, made by Polygate in the user's home folder (where
// the user can find what the agent wrote), allowed at once because nothing in it can be project customization. These folders are left
// out of the recent folders and listed as "No folder" on the page.
export const scratchRoot = () => process.env.POLYGATE_AGENT_SCRATCH || path.join(os.homedir(), 'Polygate Agent');
function scratchFolder() {
  const stamp = new Date().toISOString().replace('T', ' ').replace(/:/g, '-').slice(0, 19);
  let folder = path.join(scratchRoot(), stamp);
  for (let n = 2; existsSync(folder); n++) folder = path.join(scratchRoot(), `${stamp} (${n})`);
  mkdirSync(folder, { recursive: true });
  grantTrust(folder, inspectTrust(folder).fingerprint);
  return folder;
}
const isScratch = (folder: string) => inside(folder, scratchRoot());
function requireTrust(folder: string) {
  const trust = inspectTrust(folder);
  if (!trust.trusted) throw new GatewayError('Trust this working folder before the agent works in it.', 409, 'agent_trust_required');
}
// The skills the engine offers in a folder, once they are exactly the engine's own plus Polygate's saved ones. A save reaches the
// engine through its file watch a moment later, and anything changed in the skills folder outside Polygate is written back first.
async function engineSkills(folder: string) {
  for (let attempt = 0; ; attempt++) {
    const listed = await engine('GET', `/api/skill?directory=${enc(folder)}`);
    const problems = skillProblems(Array.isArray(listed) ? listed : []);
    if (!problems.length) return listed as any[];
    if (attempt === 0) syncSkills();
    if (attempt >= 15) throw new GatewayError(`The agent engine's skills do not match Polygate's library: ${problems.join('; ')}. Restart the engine from Agent settings.`, 409, 'agent_skills');
    await new Promise(r => setTimeout(r, 200));
  }
}
const checkMode = (raw: unknown): Mode => { if (typeof raw === 'string' && raw in ENGINE_MODES) return raw as Mode; throw new GatewayError(`Unknown mode. Use one of: ${Object.keys(ENGINE_MODES).join(', ')}.`, 400, 'agent_mode'); };
const modeOf = (agent: string) => (Object.entries(ENGINE_MODES).find(([, m]) => m.agent === agent)?.[0] || '') as Mode | '';
// The engine names a session with a small model call, and a free model sometimes answers with a tag from its prompt
// ("<project_instructions>") or nothing useful: such a title is cleaned, or replaced by the session's date.
export function sessionTitle(raw: unknown, created?: number) {
  const clean = String(raw ?? '').replace(/<\/?[A-Za-z_][\w.-]*[^>]*>/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 120);
  return /[\p{L}\p{N}]/u.test(clean) ? clean : `Session ${created ? new Date(created).toLocaleString() : ''}`.trim();
}
const summary = (s: any) => ({ id: s.id, title: sessionTitle(s.title, s.time?.created), mode: modeOf(s.agent || ''), model: s.model?.id || '', effort: EFFORTS.includes(s.model?.variant) ? s.model.variant : '', folder: s.location?.directory || '', created: s.time?.created, tokens: s.tokens, cost: s.cost, outcome: s.outcome });
// Rules OpenCode saved through "always" (never sent by Polygate) would allow commands without asking in every session of the project.
async function clearSavedPermissions() {
  const found = await engine('GET', '/api/permission/saved'); const saved: any[] = Array.isArray(found) ? found : [];
  for (const s of saved) await engine('DELETE', `/api/permission/saved/${encodeURIComponent(s.id)}`);
  if (saved.length) logEvent('warn', 'agent', `Removed ${saved.length} permission rule(s) saved in the agent engine (${saved.map(s => `${s.action}: ${s.resource}`).join(', ')}); Polygate asks every time unless a session allows it`);
}
function checkEffort(entry: ReturnType<typeof agentModels>[number] | undefined, raw: unknown) {
  const effort = raw === undefined || raw === '' ? '' : String(raw);
  if (effort && !(entry?.efforts || []).includes(effort)) throw new GatewayError(entry?.reasoning ? `Effort is one of: ${EFFORTS.join(', ')}.` : 'That model does not take a reasoning effort.', 400, 'agent_effort');
  return effort;
}
async function createSession(b: any) {
  if (!engineConnection()) throw new GatewayError('Start the agent engine first.', 409, 'agent_engine_not_running');
  const mode = checkMode(b.mode); const model = String(b.model || '');
  if (mode === 'full' && b.confirmFull !== true) throw new GatewayError(FULL_CONSENT, 400, 'agent_full_consent');
  const folder = checkFolder(b.noFolder === true && !b.folder ? scratchFolder() : b.folder);
  await requireEngineModel(folder, model);
  const entry = agentModels().find(m => m.id === model); if (entry?.reason) throw new GatewayError(entry.reason, 400, 'agent_model');
  const effort = checkEffort(entry, b.effort);
  requireTrust(folder);
  await clearSavedPermissions();
  if (!isScratch(folder)) rememberFolder(folder);
  await watchFolder(folder);
  const title = String(b.title || '').trim().slice(0, 120) || `New session ${new Date().toLocaleString()}`;
  const info = await engine('POST', '/api/session', { title, agent: ENGINE_MODES[mode].agent, model: { providerID: 'polygate', id: model, ...(effort ? { variant: effort } : {}) }, location: { directory: folder } });
  const s = session(info.id, folder); s.mode = mode;
  if (mode === 'full') { s.fullEngine = engineConnection()?.url; logEvent('warn', 'agent', 'Agent session started with Full access'); }
  return summary(info);
}
const FULL_CONSENT = 'Full access needs explicit confirmation: commands can access your files, network and Polygate data with your account access.';
// The engine knows the models that were in the catalog when it started. One added since (a new provider, a refreshed catalog) is given to
// it first: its model list is written again and the engine reloads it, which takes a moment.
const engineHas = async (folder: string, model: string) => { const list = await engine('GET', `/api/model${q(folder)}`); return (Array.isArray(list) ? list : []).some((m: any) => m.providerID === 'polygate' && m.id === model); };
async function requireEngineModel(folder: string, model: string) {
  const entry=agentModels().find(m=>m.id===model);
  if(settings.chains?.some(c=>c.name===model)&&(!entry||!entry.usable))throw new GatewayError(entry?.reason||'This model chain is switched off. Choose an enabled chain or model.',400,'agent_model');
  if (await engineHas(folder, model)) return;
  if (agentModels().some(m => m.id === model)) {
    syncEngineModels();
    for (const end = Date.now() + 8000; Date.now() < end;) { await Bun.sleep(200); if (await engineHas(folder, model)) return; }
  }
  throw new GatewayError('The agent engine does not have that model. Pick one from the list, or resync the models.', 400, 'agent_model');
}
// A session this process has not seen yet (Polygate restarted): its folder comes from the engine.
async function known(id: unknown, waitForRecording = true) {
  const sid = String(id || ''); if (!sid) throw new GatewayError('Which session?', 400);
  const info = await engine('GET', `/api/session/${encodeURIComponent(sid)}`);
  const folder = info?.location?.directory || ''; const out = session(sid, folder);out.parent=info.parentID;
  if(!out.mode)out.mode = modeOf(info?.agent || '') || 'ask';
  if (out.mode === 'full'&&out.fullEngine!==engineConnection()?.url) { out.mode = 'ask';out.fullEngine=undefined; await engine('POST', `/api/session/${enc(sid)}/agent`, { agent: ENGINE_MODES.ask.agent }); }
  if (folder) await watchFolder(folder);
  const epochs = new Map([...sessions.values()].map(s => [s.id, s.executionEpoch]));
  const [active,pending]=await Promise.all([engine('GET','/api/session/active'),engine('GET',`/api/session/${enc(sid)}/permission`)]);
  for(const other of sessions.values())if(sameFolder(other.folder,folder)&&epochs.get(other.id)===other.executionEpoch)other.busy=!!active?.[other.id];
  const waiting=Array.isArray(pending)?pending:[];out.pending=new Map(waiting.map((d:any)=>[d.id,{id:d.id,action:d.action,resources:d.resources||[],note:noteFor(d.action,d.resources||[]),input:d.metadata?.input}]));
  // Reading/cancelling a session must remain possible when a completion needs manual reconciliation.
  if(out.recording||out.completions.length||out.pendingDirty||out.pendingError) {
    const recording = recordTurn(out).catch(err=>logEvent('warn','agent',`Turn recording is still pending: ${err?.message||err}`));
    if(waitForRecording)await recording;
  }
  if (!out.busy && !out.sending && !out.undoing && !out.recording && (out.backup || out.turnMessage || out.stepFiles.size) && (interruptedTurns.has(out.id)||out.unsafeTurn === 'gap')) {
    // A lost terminal event must not let the next execution inherit the crashed turn's identity or tool state.
    out.toolNames.clear(); out.toolFiles.clear(); out.toolBefore?.clear();
    try { captureTurnCompletion(out); } catch(err) { if(waitForRecording)throw err; }
    const recording = recordTurn(out).catch(err=>logEvent('warn','agent',`Interrupted turn recording is pending: ${err?.message||err}`));
    if(waitForRecording)await recording;
  }
  if(out.recovering||(!out.busy&&!out.undoing&&!out.recording&&!out.completions.length&&!out.pendingError)) {
    const recovery = recoverUndo(out);
    if(waitForRecording)await recovery;
    else await recovery.catch(err=>logEvent('warn','agent',`Undo recovery is pending: ${err?.message||err}`));
  }
  return out;
}

export async function agentApi(req: IncomingMessage, res: ServerResponse, pathname: string, readJson: (req: IncomingMessage, max?: number) => Promise<any>, json: (res: ServerResponse, status: number, body: unknown) => void) {
  const method = req.method; const url = new URL(req.url || '/', 'http://x');
  if(pathname==='/admin/agent/session/forms'&&method==='GET'){
    const s=await known(url.searchParams.get('id'),false);return json(res,200,{forms:await engine('GET',`/api/session/${enc(s.id)}/form`)});
  }
  if(pathname==='/admin/agent/session/form'&&method==='POST'){
    const b=await readJson(req),s=await known(b.id,false);const form=String(b.form||'');
    if(!/^frm_[A-Za-z0-9_-]+$/.test(form))throw new GatewayError('Choose a pending question.',400);
    if(b.cancel===true)await engine('DELETE',`/api/session/${enc(s.id)}/form/${enc(form)}`);
    else{requireTrust(s.folder);if(!b.answer||typeof b.answer!=='object'||Array.isArray(b.answer))throw new GatewayError('Answer the question fields.',400);await engine('POST',`/api/session/${enc(s.id)}/form/${enc(form)}/reply`,{answer:b.answer});}
    return json(res,200,{ok:true});
  }
  if (pathname === '/admin/agent/trust' && method === 'GET') return json(res, 200, inspectTrust(checkFolder(url.searchParams.get('folder'))));
  if (pathname === '/admin/agent/trust/allow' && method === 'POST') { const b = await readJson(req), folder = checkFolder(b.folder); try { const out = grantTrust(folder, String(b.fingerprint || '')); rememberFolder(folder); return json(res, 200, out); } catch (e: any) { throw new GatewayError(e.message, 409, 'agent_trust_changed'); } }
  if (pathname === '/admin/agent/trust/revoke' && method === 'POST') { const b = await readJson(req), folder = checkFolder(b.folder); revokeTrust(folder); for (const s of sessions.values()) if (sameFolder(s.folder, folder)) { stopTerminal(s.id); s.allowed.clear(); s.paused = 'Working folder consent was revoked. Trust the folder again before continuing.'; setAgentPause(s.id, s.paused); if (s.mode === 'full') expireFull(s); await engine('POST', `/api/session/${enc(s.id)}/interrupt`).catch(() => {}); publish(s.id, { type: 'agent.paused', data: { sessionID: s.id, message: s.paused } }); } return json(res, 200, { ok: true }); }
  // The folders sessions can be started in (and listed from), with whether the agent may work in each now.
  if (pathname === '/admin/agent/folders' && method === 'GET') return json(res, 200, { folders: knownFolders().filter(f => !isScratch(f)).map(folder => ({ folder, trusted: inspectTrust(folder).trusted })), scratch: scratchRoot() });
  if (pathname === '/admin/agent/session/git' && method === 'POST') {
    const b = await readJson(req), s = await known(b.id); requireTrust(s.folder);
    if (b.confirm !== true) throw new GatewayError('Confirm Git inspection first: repository clean filters may run with your account access.', 400, 'agent_git_consent');
    if (b.file !== undefined && typeof b.file !== 'string') throw new GatewayError('Choose a valid file.', 400);
    try { return json(res, 200, desktopHost===undefined ? await inspectGit(s.folder,b.file) : await inspectNativeGit(desktopHost,s.folder,b.file)); }
    catch (e: any) { throw new GatewayError(e.message, 409, 'agent_git_inspection'); }
  }
  if (pathname === '/admin/agent/session/terminal' && method === 'GET') { const s=await known(url.searchParams.get('id'),false); return json(res,200,{terminal:terminalState(s.id)}); }
  if (pathname.startsWith('/admin/agent/session/terminal/') && method === 'POST') {
    const b=await readJson(req),s=await known(b.id,pathname.endsWith('/run'));
    if(pathname.endsWith('/stop'))return json(res,200,{terminal:stopTerminal(s.id)});
    if(pathname.endsWith('/clear')){clearTerminal(s.id);return json(res,200,{terminal:null});}
    if(!pathname.endsWith('/run'))throw new GatewayError('Endpoint not found',404);
    requireTrust(s.folder);
    if(b.confirm!==true)throw new GatewayError('Confirm this terminal command first. It runs with your account access, outside the Agent permission mode.',400,'agent_terminal_consent');
    const active=await activeInFolder(s.folder);
    if(s.busy||s.sending||s.undoing||s.recording||s.completions.length||s.pendingError||folderConflict(s)||active.length)throw new GatewayError('Wait for agents in this folder to finish or stop them before running a terminal command.',409,'agent_busy');
    for(const other of sessions.values())if(other.backup&&foldersOverlap(other.folder,s.folder)){other.unsafeTurn=other.unsafeTurn||'busy';persistPending(other);}
    try{return json(res,200,{terminal:startTerminal(s.id,s.folder,String(b.command||''))});}catch(e:any){throw new GatewayError(e.message,409,'agent_terminal');}
  }
  // The system prompt and skills for every folder, with the engine's own skills (only while it runs: they come from the engine).
  if (pathname === '/admin/agent/library' && method === 'GET') {
    const builtin = engineConnection() ? (await engine('GET', `/api/skill?directory=${enc(enginePaths().home)}`).catch(() => []) as any[]).filter(isBuiltinSkill).map(k => ({ id: k.id, name: k.name, description: k.description || '' })) : [];
    return json(res, 200, { ...agentLibrary(), builtin });
  }
  if (pathname === '/admin/agent/library' && method === 'POST') {
    const b = await readJson(req, 400000);
    if (b.confirm !== true) throw new GatewayError('Confirm changes to the Agent system prompt and skills.', 400, 'agent_library_consent');
    try { return json(res, 200, saveAgentLibrary(b)); } catch (e: any) { throw new GatewayError(e.message, 409, 'agent_library'); }
  }
  // What the message box offers after "/": skills to attach (Polygate's and the engine's own) and, in an allowed folder, its templates.
  if (pathname === '/admin/agent/skills' && method === 'GET') {
    const folder = url.searchParams.get('folder') || '';
    const saved = agentLibrary().skills;
    // The skills are the same in every folder, so the engine is asked in its own home rather than in a folder not yet allowed.
    const listed = engineConnection() ? await engineSkills(enginePaths().home) : [];
    const skills = listed.map(k => { const own = saved.find(s => s.id === k.id); return { id: k.id, name: k.name, description: k.description || '', auto: k.autoinvoke !== false && !!k.description, source: own ? 'polygate' : 'builtin' }; });
    let templates: any[] = [];
    if (folder && existsSync(folder) && inspectTrust(folder).trusted) templates = projectPreferences(folder).templates;
    return json(res, 200, { running: !!engineConnection(), skills, templates });
  }
  if (pathname === '/admin/agent/mcp' && method === 'GET') return json(res, 200, agentMcpCatalog());
  if (pathname === '/admin/agent/mcp' && method === 'POST') {
    const b = await readJson(req);
    if (engineConnection() || ['starting', 'restarting', 'stopping'].includes(engineStatus().state)) throw new GatewayError('Stop the agent engine before changing shared MCP tools. Other clients are not affected.', 409, 'agent_mcp_busy');
    saveAgentMcpSelection(b.tools);
    for (const s of sessions.values()) s.allowed.clear();
    return json(res, 200, agentMcpCatalog());
  }
  // The engine's model list, written again from the catalog now (Resync in the model picker).
  if (pathname === '/admin/agent/models/sync' && method === 'POST') { await readJson(req); return json(res, 200, { ok: true, models: syncEngineModels() }); }
  if (pathname === '/admin/agent/models' && method === 'GET') return json(res, 200, { models: agentModels(), modes: Object.fromEntries(Object.entries(ENGINE_MODES).map(([k, m]) => [k, m.description])) });
  // One folder's sessions, or (no folder) every session in every folder the agent has worked in, newest first.
  if (pathname === '/admin/agent/sessions' && method === 'GET') {
    const one = url.searchParams.get('folder');
    // A folder whose list cannot be read is reported, never turned into an empty list: the page would take its sessions for deleted.
    let failed = 0;
    const lists = await Promise.all((one ? [checkFolder(one)] : knownFolders()).map(folder => one ? engine('GET', `/api/session${q(folder)}`) : engine('GET', `/api/session${q(folder)}`).catch(() => { failed++; return []; })));
    const seen = new Set<string>();
    const all = lists.flatMap(list => Array.isArray(list) ? list : []).filter((s: any) => s?.id && !seen.has(s.id) && seen.add(s.id));
    return json(res, 200, { sessions: all.filter((s:any)=>!s.parentID).map(summary).sort((a, b) => (b.created || 0) - (a.created || 0)), ...(failed ? { failed } : {}) });
  }
  if (pathname === '/admin/agent/session/delete' && method === 'POST') {
    const s = await known((await readJson(req)).id);
    if(terminalState(s.id)?.running)throw new GatewayError('Stop the terminal before deleting this session.',409,'agent_terminal_busy');
    if (s.busy || s.sending || s.undoing || s.recording || s.completions.length || s.pendingError) throw new GatewayError('Stop the agent and finish recording before deleting this session.', 409, 'agent_busy');
    if(existsSync(journalFile(s.id)))throw new GatewayError('Resolve the saved Undo transaction before deleting this session. Its recovery information was left untouched.',409,'agent_undo_recovery');
    await engine('DELETE', `/api/session/${enc(s.id)}`);
    // Polygate's own records of it go too: its turns (and their undo), a waiting backup and a pause.
    sessions.delete(s.id); setAgentPause(s.id);
    for (const f of [turnsFile(s.id), pendingFile(s.id)]) { try { unlinkSync(f); } catch {} }
    pruneAgentBackups(true);
    publish(s.id, { type: 'agent.deleted', data: { sessionID: s.id } });
    eventJournals.delete(s.id);
    logEvent('info', 'agent', 'Agent session deleted');
    return json(res, 200, { ok: true });
  }
  if (pathname === '/admin/agent/session/create' && method === 'POST') return json(res, 200, await createSession(await readJson(req)));
  if (pathname === '/admin/agent/session' && method === 'GET') {
    const s = await known(url.searchParams.get('id'),false);
    const before = eventJournal(s.id).seq, streamBefore = { ...streamStates.get(folderKey(s.folder)) };
    // inbox: messages the engine holds and has not handed to the agent yet (queued ones show above the message box). Only user messages.
    const [info, messages, inbox] = await Promise.all([engine('GET', `/api/session/${encodeURIComponent(s.id)}`), history(s.id), engine('GET', `/api/session/${enc(s.id)}/inbox`).catch(() => [])]);
    const active = await engine('GET', '/api/session/active');
    const after = eventJournal(s.id).seq, stream = streamStates.get(folderKey(s.folder));
    // These are controller capture boundaries, NOT an engine history watermark.
    const reconnect = { epoch: eventEpoch, before, after, stream: stream?.generation || 0, connected: !!stream?.connected, interrupted: !streamBefore.connected || !stream?.connected || streamBefore.generation !== stream?.generation };
    return json(res, 200, { session: { ...summary(info), mode: s.mode || modeOf(info?.agent || '') }, messages: messages || [], inbox: Array.isArray(inbox) ? inbox.filter((x: any) => x?.type === 'user') : [], pending: [...s.pending.values()], recording: s.completions.filter(c=>!c.message).map(c=>({id:c.id,at:c.at,files:c.files.map(f=>f.file)})), paused: s.paused || '', busy: !!active?.[s.id], usage: await readUsage('agent',s.id,()=>sessionUsage(s.id)), reconnect });
  }
  // A message waiting in the queue: taken back (it never reaches the agent), or sent to the agent now as steering.
  if ((pathname === '/admin/agent/session/inbox/cancel' || pathname === '/admin/agent/session/inbox/steer') && method === 'POST') {
    const b = await readJson(req); const s = await known(b.id,!pathname.endsWith('/cancel')); const inbox = String(b.inbox || '');
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(inbox)) throw new GatewayError('Name the queued message.', 400, 'agent_inbox');
    const route = `/api/session/${enc(s.id)}/inbox/${enc(inbox)}`;
    if (pathname.endsWith('/cancel')) await engine('DELETE', route);
    else { requireTrust(s.folder); await engine('PATCH', route, { delivery: 'steer' }); }
    return json(res, 200, { ok: true });
  }
  if(pathname==='/admin/agent/session/children'&&method==='GET'){
    const parent=await known(url.searchParams.get('id'),false);requireTrust(parent.folder);
    const active=await engine('GET','/api/session/active');
    const childID=url.searchParams.get('child');
    const verified=async(id:string)=>{const info=await engine('GET',`/api/session/${enc(id)}`);if(info.parentID!==parent.id||folderKey(info.location?.directory||'')!==folderKey(parent.folder))throw new GatewayError('That is not a child of this session in the same working folder.',403,'agent_child');return info;};
    if(childID){const info=await verified(childID);return json(res,200,{session:{...summary(info),parentID:info.parentID},messages:await history(childID),pending:[...(sessions.get(childID)?.pending.values()||[])],busy:!!active?.[childID]});}
    const page=await engine('GET',`/api/session?parentID=${enc(parent.id)}&directory=${enc(parent.folder)}&limit=100`,undefined,true);
    const list=Array.isArray(page?.data)?page.data:[];
    return json(res,200,{children:list.filter((c:any)=>c.parentID===parent.id&&folderKey(c.location?.directory||'')===folderKey(parent.folder)).map((c:any)=>({...summary(c),parentID:parent.id,busy:!!active?.[c.id],pending:sessions.get(c.id)?.pending.size||0})),more:!!page?.cursor?.next});
  }
  if (pathname === '/admin/agent/session/project' && method === 'GET') {
    const s=await known(url.searchParams.get('id'),false);requireTrust(s.folder);
    return json(res,200,{...projectPreferences(s.folder),sources:projectSources(s.folder)});
  }
  if (pathname === '/admin/agent/session/project/source' && method === 'POST') {
    const b=await readJson(req),s=await known(b.id);requireTrust(s.folder);
    try{return json(res,200,readProjectSource(s.folder,String(b.path||''),String(b.hash||'')));}catch(e:any){throw new GatewayError(e.message,409,'agent_project_changed');}
  }
  if (pathname === '/admin/agent/session/project' && method === 'POST') {
    const b=await readJson(req,200000),s=await known(b.id);requireTrust(s.folder);
    if(b.confirm!==true)throw new GatewayError('Confirm changes to this folder’s Agent instructions and templates.',400,'agent_project_consent');
    if(s.busy||s.sending||s.undoing||s.recording||terminalInFolder(s.folder)||folderConflict(s))throw new GatewayError('Wait for this folder to be idle before saving project preferences.',409,'agent_busy');
    try{return json(res,200,{...saveProjectPreferences(s.folder,b),sources:projectSources(s.folder)});}catch(e:any){throw new GatewayError(e.message,409,'agent_project');}
  }
  if (pathname === '/admin/agent/session/prompt' && method === 'POST') {
    const b = await readJson(req, 16 * 1024 * 1024); const s = await known(b.id); const text = String(b.text || '');
    if(terminalInFolder(s.folder))throw new GatewayError('Stop the terminal command in this folder or wait for it to finish before sending an agent message.',409,'agent_terminal_busy');
    let files; try { files = agentFiles(b.files); } catch (e: any) { throw new GatewayError(e.message, 400, 'agent_attachment'); }
    if (Buffer.byteLength(text) > 1024 * 1024) throw new GatewayError('Message text exceeds 1 MiB.', 413, 'request_too_large');
    // While the agent works, a message steers it (taken in at its next step) or waits in the queue for the end of the turn.
    const delivery = b.delivery === 'queue' ? 'queue' : 'steer';
    const picked = b.skills === undefined ? [] : b.skills;
    if (!Array.isArray(picked) || picked.length > 10 || picked.some((k: unknown) => typeof k !== 'string') || new Set(picked).size !== picked.length) throw new GatewayError('Attach up to 10 different skills.', 400, 'agent_skill');
    if (!text.trim() && !files.length && !picked.length) throw new GatewayError('Write a message or attach a file first.', 400);
    requireTrust(s.folder);
    if (s.undoing || s.sending) throw new GatewayError('Wait for the current action to finish before sending another message.', 409, 'agent_busy');
    s.sending = true;
    try {
    await recordTurn(s);
    if(existsSync(journalFile(s.id)))throw new GatewayError('Resolve the interrupted Undo before sending more work. Reconnect when the engine is idle to recover it safely.',409,'agent_undo_recovery');
    if([...sessions.values()].some(x=>x.id!==s.id&&foldersOverlap(x.folder,s.folder)&&(x.undoing||x.sending||x.recording)))throw new GatewayError('Another session in this folder is changing a backup boundary. Wait for it to finish.',409,'agent_busy');
    if(!s.busy)s.unsafeTurn=undefined;
    invalidateOverlappingBackups(s);
    // A restarted engine may have captured an incomplete catalog. Restore this session's pin before enqueueing any work.
    const pinned = await engine('GET', `/api/session/${enc(s.id)}`);
    const pinnedId = pinned?.model?.modelID || pinned?.model?.id;
    if (pinnedId) {
      const saved = models.get(pinnedId);
      if (saved?.state === 'unavailable' && saved.error === 'Absent from latest provider catalog') {
        await discover().catch(() => {});
        if (models.get(pinnedId)?.state === 'unavailable' && settings.providers.some(p => p.id === saved.providerId && p.enabled && p.kind === 'openai')) {
          const { probeModel } = await import('./gateway'); await probeModel(pinnedId);
        }
      }
      await requireEngineModel(s.folder, pinnedId);
    }
    await requireSharedMcp(s.folder);
    // Skills the user attached, by the names the engine has for them; only skills it offers from Polygate's library or its own.
    const offered = picked.length ? await engineSkills(s.folder) : [];
    const skills = picked.map((id: string) => { const k = offered.find(x => x.id === id); if (!k) throw new GatewayError(`The skill ${id} is not available. Refresh the skill list.`, 409, 'agent_skill'); return { id: k.id, name: k.name }; });
    // Apply reviewed plain-text preferences as API-managed entries, never by enabling repository config/plugins: the system prompt
    // from Agent settings for every folder, then this folder's own instructions.
    const entries: [string, string, string][] = [['polygate-global', agentLibrary().instructions, 'Polygate Agent system prompt'], ['polygate-project', projectPreferences(s.folder).instructions, 'Polygate project preferences']];
    for (const [key, value, source] of entries) {
      const entry = `/api/experimental/session/${enc(s.id)}/instructions/entries/${key}`;
      if (value.trim()) await engine('PUT', entry, { value: { text: value, source } }); else await engine('DELETE', entry);
    }
    // Folder copies (for Undo) are opt-in; unbacked completions retain hashes, not raw file contents.
    if(s.busy)s.unsafeTurn=s.unsafeTurn||'busy';
    const boundary = s.executionEpoch;
    let prepared: Backup | undefined;
    if (!s.busy && settings.agentBackups === true) {
      prepared = await captureBackup(s.folder);
    }
    const overlapping = await activeInFolder(s.folder);
    if(s.undoing||s.recording||s.completions.length||terminalInFolder(s.folder)||[...sessions.values()].some(x=>x.id!==s.id&&foldersOverlap(x.folder,s.folder)&&(x.undoing||x.sending||x.recording)))throw new GatewayError('Another action changed the backup boundary. Wait for it to finish before sending.',409,'agent_busy');
    if(overlapping.some(id=>id!==s.id)||boundary!==s.executionEpoch)s.unsafeTurn=s.unsafeTurn||'busy';
    invalidateOverlappingBackups(s);
    // limited: the folder is bigger than one backup covers, so the page says that some changes cannot be undone from Polygate.
    const attachments = engineFiles(files);
    requireTrust(s.folder);
    if (!s.busy && !overlapping.includes(s.id) && boundary === s.executionEpoch) s.backup = prepared;
    persistPending(s);
    s.retries = 0; s.paused = undefined; setAgentPause(s.id);
    return json(res, 200, { ok: true, message: await engine('POST', `/api/session/${encodeURIComponent(s.id)}/prompt`, { text, delivery, ...(attachments.length ? { files: attachments } : {}), ...(skills.length ? { skills } : {}) }), ...(s.backup?.limited ? { limited: true } : {}) });
    } finally { s.sending = false; }
  }
  if (pathname === '/admin/agent/session/approve' && method === 'POST') {
    const b = await readJson(req); const s = await known(b.id); const decision = String(b.decision || '');
    if (!['once', 'session', 'project', 'deny'].includes(decision)) throw new GatewayError('Answer once, session, project or deny.', 400, 'agent_decision');
    const p = s.pending.get(String(b.request || '')); if (!p) throw new GatewayError('That request is no longer waiting for an answer.', 404, 'agent_request_gone');
    if (p.action.startsWith('polygate_shared_') && ['session', 'project'].includes(decision)) throw new GatewayError('MCP tool calls can be allowed once or denied. Use Full access explicitly if you want automatic calls.', 400);
    if (decision !== 'deny') requireTrust(s.folder);
    if (s.mode === 'plan' && (['shell', 'edit', 'subagent'].includes(p.action) || p.action.startsWith('polygate_shared_')) && decision !== 'deny') throw new GatewayError('Leave Plan mode before approving changes, commands or MCP calls.', 409, 'agent_plan');
    if (decision === 'deny') { await reply(s.id, p.id, 'reject', typeof b.message === 'string' ? b.message.slice(0, 2000) : undefined); s.pending.delete(p.id); return json(res, 200, { ok: true }); }
    await reply(s.id, p.id, 'once');
    s.pending.delete(p.id);
    // The rule is saved only after the engine took this approval, so a failed answer never leaves a permanent allow rule behind. The two
    // outcomes are reported apart: the request was approved even when its rule could not be saved.
    if (decision === 'project') { try { saveProjectRule(s.folder, p.action, p.resources, 'allow'); } catch (err: any) { return json(res, 200, { ok: true, ruleSaved: false, warning: `Approved this time, but the project rule could not be saved: ${err?.message || err}` }); } }
    if (decision === 'session') {
      // Allowed again in this session without asking, for exactly this action and target; other requests of the same kind waiting now go too.
      const key = keyOf(p.action, p.resources); s.allowed.add(key);
      for (const other of [...s.pending.values()]) if (keyOf(other.action, other.resources) === key) {
        s.pending.delete(other.id);
        try { await reply(s.id, other.id, 'once'); publish(s.id, { type: 'agent.approval.auto', data: { sessionID: s.id, requestID: other.id, action: other.action, resources: other.resources } }); }
        catch { /* sibling request already expired or answered */ }
      }
    }
    return json(res, 200, { ok: true });
  }
  if (pathname === '/admin/agent/session/changes' && method === 'GET') { const s = await known(url.searchParams.get('id')); await recordTurn(s); return json(res, 200, { turns: loadTurns(s).map(publicTurn) }); }
  if(pathname==='/admin/agent/session/recording/resolve'&&method==='POST'){
    const b=await readJson(req),s=await known(b.id,false);
    if(b.confirm!==true)throw new GatewayError('Confirm which message these captured changes belong to. Their original bytes are kept, but Undo will remain unavailable.',400,'agent_recording_consent');
    const active=await activeInFolder(s.folder);
    if(s.busy||s.sending||s.undoing||s.recording||folderConflict(s)||terminalInFolder(s.folder)||active.length||existsSync(journalFile(s.id)))throw new GatewayError('Stop work and resolve any saved Undo transaction before reconciling captured changes.',409,'agent_busy');
    const completion=s.completions.find(c=>c.id===b.completion&&!c.message);
    if(!completion)throw new GatewayError('That unidentified completion is no longer pending.',409,'agent_recording_pending');
    s.undoing=true;
    try{
    if(!(await history(s.id)).some(m=>m.id===b.message&&m.type==='user'))throw new GatewayError('Choose an existing user message in this conversation.',400,'agent_recording_pending');
    completion.message=b.message;completion.noBackup='gap';
    // A user-supplied association resolves the queue, never reconstructs a trusted execution boundary.
    persistPending(s);await recordTurn(s);
    return json(res,200,{ok:true});
    }finally{s.undoing=false;}
  }
  if (pathname === '/admin/agent/session/undo' && method === 'POST') {
    const b = await readJson(req); const s = await known(b.id); const out = await undoTurn(s, String(b.message || ''));
    if (out.conflicts) return json(res, 409, { error: { type: 'agent_undo_conflict', message: `Nothing was undone. ${out.conflicts.map(c => `${c.file}: ${c.reason}`).join(' ')} Undoing would overwrite that.` }, conflicts: out.conflicts });
    return json(res, 200, { ok: true, files: out.files, merged: out.merged });
  }
  // Another model for a session, typically one that is paused because its model keeps failing. Same checks as a new session.
  if (pathname === '/admin/agent/session/model' && method === 'POST') {
    const b = await readJson(req); const s = await known(b.id); const model = String(b.model || '');
    const entry = agentModels().find(m => m.id === model);
    if (!entry) throw new GatewayError('The agent cannot use that model: it is unknown, cannot call tools, or its provider is switched off.', 400, 'agent_model');
    if (entry.reason) throw new GatewayError(entry.reason, 400, 'agent_model');
    const effort = checkEffort(entry, b.effort);
    await requireEngineModel(s.folder, model);
    await engine('POST', `/api/session/${enc(s.id)}/model`, { model: { providerID: 'polygate', id: model, ...(effort ? { variant: effort } : {}) } });
    s.paused = undefined; setAgentPause(s.id); s.retries = 0; return json(res, 200, { ok: true });
  }
  if (pathname === '/admin/agent/session/rename' && method === 'POST') {
    const b = await readJson(req); const s = await known(b.id); const title = String(b.title || '').trim().slice(0, 120);
    if (!title) throw new GatewayError('Give the session a name.', 400);
    await engine('PATCH', `/api/session/${enc(s.id)}`, { title }); return json(res, 200, { ok: true, title });
  }
  if (pathname === '/admin/agent/session/cancel' && method === 'POST') { const s = await known((await readJson(req)).id,false); await engine('POST', `/api/session/${encodeURIComponent(s.id)}/interrupt`); return json(res, 200, { ok: true }); }
  if (pathname === '/admin/agent/session/mode' && method === 'POST') {
    const b = await readJson(req); const mode = checkMode(b.mode); const s = await known(b.id);
    requireTrust(s.folder);
    if (s.busy || s.sending || s.undoing || s.pending.size) throw new GatewayError('Stop the turn and resolve pending approvals before changing mode.', 409, 'agent_busy');
    if (mode === 'full' && b.confirmFull !== true) throw new GatewayError(FULL_CONSENT, 400, 'agent_full_consent');
    await engine('POST', `/api/session/${encodeURIComponent(s.id)}/agent`, { agent: ENGINE_MODES[mode].agent });
    // Full access belongs to this engine run: it stays until the mode is changed, and ends when the app or the engine restarts. No time limit.
    s.fullEngine = mode === 'full' ? engineConnection()?.url : undefined; s.allowed.clear(); s.mode = mode;
    publish(s.id, { type: 'agent.mode', data: { sessionID: s.id, mode } });
    return json(res, 200, { ok: true, mode });
  }
  if (pathname === '/admin/agent/rules' && method === 'GET') { const s = await known(url.searchParams.get('id'),false); return json(res, 200, { rules: projectRules(s.folder), inspections: inspectionCommands() }); }
  if (pathname === '/admin/agent/rules/remove' && method === 'POST') { const b = await readJson(req), s = await known(b.id); removeProjectRule(s.folder, String(b.rule || '')); return json(res, 200, { ok: true }); }
  if (pathname === '/admin/agent/events' && method === 'GET') {
    let closed = !!req.destroyed || !!res.destroyed;
    let cleanup = () => { closed = true; };
    const close = () => cleanup();
    req.once('close', close); res.once?.('close', close);
    const s = await known(url.searchParams.get('id'),false);
    if(closed || req.destroyed || res.destroyed)return;
    res.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8', 'cache-control': 'no-store', connection: 'keep-alive', 'x-accel-buffering': 'no' });
    const journal = eventJournal(s.id), last = String(req.headers['last-event-id'] || ''), split = last.lastIndexOf(':'), epoch = last.slice(0, split), seq = Number(last.slice(split + 1));
    const replay = !!last && epoch === eventEpoch && Number.isSafeInteger(seq) && seq >= 0 && seq <= journal.seq && seq >= (journal.entries[0]?.seq ?? journal.seq + 1) - 1;
    // Replay and listener registration are synchronous: capture cannot fall into a subscription gap.
    if (replay) { for (const entry of journal.entries) if (entry.seq > seq) res.write(entry.text); }
    else res.write(`data: ${JSON.stringify({ type: 'agent.replay', data: { reset: true, epoch: eventEpoch, seq: journal.seq } })}\n\n`);
    // What the page needs after it (re)connects: approvals still waiting and whether the session is paused.
    res.write(`data: ${JSON.stringify({ type: 'agent.state', data: { sessionID: s.id, pending: [...s.pending.values()], paused: s.paused || '', busy: !!s.busy } })}\n\n`);
    if(closed || req.destroyed || res.destroyed)return;
    const set = listeners.get(s.id) || new Set(); set.add(res); listeners.set(s.id, set);
    const ping = setInterval(() => { try { res.write(': ping\n\n'); } catch { /* closed */ } }, 15000);
    cleanup = () => { closed = true; clearInterval(ping); set.delete(res); if (!set.size) listeners.delete(s.id); req.removeListener('close',close);res.removeListener?.('close',close); };
    return;
  }
  throw new GatewayError('Admin endpoint not found', 404);
}
// Called when the gateway stops: the folder streams end with it.
export function stopAgent() { stopAllTerminals(); for (const s of sessions.values()) { if (s.mode === 'full') { s.mode = 'ask'; s.fullEngine = undefined; } s.allowed.clear(); } for (const f of folders.values()) f.abort.abort(); folders.clear(); }
