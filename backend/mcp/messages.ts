import type {Msg} from './types';
export const each = (x: any, fn: (m: Msg) => void) => { for (const m of Array.isArray(x) ? x : [x]) if (m && typeof m === 'object') fn(m); };
