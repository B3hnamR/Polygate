import { forget, listen, nativeEnabled, sendFrame } from '../native-pipe';

let ready = false;
let startup: Promise<void> | undefined;
export const databaseReady = () => ready;

// The preloaded fixture harness and normal worker share exactly one handshake.
export function prepareDatabase() {
  if (!nativeEnabled) return;
  return startup ??= new Promise<void>((resolve, reject) => {
    listen('I', decision => {
      forget('I');
      if (decision !== 'ok') return reject(new Error('Native database initialization failed'));
      ready = true;
      resolve();
    });
    sendFrame('PGI', {});
  });
}
