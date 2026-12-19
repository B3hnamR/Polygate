import {freebuffSender} from '../native-transport';
import {networkFetch} from '../../transport';
import {fetchJson} from './web-client';

type SessionRequest = {headers: Record<string,string>; signal: AbortSignal} &
  ({method: 'GET'|'DELETE'; body?: never}|{method: 'POST'; body: string});

function sessionSender(url: string, init: SessionRequest) {
  const operation = init.method === 'GET' ? 'sessionRead'
    : init.method === 'DELETE' ? 'sessionDelete'
    : url.endsWith('/api/v1/agent-runs') ? 'agentRun' : 'sessionWrite';
  return freebuffSender(url, operation, init.headers, init.body);
}

export function sessionJson(url: string, init: SessionRequest, route: string) {
  return fetchJson(url, init, route, sessionSender(url, init));
}

export function sessionFetch(url: string, init: SessionRequest, route: string) {
  return networkFetch(url, init, route, sessionSender(url, init));
}
