import test from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const hash = bytes => createHash('sha256').update(bytes).digest('hex');

test('normal snapshot includes the exact embedded public business source', async () => {
  const temporary = await mkdtemp(join(tmpdir(), 'ib-public-source-snapshot-'));
  try {
    const snapshot = join(temporary, 'source');
    await run(process.execPath, [join(root, 'examples/v6/isolation/runner.mjs'), 'snapshot', snapshot], { timeout: 60000 });
    const manifest = JSON.parse(await readFile(join(snapshot, 'source-manifest.json'), 'utf8'));
    for (const path of ['examples/v6/dev/business-workloads.json', 'examples/v6/dev/business-source-enrollment.json', 'examples/v6/dev/business-workload-provenance.json']) {
      const source = await readFile(join(root, path));
      const copied = await readFile(join(snapshot, path));
      assert.deepEqual(copied, source);
      const entry = manifest.files.find(entry => entry.path === path);
      assert.ok(entry);
      assert.equal(entry.sha256, hash(source));
      assert.equal(entry.bytes, source.length);
    }
    assert.ok(manifest.files.some(entry => entry.path === 'crates/ib-v6/src/business_workloads.rs'));
    assert.ok(manifest.files.every(entry => !/^(?:\.env|\.git|reports\/|datasets\/)/.test(entry.path)));
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});
