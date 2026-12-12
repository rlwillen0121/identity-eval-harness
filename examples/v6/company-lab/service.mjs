import { Fault, listen } from './http.mjs';
import { makePlantTarget } from './plant.mjs';
import { makeSystem } from './systems.mjs';
import { makeTenant } from './tenant.mjs';

let runtime, name, tick = 0;
const journal = [];
function mutate(req, account, field, before, after, apply) {
  const sync = Number(req.headers['x-iga-sync']);
  const ordinal = Number(req.headers['x-iga-ordinal']);
  if (![sync, ordinal].every(n => Number.isSafeInteger(n) && n > 0)) throw new Fault(403, 'Missing sync context');
  apply();
  journal.push({ target: name, sequence: journal.length + 1, tick, sync, ordinal, account, field, before, after });
}
process.on('disconnect', () => process.exit(0));
process.on('message', async message => {
  if (message.op === 'advance') {
    tick = message.tick;
    if (name === 'workforce') runtime.leave(message.event);
    process.send({ id: message.id, result: tick });
    return;
  }
  if (message.op === 'inspect') {
    process.send({ id: message.id, result: { rows: runtime.snapshot(), journal } });
    return;
  }
  if (message.op !== 'start') return;
  name = message.name;
  if (name === 'iga') runtime = makeTenant(message);
  else if (message.company === 'plant') runtime = makePlantTarget(name, message.authorization, mutate);
  else runtime = makeSystem(name, message.authorization, mutate);
  const server = await listen(runtime.handle);
  process.send({ origin: 'http://127.0.0.1:' + server.address().port });
});
