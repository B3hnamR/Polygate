export type Retry = {statuses: number[]; server_errors: boolean};

export function referenceRetry(chain: boolean, count: number): Retry {
  if (count < 2) return {statuses: [], server_errors:false};
  return {statuses: chain ? [404,410,429,401,403] : [404,410,429], server_errors:true};
}

export function validRetry(rule: Retry, chain: boolean, count: number) {
  const permitted = referenceRetry(chain, count);
  return typeof rule.server_errors === 'boolean' && (!rule.server_errors || permitted.server_errors)
    && Array.isArray(rule.statuses) && rule.statuses.every(s => permitted.statuses.includes(s));
}

export function advance(rule: Retry, status: number) {
  return rule.statuses.includes(status) || (rule.server_errors && status >= 500);
}
