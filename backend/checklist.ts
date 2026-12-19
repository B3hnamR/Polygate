import { checklistPolicy, settings } from './state';
import { routeForProvider, providerRoutes, spreadRoutes } from './transport';
import { catalogProblems } from './providers';
import { engineMode, warpTarget } from './warp';
import { keyProblem } from './plan';
import { modelAllowed } from './keys';
import { resetTime } from './exhaustion';
import type { Model, Provider } from './types';
import { engineStatus } from './agent-engine';
import { pausedAgents } from './agent-recovery';
import { evaluateChecklistPolicy } from './checklist-policy';
import { plainError } from './plain-error';

// The things that stop requests or hurt some of them, each with what it means and where to fix it. It is worked out from the current state on every
// look, so an item stays until its cause is gone, and it comes back after a restart if the cause does. Nothing here changes a setting: a fix is a
// button the user presses, and only ones that retry or refresh (never ones that switch something on, such as Direct) are offered as buttons.
export type Fix = { label: string; endpoint: string; body?: Record<string, unknown> };
export type CheckItem = { id: string; severity: 'blocking' | 'warning'; title: string; detail: string; page: 'Providers' | 'Models' | 'Settings' | 'Routing' | 'WARP' | 'Agent'; fix?: Fix };
const clock = (t: number) => new Date(t).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

export function checklist(ctx: { providers: Provider[]; known: Model[]; usable: Model[]; starting: boolean }): CheckItem[] {
  const now = Date.now();
  const { providers, known, usable, starting } = ctx;
  const firstBackLabel = known.length && !usable.length ? clock(Math.min(...known.map(m => m.cooldownUntil))) : '';
  const keys = settings.keys;
  const usableKeys = keys.filter(k => !keyProblem(k, now));
  const allKeyReasons = !usableKeys.length ? keys.map(k => `"${k.name}" ${keyProblem(k, now)}`).join('; ') : '';
  const keyIssues = usableKeys.length
    ? keys.flatMap(k => {
        // A key that is switched off was switched off on purpose. One that ran out or expired is worth saying, while another key still works.
        const reason = k.expiresAt && k.expiresAt <= now ? 'has expired' : k.budget && (k.used || 0) >= k.budget ? 'has used up its token budget' : '';
        return reason ? [{ id: k.id, name: k.name, reason }] : [];
      })
    : [];
  let routeReason = ''; let anyRouted = false; let anyAllowedModel = false;
  if (usable.length) {
    // A valid key, model and route must work together. Preview every eligible model, without advancing either route rotation.
    outer: for (const p of providers) for (const m of usable) {
      if (m.providerId !== p.id || (usableKeys.length && !usableKeys.some(k => modelAllowed(k, m.id) && (!k.agent || m.tools === true)))) continue;
      anyAllowedModel = true;
      try { routeForProvider(p, m.id, true); anyRouted = true; break outer; } catch (e: any) { routeReason ||= String(e?.message || e); }
    }
  }
  const missingRoutes = providers.flatMap(p => {
    const missing = (providerRoutes(p)?.ids || []).filter(id => !settings.routes.some(r => r.id === id));
    return missing.length ? [{ provider_id: p.id, provider_name: p.name }] : [];
  });
  const catalogIssues = catalogProblems().flatMap(c => {
    const p = providers.find(x => x.id === c.providerId);
    return p ? [{ provider_id: p.id, provider_name: p.name, error: c.error }] : [];
  });
  const inUse = (id: string) => settings.routeId === id || providers.some(p => providerRoutes(p)?.ids.includes(id));
  const spread = new Set(spreadRoutes().map(r => r.id));
  const routeIssues = settings.routes.filter(x => x.enabled && !x.ephemeral).flatMap(r => {
    const used = inUse(r.id) || (settings.rotate && spread.has(r.id));
    if (!used) return [];
    const warpDown = r.kind === 'warp' && engineMode() !== 'disabled' && !warpTarget(undefined, true);
    const restUntilLabel = r.cooldownUntil && r.cooldownUntil > now ? clock(r.cooldownUntil) : null;
    const resetUntilLabel = r.exhaustedUntil && r.exhaustedUntil > now ? resetTime(r.exhaustedUntil) : null;
    return warpDown || restUntilLabel !== null || resetUntilLabel !== null
      ? [{ id: r.id, name: r.name, warp_down: warpDown, rest_until_label: restUntilLabel, reset_until_label: resetUntilLabel }]
      : [];
  });
  const engine = engineStatus();
  const agentKey = settings.keys.find(k => k.agent);
  return evaluateChecklistPolicy({
    provider_count: providers.length,
    known_count: known.length,
    usable_count: usable.length,
    starting,
    first_back_label: firstBackLabel,
    usable_key_count: usableKeys.length,
    key_count: keys.length,
    all_key_reasons: allKeyReasons,
    key_issues: keyIssues,
    any_allowed_model: anyAllowedModel,
    any_routed: anyRouted,
    route_reason: routeReason,
    missing_routes: missingRoutes,
    catalog_issues: catalogIssues,
    route_issues: routeIssues,
    agent_recovery: {
      desktop: process.env.POLYGATE_DESKTOP === '1',
      engine_state: engine.state,
      engine_installed: engine.installed,
      engine_message: engine.message,
      agent_key_problem: agentKey ? keyProblem(agentKey) : 'it is missing',
      paused_sessions: pausedAgents().filter(s => s.paused).map(s => ({ id: s.id, detail: plainError(s.paused) })),
    },
  }, checklistPolicy);
}
