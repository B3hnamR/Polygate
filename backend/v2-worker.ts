// The parent's anonymous stdin pipe closes on normal shutdown and on a crash.
import { startGateway } from './main';
const app = await startGateway(0, '127.0.0.1');
async function shutdown() {
  await app.close();
  process.exit(0);
}
process.stdin.once('end', shutdown);
process.stdin.resume();
process.once('SIGTERM', shutdown);
process.once('SIGINT', shutdown);
