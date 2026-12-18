import { useEffect, useRef, useState } from 'react';
import { Loader2, Puzzle, RefreshCw, Send, X } from 'lucide-react';
import { api, at } from '../../api';
import { Badge, Button } from '../../ui';
import type { Notice } from '../../panels';

export type CaptchaCardItem = {
  id: string;
  workerId: string;
  kind: 'manual' | 'autogen';
  ipSource: string;
  proxyUsed: string;
  email: string;
  attempt: number;
  status: 'waiting' | 'solving' | 'refreshing';
  createdAt: number;
  updatedAt: number;
  geometry: {
    bgCssWidth: number;
    bgCssHeight: number;
    puzzleCssWidth: number;
    puzzleCssHeight: number;
    puzzleLeftCss: number;
    puzzleTopCss: number;
    maxDistance: number;
  };
};

type PieceBbox = { x: number; y: number; w: number; h: number };

/** Scans a piece image's alpha channel to locate its opaque puzzle silhouette. */
function alphaBbox(img: HTMLImageElement): PieceBbox | null {
  const nw = img.naturalWidth;
  const nh = img.naturalHeight;
  if (!nw || !nh) return null;
  try {
    const canvas = document.createElement('canvas');
    canvas.width = nw;
    canvas.height = nh;
    const ctx = canvas.getContext('2d');
    if (!ctx) return null;
    ctx.drawImage(img, 0, 0);
    const data = ctx.getImageData(0, 0, nw, nh).data;
    let minX = nw;
    let minY = nh;
    let maxX = -1;
    let maxY = -1;
    for (let y = 0; y < nh; y++) {
      for (let x = 0; x < nw; x++) {
        if (data[(y * nw + x) * 4 + 3] > 16) {
          if (x < minX) minX = x;
          if (y < minY) minY = y;
          if (x > maxX) maxX = x;
          if (y > maxY) maxY = y;
        }
      }
    }
    if (maxX < minX || maxY < minY) return null;
    return { x: minX, y: minY, w: maxX - minX + 1, h: maxY - minY + 1 };
  } catch {
    return null;
  }
}

function shortWorker(id: string): string {
  const m = /^([0-9a-f]{32})-(\d+)$/i.exec(id);
  return m ? `#${m[2]} · ${m[1].slice(0, 6)}` : id;
}

function formatAge(createdAt: number, now: number): string {
  const s = Math.max(0, Math.floor((now - createdAt) / 1000));
  if (s < 60) return `${s}s`;
  return `${Math.floor(s / 60)}m ${s % 60}s`;
}

