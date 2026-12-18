import { randomBytes } from 'node:crypto';
import { GatewayError } from '../../queue';

export type CaptchaCardKind = 'manual' | 'autogen';

export type CaptchaCardAction =
  | { action: 'solve'; distance: number }
  | { action: 'refresh' }
  | { action: 'abandon' }
  | { action: 'superseded' };

export type CaptchaCardGeometry = {
  bgCssWidth: number;
  bgCssHeight: number;
  puzzleCssWidth: number;
  puzzleCssHeight: number;
  puzzleLeftCss: number;
  puzzleTopCss: number;
  maxDistance: number;
};

export type PublicCaptchaCard = {
  id: string;
  workerId: string;
  kind: CaptchaCardKind;
  ipSource: string;
  proxyUsed: string;
  email: string;
  attempt: number;
  status: 'waiting' | 'solving' | 'refreshing';
  createdAt: number;
  updatedAt: number;
  geometry: CaptchaCardGeometry;
};

type WorkerMeta = {
  kind: CaptchaCardKind;
  ipSource: string;
  proxyUsed: string;
};

type InternalCard = PublicCaptchaCard & {
  bgBuf: Buffer;
  bgMime: string;
  pieceBuf: Buffer;
  pieceMime: string;
  pendingAction: CaptchaCardAction | null;
  waiters: Set<(action: CaptchaCardAction) => void>;
};

const MAX_IMAGE_BYTES = 2 * 1024 * 1024;
const STALE_CARD_MS = 10 * 60 * 1000;
const DATA_URL_RE = /^data:image\/(png|jpeg|jpg|webp);base64,([A-Za-z0-9+/=]+)$/i;

const workerMeta = new Map<string, WorkerMeta>();
const cards = new Map<string, InternalCard>();

function decodeDataUrl(raw: unknown, label: string): { buf: Buffer; mime: string } {
  const value = String(raw || '').trim();
  const match = DATA_URL_RE.exec(value);
  if (!match) {
    throw new GatewayError(`Invalid ${label} image data URL`, 400);
  }
  const subtype = match[1].toLowerCase() === 'jpg' ? 'jpeg' : match[1].toLowerCase();
  const buf = Buffer.from(match[2], 'base64');
  if (!buf.length || buf.length > MAX_IMAGE_BYTES) {
    throw new GatewayError(`${label} image size out of bounds`, 400);
  }
  return { buf, mime: `image/${subtype}` };
}

function dispatchAction(card: InternalCard, action: CaptchaCardAction): void {
  if (card.waiters.size > 0) {
    const waiting = [...card.waiters];
    card.waiters.clear();
    card.pendingAction = null;
    for (const resolve of waiting) resolve(action);
  } else {
    card.pendingAction = action;
  }
}

function pruneStaleCards(now = Date.now()): void {
  for (const [id, card] of cards) {
    if (now - card.updatedAt <= STALE_CARD_MS) continue;
    cards.delete(id);
    dispatchAction(card, { action: 'abandon' });
  }
}

function publicView(card: InternalCard): PublicCaptchaCard {
  return {
    id: card.id,
    workerId: card.workerId,
    kind: card.kind,
    ipSource: card.ipSource,
    proxyUsed: card.proxyUsed,
    email: card.email,
    attempt: card.attempt,
    status: card.status,
    createdAt: card.createdAt,
    updatedAt: card.updatedAt,
    geometry: { ...card.geometry },
  };
}

/** Records worker route/source metadata so published captcha cards inherit it. */
export function registerCaptchaWorker(workerId: string, meta: WorkerMeta): void {
  const id = String(workerId || '').trim();
  if (!id) return;
  workerMeta.set(id, {
    kind: meta.kind === 'autogen' ? 'autogen' : 'manual',
    ipSource: String(meta.ipSource || 'direct'),
    proxyUsed: String(meta.proxyUsed || ''),
  });
}

