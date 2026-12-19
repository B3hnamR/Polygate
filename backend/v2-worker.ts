// The parent's anonymous stdin pipe closes on normal shutdown and on a crash.
import { listen } from './native-pipe';
import { prepareDatabase } from './storage/native-init';
await prepareDatabase();
const inputSecret=process.env.POLYGATE_V2_INPUT;
const parentAddress=process.env.POLYGATE_V2_PARENT;
delete process.env.POLYGATE_V2_INPUT;
delete process.env.POLYGATE_V2_PARENT;
if (!inputSecret || !parentAddress) throw new Error('Missing native request converter');
const { configureInput }=await import('./native-input');
configureInput(parentAddress,inputSecret,true);
const { startGateway } = await import('./main');
if (process.env.PG_V2_SMOKE === '1') {
  (await import('./storage/vault-smoke')).verifyNativeVault();
  await (await import('./storage/model-smoke')).verifyModelWrites();
  await (await import('./dispatch/smoke')).verifyDispatch();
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
// Keep the acknowledgement channel open during an orderly desktop exit.
listen('S',message=>{if(message==='stop')void shutdown();});
process.stdin.once('end', shutdown);
process.stdin.resume();
process.once('SIGTERM', shutdown);
process.once('SIGINT', shutdown);
