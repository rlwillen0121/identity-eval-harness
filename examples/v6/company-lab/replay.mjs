import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { pathToFileURL } from 'node:url';
import { startLab } from './lab.mjs';
import { request, setup } from './setup.mjs';

async function snapshot(lab, targets) {
  return Object.fromEntries(await Promise.all(targets.map(async id => [id, await lab.inspect(id)])));
}

// Rebuild the public prefix in fresh processes and require identical target state and history.
export async function replay(company, programBytes) {
  const configuration = Buffer.from(programBytes);
  const events = company === 'plant' ? ['departure'] : ['departure', 'security-hold'];
  const targets = company === 'plant' ? ['directory', 'permits'] : ['directory', 'scheduler'];
  let prefix;
  const branches = {};
  for (const event of events) {
    const lab = await startLab(company);
    try {
      await setup(lab.origin, JSON.parse(configuration));
      const initial = await snapshot(lab, targets);
      if (prefix && JSON.stringify(prefix) !== JSON.stringify(initial)) throw new Error('Prefix reconstruction differs');
      prefix = initial;
      await lab.advance(event);
      await request(lab.origin, '/reconcile', 'POST');
      branches[event] = await snapshot(lab, targets);
    } finally { await lab.stop(); }
  }
  return { program_sha256: createHash('sha256').update(configuration).digest('hex'), prefix, branches };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  console.log(JSON.stringify(await replay(process.argv[2], await readFile(process.argv[3])), null, 2));
}
