import type { Settings } from '../types';

// Keep in sync with native/src/storage/retired.rs, including on backup import.
export function retireWorkspace(settings: Settings) {
  const saved = settings as Settings & Record<string, unknown>;
  for (const field of ['agent','agentBackups','agentFreeAllowDrift','agentMaxSteps']) delete saved[field];
  if (saved.mcp && typeof saved.mcp === 'object') delete (saved.mcp as Record<string,unknown>).agentTools;
  if (Array.isArray(saved.keys)) saved.keys = saved.keys.filter(key => {
    if ((key as {agent?:boolean})?.agent !== true) return true;
    if (key.id === saved.defaultKeyId) delete saved.defaultKeyId;
    return false;
  });
  return settings;
}
