import { checklistPolicy, settings } from './state';
import { agentRecoveryItemsPolicy } from './checklist-policy';
import { keyProblem } from './plan';
import type { CheckItem } from './checklist';
import { plainError } from './plain-error';
import { enginePaths } from './agent-engine';
import { mkdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { writeFileAtomic } from './state';
const pauseFile = () => path.join(enginePaths().root, 'paused.json');
export function pausedAgents(): { id: string; paused: string }[] {
  try { const data = JSON.parse(readFileSync(pauseFile(), 'utf8')); return Array.isArray(data) ? data.filter(s => typeof s?.id === 'string' && typeof s.paused === 'string').slice(-100) : []; } catch { return []; }
}
export function setAgentPause(id: string, message?: string) {
  const items = pausedAgents().filter(s => s.id !== id);
  if (message) items.push({ id: id.slice(0, 100), paused: message.slice(0, 2000) });
  const file = pauseFile(); mkdirSync(path.dirname(file), { recursive: true }); writeFileAtomic(file, JSON.stringify(items.slice(-100)));
}

export function agentRecoveryItems(engine: { state: string; installed: boolean; message: string }, sessions: { id: string; paused?: string }[]): CheckItem[] {
  const key = settings.keys.find(k => k.agent), why = key ? keyProblem(key) : 'it is missing';
  return agentRecoveryItemsPolicy({
    desktop: process.env.POLYGATE_DESKTOP === '1',
    engine_state: engine.state,
    engine_installed: engine.installed,
    engine_message: engine.message,
    agent_key_problem: why,
    paused_sessions: sessions.filter(s => s.paused).map(s => ({ id: s.id, detail: plainError(s.paused) })),
  }, checklistPolicy);
}
