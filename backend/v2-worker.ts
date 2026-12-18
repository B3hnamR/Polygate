// The parent's anonymous stdin pipe closes on normal shutdown and on a crash.
import { prepareDatabase } from './storage/native-init';
await prepareDatabase();
const { startGateway } = await import('./main');
if (process.env.PG_V2_SMOKE === '1') {
  await (await import('./routing/smoke')).verifyRouting();
  await (await import('./access-smoke')).verifyAccess();
  await (await import('./queue-smoke')).verifyAdmission();
  await (await import('./token-smoke')).verifyTokenLedger();
}
const app = await startGateway(0, '127.0.0.1');
async function shutdown() {
  await app.close();
  process.exit(0);
}
process.stdin.once('end', shutdown);
process.stdin.resume();
process.once('SIGTERM', shutdown);
process.once('SIGINT', shutdown);