/** Publishes or replaces a live captcha puzzle card for a worker and returns its ID. */
export function publishCaptchaCard(input: {
  workerId: unknown;
  bgDataUrl: unknown;
  pieceDataUrl: unknown;
  bgCssWidth: unknown;
  bgCssHeight: unknown;
  puzzleCssWidth: unknown;
  puzzleCssHeight: unknown;
  puzzleLeftCss?: unknown;
  puzzleTopCss?: unknown;
  email?: unknown;
  attempt?: unknown;
}): { id: string } {
  pruneStaleCards();
  const workerId = String(input?.workerId || '').trim();
  if (!workerId) throw new GatewayError('workerId is required', 400);

  const bg = decodeDataUrl(input.bgDataUrl, 'background');
  const piece = decodeDataUrl(input.pieceDataUrl, 'piece');

  const bgCssWidth = Number(input.bgCssWidth);
  const bgCssHeight = Number(input.bgCssHeight);
  const puzzleCssWidth = Number(input.puzzleCssWidth);
  const puzzleCssHeight = Number(input.puzzleCssHeight);
  if (
    !Number.isFinite(bgCssWidth) || bgCssWidth <= 0
    || !Number.isFinite(bgCssHeight) || bgCssHeight <= 0
    || !Number.isFinite(puzzleCssWidth) || puzzleCssWidth <= 0
    || !Number.isFinite(puzzleCssHeight) || puzzleCssHeight <= 0
  ) {
    throw new GatewayError('Positive CSS dimensions are required', 400);
  }

  const puzzleLeftCss = Number(input.puzzleLeftCss) || 0;
  const puzzleTopCss = Number(input.puzzleTopCss) || 0;
  const maxDistance = Math.max(1, bgCssWidth - puzzleCssWidth - Math.max(0, puzzleLeftCss));

  for (const [oldId, existing] of cards) {
    if (existing.workerId === workerId) {
      cards.delete(oldId);
      dispatchAction(existing, { action: 'superseded' });
    }
  }

  const meta = workerMeta.get(workerId);
  const now = Date.now();
  const id = randomBytes(12).toString('hex');
  const attemptRaw = Number(input.attempt);
  const card: InternalCard = {
    id,
    workerId,
    kind: meta?.kind || 'manual',
    ipSource: meta?.ipSource || 'direct',
    proxyUsed: meta?.proxyUsed || '',
    email: String(input.email || '').trim(),
    attempt: Number.isFinite(attemptRaw) && attemptRaw >= 1 ? Math.floor(attemptRaw) : 1,
    status: 'waiting',
    createdAt: now,
    updatedAt: now,
    geometry: {
      bgCssWidth,
      bgCssHeight,
      puzzleCssWidth,
      puzzleCssHeight,
      puzzleLeftCss,
      puzzleTopCss,
      maxDistance,
    },
    bgBuf: bg.buf,
    bgMime: bg.mime,
    pieceBuf: piece.buf,
    pieceMime: piece.mime,
    pendingAction: null,
    waiters: new Set(),
  };
  cards.set(id, card);
  return { id };
}

/** Long-polls for a user solve/refresh/abandon action on the given captcha card. */
export function waitForCaptchaAction(
  id: string,
  timeoutMs = 25_000,
  signal?: AbortSignal,
): Promise<{ pending: true } | CaptchaCardAction> {
  if (signal?.aborted) return Promise.resolve({ pending: true });
  const card = cards.get(id);
  if (!card) return Promise.resolve({ action: 'abandon' });

  if (card.pendingAction) {
    const action = card.pendingAction;
    card.pendingAction = null;
    return Promise.resolve(action);
  }

  const waitMs = Math.min(Math.max(1000, Number(timeoutMs) || 25_000), 30_000);
  return new Promise(resolve => {
    let settled = false;
    const cleanup = () => {
      clearTimeout(timer);
      card.waiters.delete(onAction);
      signal?.removeEventListener('abort', onAbort);
    };
    const onAction = (action: CaptchaCardAction) => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve(action);
    };
    const onAbort = () => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve({ pending: true });
    };
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve({ pending: true });
    }, waitMs);
    timer.unref?.();
    signal?.addEventListener('abort', onAbort, { once: true });
    card.waiters.add(onAction);
  });
}

