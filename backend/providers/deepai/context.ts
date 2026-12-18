import { AsyncLocalStorage } from 'node:async_hooks';
import { ShapeMemory } from './shape';

export type DeepaiCallerContext = {
  protocol?: string;
  clientKeyId?: string;
  sessionAffinity?: string;
  group?: string;
};

export const deepaiRequestContext = new AsyncLocalStorage<DeepaiCallerContext>();
export const shapeMemory = new ShapeMemory();

export function __resetDeepaiShapeMemory() {
  shapeMemory.clear();
  theosCache.clear();
}

type TheosCacheEntry = {
  checkedAt: number;
  payload: any;
};
export const THEOS_CACHE_TTL_MS = 10 * 60_000;
export const theosCache = new Map<string, TheosCacheEntry>();
