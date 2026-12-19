import type {LiveCatalogRowInput} from './models';

export interface FreebuffCatalogSection {
  id: string;
  label: string;
  tooltip: string;
}

export interface FreebuffCostLadderStop {
  stop: string;
  label: string;
  tooltip: string;
  rowKey?: string;
  effort?: string;
  state: 'open' | 'closed' | 'paid';
}

export interface FreebuffCostLadder {
  stops: FreebuffCostLadderStop[];
  top: string;
  newTab: string;
  resetsAt: string;
}

export interface FreebuffCatalogRow extends LiveCatalogRowInput {
  sortOrder: number;
  opensAt?: number;
  replacesKeys?: string[];
  compaction?: {
    cacheExpiryMs: number;
    cacheExpiryMinTokens: number;
    maxContextLength?: number;
    lean?: boolean;
  };
  placement?: {
    section: string;
    order: number;
    more?: boolean;
    recommended?: boolean;
  };
}

export interface FreebuffModelCatalog {
  protocol: 1;
  version: string;
  issuedAt: number;
  refreshAt: number;
  rows: FreebuffCatalogRow[];
  recommendedKey?: string;
  fallbackKey?: string;
  plansUrl: string;
  sections?: FreebuffCatalogSection[];
  fetchId?: string;
  costLadder?: FreebuffCostLadder;
}

export function listableFreebuffCatalogRows(
  catalog: FreebuffModelCatalog,
  nowMs: number = Date.now(),
): FreebuffCatalogRow[] {
  return catalog.rows.filter(r => r.opensAt === undefined || r.opensAt <= nowMs);
}

export function parseFreebuffModelCatalog(raw: unknown): FreebuffModelCatalog | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  if (r.protocol !== 1 || typeof r.version !== 'string' || !Array.isArray(r.rows)) return null;
  if (typeof r.issuedAt !== 'number' || typeof r.refreshAt !== 'number') return null;

  const rows: FreebuffCatalogRow[] = [];
  for (const item of r.rows) {
    if (!item || typeof item !== 'object') continue;
    const row = item as Record<string, unknown>;
    if (
      typeof row.key !== 'string' ||
      !row.key ||
      typeof row.handle !== 'string' ||
      !row.handle ||
      typeof row.displayName !== 'string' ||
      !row.displayName
    ) {
      continue;
    }
    const badges = Array.isArray(row.badges)
      ? row.badges
          .filter((b: any) => b && typeof b.kind === 'string' && typeof b.label === 'string')
          .map((b: any) => ({
            kind: b.kind,
            label: b.label,
            ...(typeof b.tooltip === 'string' ? { tooltip: b.tooltip } : {}),
            ...(typeof b.tone === 'string' ? { tone: b.tone } : {}),
            ...(typeof b.besideName === 'boolean' ? { besideName: b.besideName } : {}),
          }))
      : [];
    rows.push({
      key: row.key,
      handle: row.handle,
      displayName: row.displayName,
      tagline: typeof row.tagline === 'string' ? row.tagline : '',
      ...(typeof row.warning === 'string' ? { warning: row.warning } : {}),
      badges,
      multimodal: !!row.multimodal,
      premium: !!row.premium,
      dataUse: row.dataUse === 'training' ? 'training' : 'service',
      access: row.access === 'locked' ? 'locked' : 'open',
      ...(typeof row.lockedLabel === 'string' ? { lockedLabel: row.lockedLabel } : {}),
      ...(Array.isArray(row.efforts)
        ? { efforts: row.efforts.filter((e: any) => typeof e === 'string') }
        : {}),
      ...(typeof row.defaultEffort === 'string' ? { defaultEffort: row.defaultEffort } : {}),
      ...(typeof row.reasoningEffort === 'string' ? { reasoningEffort: row.reasoningEffort } : {}),
      ...(typeof row.contextWindow === 'number' && row.contextWindow > 0
        ? { contextWindow: row.contextWindow }
        : {}),
      sortOrder: typeof row.sortOrder === 'number' ? row.sortOrder : rows.length,
      ...(typeof row.opensAt === 'number' ? { opensAt: row.opensAt } : {}),
      ...(Array.isArray(row.legacyDigests)
        ? { legacyDigests: row.legacyDigests.filter((d: any) => typeof d === 'string') }
        : {}),
      ...(Array.isArray(row.replacesKeys)
        ? { replacesKeys: row.replacesKeys.filter((k: any) => typeof k === 'string') }
        : {}),
      ...(row.compaction && typeof row.compaction === 'object'
        ? { compaction: row.compaction as FreebuffCatalogRow['compaction'] }
        : {}),
      ...(row.placement && typeof row.placement === 'object'
        ? { placement: row.placement as FreebuffCatalogRow['placement'] }
        : {}),
    });
  }

  let costLadder: FreebuffCostLadder | undefined;
  if (r.costLadder && typeof r.costLadder === 'object') {
    const cl = r.costLadder as any;
    if (Array.isArray(cl.stops)) {
      costLadder = {
        stops: cl.stops
          .filter((s: any) => s && typeof s.stop === 'string' && typeof s.label === 'string')
          .map((s: any) => ({
            stop: s.stop,
            label: s.label,
            tooltip: typeof s.tooltip === 'string' ? s.tooltip : '',
            ...(typeof s.rowKey === 'string' ? { rowKey: s.rowKey } : {}),
            ...(typeof s.effort === 'string' ? { effort: s.effort } : {}),
            state: s.state === 'closed' || s.state === 'paid' ? s.state : 'open',
          })),
        top: typeof cl.top === 'string' ? cl.top : '',
        newTab: typeof cl.newTab === 'string' ? cl.newTab : '',
        resetsAt: typeof cl.resetsAt === 'string' ? cl.resetsAt : '',
      };
    }
  }

  return {
    protocol: 1,
    version: r.version,
    issuedAt: r.issuedAt,
    refreshAt: r.refreshAt,
    rows,
    ...(typeof r.recommendedKey === 'string' ? { recommendedKey: r.recommendedKey } : {}),
    ...(typeof r.fallbackKey === 'string' ? { fallbackKey: r.fallbackKey } : {}),
    plansUrl: typeof r.plansUrl === 'string' ? r.plansUrl : 'https://freebuff.com/plans',
    ...(Array.isArray(r.sections) ? { sections: r.sections as FreebuffCatalogSection[] } : {}),
    ...(typeof r.fetchId === 'string' ? { fetchId: r.fetchId } : {}),
    ...(costLadder ? { costLadder } : {}),
  };
}