/** Submits a drag distance for an active captcha card and wakes the waiting worker. */
export function submitCaptchaCardSolve(
  id: string,
  distance: unknown,
): { ok: true; id: string; distance: number } {
  const card = cards.get(id);
  if (!card) throw new GatewayError('Captcha card no longer exists', 404);
  const raw = Number(distance);
  if (!Number.isFinite(raw)) throw new GatewayError('Distance must be a finite number', 400);
  const clamped = Math.max(1, Math.min(card.geometry.maxDistance, raw));
  card.status = 'solving';
  card.updatedAt = Date.now();
  dispatchAction(card, { action: 'solve', distance: clamped });
  return { ok: true, id, distance: clamped };
}

/** Requests a fresh puzzle image for an active captcha card. */
export function refreshCaptchaCard(id: string): { ok: true; id: string } {
  const card = cards.get(id);
  if (!card) throw new GatewayError('Captcha card no longer exists', 404);
  card.status = 'refreshing';
  card.updatedAt = Date.now();
  dispatchAction(card, { action: 'refresh' });
  return { ok: true, id };
}

/** Abandons an active captcha card and notifies its waiting worker. */
export function abandonCaptchaCard(id: string): { ok: true; id: string } {
  const card = cards.get(id);
  if (!card) throw new GatewayError('Captcha card no longer exists', 404);
  cards.delete(id);
  dispatchAction(card, { action: 'abandon' });
  return { ok: true, id };
}

/** Marks a card finished/superseded from the worker side and removes it from the hub. */
export function resolveCaptchaCard(id: string, _outcome?: string): { ok: true } {
  const card = cards.get(id);
  if (card) {
    cards.delete(id);
    dispatchAction(card, { action: 'superseded' });
  }
  return { ok: true };
}

/** Cleans up metadata and active cards belonging to a stopped or finished worker. */
export function clearWorkerCaptchaCards(workerId: string): void {
  const id = String(workerId || '').trim();
  if (!id) return;
  workerMeta.delete(id);
  for (const [cardId, card] of cards) {
    if (card.workerId === id) {
      cards.delete(cardId);
      dispatchAction(card, { action: 'abandon' });
    }
  }
}

/** Clears all registered workers and active cards, waking waiters with abandon. */
export function clearAllCaptchaCards(): void {
  workerMeta.clear();
  for (const card of cards.values()) {
    dispatchAction(card, { action: 'abandon' });
  }
  cards.clear();
}

/** Lists active captcha cards and counts by runner kind, sorted oldest-first. */
export function listCaptchaCards(kind?: CaptchaCardKind): {
  cards: PublicCaptchaCard[];
  count: number;
  counts: { manual: number; autogen: number };
} {
  pruneStaleCards();
  let manual = 0;
  let autogen = 0;
  const visible: PublicCaptchaCard[] = [];
  const all = [...cards.values()].sort((a, b) => a.createdAt - b.createdAt);
  for (const card of all) {
    if (card.kind === 'autogen') autogen++;
    else manual++;
    if (!kind || card.kind === kind) visible.push(publicView(card));
  }
  return { cards: visible, count: visible.length, counts: { manual, autogen } };
}

/** Returns the raw background or piece image buffer for a live captcha card. */
export function getCaptchaCardImage(
  id: string,
  which: 'bg' | 'piece',
): { bytes: Buffer; contentType: string } {
  const card = cards.get(id);
  if (!card) throw new GatewayError('Captcha card no longer exists', 404);
  return which === 'bg'
    ? { bytes: card.bgBuf, contentType: card.bgMime }
    : { bytes: card.pieceBuf, contentType: card.pieceMime };
}