function CaptchaCard({
  card,
  now,
  onDone,
  notice,
}: {
  card: CaptchaCardItem;
  now: number;
  onDone: () => void;
  notice: Notice;
}) {
  const { geometry } = card;
  const maxDx = Math.max(1, Math.round(geometry.maxDistance));
  const [dx, setDx] = useState(0);
  const [busy, setBusy] = useState<'' | 'solve' | 'refresh' | 'abandon'>('');
  const [bbox, setBbox] = useState<PieceBbox | null>(null);
  const [bgRatio, setBgRatio] = useState<{ w: number; h: number } | null>(null);
  const [pieceNat, setPieceNat] = useState<{ w: number; h: number } | null>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const fineRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{
    kind: 'stage' | 'piece' | 'fine';
    startX: number;
    startDx: number;
    moved: boolean;
  } | null>(null);

  useEffect(() => {
    setDx(0);
    setBusy('');
    setBbox(null);
    setBgRatio(null);
    setPieceNat(null);
  }, [card.id]);

  useEffect(() => {
    if (card.status !== 'waiting' && (busy === 'solve' || busy === 'refresh')) {
      setBusy('');
    }
  }, [card.status, busy]);

  const clampDx = (val: number) => Math.max(0, Math.min(maxDx, Math.round(val)));

  const submitSolve = async (nextDx = dx) => {
    if (busy || card.status !== 'waiting') return;
    const distance = Math.max(1, clampDx(nextDx));
    setBusy('solve');
    try {
      await api('/admin/zai/captcha-cards/solve', { id: card.id, distance });
      onDone();
    } catch (e: any) {
      notice(e?.message || 'Failed to submit solve', 'error');
      setBusy('');
    }
  };

  const requestRefresh = async () => {
    if (busy || card.status !== 'waiting') return;
    setBusy('refresh');
    try {
      await api('/admin/zai/captcha-cards/refresh', { id: card.id });
      onDone();
    } catch (e: any) {
      notice(e?.message || 'Failed to refresh captcha', 'error');
      setBusy('');
    }
  };

  const requestAbandon = async () => {
    if (busy === 'abandon') return;
    setBusy('abandon');
    try {
      await api('/admin/zai/captcha-cards/abandon', { id: card.id });
      onDone();
    } catch (e: any) {
      notice(e?.message || 'Failed to cancel captcha', 'error');
      setBusy('');
    }
  };

  const stageScale = () => {
    const w = stageRef.current?.getBoundingClientRect().width || geometry.bgCssWidth;
    return w > 0 ? w / geometry.bgCssWidth : 1;
  };

  const placeAtClientX = (clientX: number): number => {
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) return dx;
    const cssX = ((clientX - rect.left) / rect.width) * geometry.bgCssWidth;
    const imgEl = stageRef.current?.querySelector('.solve-piece-img') as HTMLImageElement | null;
    const nw = imgEl?.naturalWidth || 0;
    const offset = bbox && nw > 0
      ? ((bbox.x + bbox.w / 2) / nw) * geometry.puzzleCssWidth
      : geometry.puzzleCssWidth / 2;
    return clampDx(cssX - geometry.puzzleLeftCss - offset);
  };

  const cancelDrag = () => {
    dragRef.current = null;
  };

  const onStagePointerDown = (e: React.PointerEvent<HTMLDivElement>, kind: 'stage' | 'piece') => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    if (busy || card.status !== 'waiting') return;
    e.preventDefault();
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    const startDx = kind === 'stage' ? placeAtClientX(e.clientX) : dx;
    if (kind === 'stage') setDx(startDx);
    dragRef.current = { kind, startX: e.clientX, startDx, moved: false };
  };

  const onStagePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || (drag.kind !== 'stage' && drag.kind !== 'piece')) return;
    const deltaCss = (e.clientX - drag.startX) / stageScale();
    if (Math.abs(e.clientX - drag.startX) > 2) drag.moved = true;
    setDx(clampDx(drag.startDx + deltaCss));
  };

  const onStagePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || (drag.kind !== 'stage' && drag.kind !== 'piece')) return;
    dragRef.current = null;
    const finalDx = drag.kind === 'stage' && !drag.moved
      ? placeAtClientX(e.clientX)
      : clampDx(drag.startDx + (e.clientX - drag.startX) / stageScale());
    setDx(finalDx);
    if (finalDx > 0) void submitSolve(finalDx);
  };

  const fineFromClientX = (clientX: number): number => {
    const rect = fineRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 32) return dx;
    const pct = Math.max(0, Math.min(1, (clientX - rect.left - 16) / (rect.width - 32)));
    return clampDx(pct * maxDx);
  };

  const onFinePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    if (busy || card.status !== 'waiting') return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    const next = fineFromClientX(e.clientX);
    setDx(next);
    dragRef.current = { kind: 'fine', startX: e.clientX, startDx: next, moved: false };
  };

  const onFinePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragRef.current?.kind !== 'fine') return;
    setDx(fineFromClientX(e.clientX));
  };

  const onFinePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragRef.current?.kind !== 'fine') return;
    dragRef.current = null;
    const finalDx = fineFromClientX(e.clientX);
    setDx(finalDx);
  };

  const locked = !!busy || card.status !== 'waiting';
  const effectiveBgH =
    bgRatio && bgRatio.w > 0
      ? geometry.bgCssWidth * (bgRatio.h / bgRatio.w)
      : geometry.bgCssHeight;
  const fullStrip = !!(bgRatio && pieceNat && Math.abs(pieceNat.h - bgRatio.h) <= 2);
  const pieceLeftPct = ((geometry.puzzleLeftCss + dx) / geometry.bgCssWidth) * 100;
  const pieceTopPct = fullStrip ? 0 : (geometry.puzzleTopCss / effectiveBgH) * 100;
  const pieceWidthPct = (geometry.puzzleCssWidth / geometry.bgCssWidth) * 100;
  const pieceHeightPct = fullStrip ? 100 : (geometry.puzzleCssHeight / effectiveBgH) * 100;
  const finePct = maxDx > 0 ? Math.min(1, Math.max(0, dx / maxDx)) : 0;

  return (
    <article
      className="solve-card"
      tabIndex={0}
      aria-label={`Captcha for worker ${shortWorker(card.workerId)}`}
      onKeyDown={e => {
        if (locked) return;
        const target = e.target as HTMLElement | null;
        if (target?.closest('button, a, input, select, textarea')) return;
        if (e.key === 'ArrowLeft') {
          e.preventDefault();
          setDx(v => clampDx(v - (e.shiftKey ? 5 : 1)));
        } else if (e.key === 'ArrowRight') {
          e.preventDefault();
          setDx(v => clampDx(v + (e.shiftKey ? 5 : 1)));
        } else if (e.key === 'Enter' && dx > 0) {
          e.preventDefault();
          void submitSolve(dx);
        }
      }}
    >
      <div className="solve-card-head">
        <div className="solve-card-id">
          <b className="mono">{shortWorker(card.workerId)}</b>
          <Badge state={card.kind === 'autogen' ? 'healthy' : 'neutral'}>
            {card.kind === 'autogen' ? 'Auto' : 'Manual'}
          </Badge>
          {card.attempt > 1 && <span className="faint text-xs">#{card.attempt}</span>}
        </div>
        <span className="solve-age faint">{formatAge(card.createdAt, now)}</span>
      </div>

      <div className="solve-card-meta">
        {card.email && <span className="mono muted truncate" title={card.email}>{card.email}</span>}
        <span className="mono solve-meta-exit" title={card.proxyUsed || card.ipSource}>
          {card.ipSource}
        </span>
      </div>

      <div
        ref={stageRef}
        className="solve-stage"
        onPointerDown={e => onStagePointerDown(e, 'stage')}
        onPointerMove={onStagePointerMove}
        onPointerUp={onStagePointerUp}
        onPointerCancel={cancelDrag}
        onLostPointerCapture={cancelDrag}
      >
        <img
          src={at(`/admin/zai/captcha-cards/${card.id}/img/bg`)}
          alt="Captcha background"
          className="solve-bg"
          draggable={false}
          onLoad={e => {
            const img = e.currentTarget;
            if (img.naturalWidth > 0 && img.naturalHeight > 0) {
              setBgRatio({ w: img.naturalWidth, h: img.naturalHeight });
            }
          }}
        />
        {dx > 0 && (
          <div
            className="solve-guide"
            style={{ left: `${((geometry.puzzleLeftCss + geometry.puzzleCssWidth / 2 + dx) / geometry.bgCssWidth) * 100}%` }}
          />
        )}
        <div
          className="solve-piece-wrap"
          style={{
            left: `${pieceLeftPct}%`,
            top: `${pieceTopPct}%`,
            width: `${pieceWidthPct}%`,
            height: `${pieceHeightPct}%`,
          }}
          onPointerDown={e => onStagePointerDown(e, 'piece')}
        >
          <img
            src={at(`/admin/zai/captcha-cards/${card.id}/img/piece`)}
            alt="Puzzle piece"
            className="solve-piece-img"
            draggable={false}
            onLoad={e => {
              const img = e.currentTarget;
              if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                setPieceNat({ w: img.naturalWidth, h: img.naturalHeight });
              }
              setBbox(alphaBbox(img));
            }}
          />
        </div>
        {locked && (
          <div className="solve-stage-overlay">
            <Loader2 size={16} className="spin" />
            <span>
              {card.status === 'refreshing' || busy === 'refresh'
                ? 'Loading new puzzle…'
                : busy === 'abandon'
                  ? 'Canceling…'
                  : 'Dragging slider…'}
            </span>
          </div>
        )}
      </div>

      <div className="solve-fine-row">
        <div
          ref={fineRef}
          className="solve-fine-track"
          role="slider"
          aria-label="Puzzle offset"
          aria-valuemin={0}
          aria-valuemax={maxDx}
          aria-valuenow={dx}
          onPointerDown={onFinePointerDown}
          onPointerMove={onFinePointerMove}
          onPointerUp={onFinePointerUp}
          onPointerCancel={cancelDrag}
          onLostPointerCapture={cancelDrag}
        >
          <div
            className="solve-fine-handle"
            style={{ left: `calc(${finePct.toFixed(4)} * (100% - 32px))` }}
          >
            ⇆
          </div>
        </div>
        <span className="mono solve-dx">{dx} / {maxDx}px</span>
      </div>

      <div className="solve-card-actions">
        <Button variant="primary" disabled={locked || dx < 1} onClick={() => void submitSolve(dx)}>
          <Send size={13} /> Submit
        </Button>
        <Button variant="quiet" disabled={locked} onClick={() => void requestRefresh()} title="Request a different puzzle image">
          <RefreshCw size={13} /> Refresh
        </Button>
        <Button variant="danger" disabled={busy === 'abandon'} onClick={() => void requestAbandon()} title="Skip / cancel this captcha attempt">
          <X size={13} /> Cancel
        </Button>
      </div>
    </article>
  );
}

/** Side-by-side grid of all active worker captchas waiting to be solved in-app. */
export function CaptchaCardsGrid({
  cards,
  onDone,
  notice,
  emptyHint,
}: {
  cards: CaptchaCardItem[];
  onDone: () => void;
  notice: Notice;
  emptyHint: string;
}) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!cards.length) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [cards.length]);

  if (!cards.length) {
    return (
      <div className="solve-stage-wait" style={{ minHeight: 190, flexDirection: 'column', gap: 8 }}>
        <Puzzle size={22} />
        <strong>No active captchas waiting</strong>
        <span className="subtle">{emptyHint}</span>
      </div>
    );
  }

  return (
    <div className="solve-grid">
      {cards.map(card => (
        <CaptchaCard key={card.id} card={card} now={now} onDone={onDone} notice={notice} />
      ))}
    </div>
  );
}
