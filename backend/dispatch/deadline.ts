import type {ServerResponse} from 'node:http';
import {GatewayError} from '../queue';

// The first byte replaces the request deadline with a silence timeout.
// A slow client suspends only the silence timeout, never the overall ceiling.
export function dispatchDeadline(res: ServerResponse, timeout: () => number) {
  const controller = new AbortController();
  const expired = () => controller.abort(new GatewayError('Gateway request deadline exceeded',504,'timeout'));
  const close = () => {
    if (!res.writableEnded) controller.abort(new GatewayError('Client disconnected',499,'client_closed_request'));
  };
  const initial = setTimeout(expired, timeout());
  let idle: ReturnType<typeof setTimeout> | undefined;
  let ceiling: ReturnType<typeof setTimeout> | undefined;
  let waiting = false;
  let closed = false;
  function refresh() {
    clearTimeout(idle);
    if (!closed && !waiting && ceiling !== undefined && !controller.signal.aborted) {
      idle = setTimeout(() => controller.abort(
        new GatewayError('The upstream stopped sending data',504,'timeout')), timeout());
    }
  }
  res.on('close', close);
  if (res.destroyed) close();
  return {
    controller,
    firstByte() {
      if (closed || controller.signal.aborted || ceiling !== undefined) return;
      clearTimeout(initial);
      ceiling = setTimeout(expired, 3600000);
      refresh();
    },
    refresh,
    backpressure(value: boolean) {
      waiting = value;
      refresh();
    },
    dispose() {
      closed = true;
      clearTimeout(initial);
      clearTimeout(idle);
      clearTimeout(ceiling);
      res.off('close', close);
    },
  };
}
