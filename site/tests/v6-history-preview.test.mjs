import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { manifestDigest } from '../v6-history-preview.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
function fixture() {
  return { kind: 'v6_history_preview_input', tiers: ['v6_lite', 'v6_deep'].map((tier, index) => {
    const cohort = Array.from({ length: index ? 72 : 24 }, (_, i) => `opaque-${tier}-${i}`);
    const seal_sha256 = (index ? 'b' : 'a').repeat(64);
    const manifest = ['OG', 'AB'];
    const manifest_sha256 = manifestDigest(seal_sha256, manifest);
    const record = (model_id, revision, cells) => ({ model_id, revision, cells, seal_sha256, manifest_sha256 });
    return { tier, cohort, seal_sha256, manifest, manifest_sha256,
      history: [record('old-model', 0, { OG: cohort.slice(0, 6) })],
      candidates: [record('new-model', 0, { OG: [cohort[5], ...cohort.slice(6, 11)], AB: cohort.slice(3, 9) }),
        record('old-model', 1, { OG: cohort.slice(0, 6), AB: cohort.slice(2, 8) })] };
  }) };
}
function run(t, input) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ib-history-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const inputPath = path.join(dir, 'input.json');
  fs.writeFileSync(inputPath, JSON.stringify(input));
  return spawnSync(process.execPath, ['site/build.mjs', '--v6-history-preview', inputPath], { cwd: root, encoding: 'utf8' });
}

test('history preview suppresses unsafe intersections across entries and regrades on both tiers', (t) => {
  const result = run(t, fixture());
  assert.equal(result.status, 0, result.stderr);
  assert.doesNotMatch(result.stdout, /opaque-v6_|"cohort"|"history"|contributors/);
  const output = JSON.parse(result.stdout);
  assert.equal(output.publication_eligible, false);
  for (const tier of output.tiers) {
    assert.deepEqual(tier.entries, [
      { model_id: 'new-model', revision: 0, cells: [{ label: 'AB', count: 6 }] },
      { model_id: 'old-model', revision: 1, cells: [{ label: 'OG', count: 6 }] },
    ]);
  }
});

test('history preview rejects changed manifests, missing evidence, unsafe history, and foreign subjects', (t) => {
  const changes = [
    (x) => { x.tiers[0].manifest = ['AB', 'OG']; },
    (x) => { x.tiers[0].history[0].manifest_sha256 = 'f'.repeat(64); },
    (x) => { delete x.tiers[0].candidates[0].cells.OG; },
    (x) => { x.tiers[0].history[0].cells.OG = x.tiers[0].cohort.slice(0, 2); },
    (x) => { x.tiers[0].candidates[0].cells.OG.push('outsider'); },
    (x) => { x.tiers[0].candidates[1].revision = 0; },
    (x) => { x.tiers[1].cohort[0] = x.tiers[0].cohort[0]; },
  ];
  for (const change of changes) {
    const input = fixture(); change(input);
    const result = run(t, input);
    assert.notEqual(result.status, 0);
    assert.equal(result.stdout, '');
  }
});

test('candidate order is deterministic and omitted history cannot be verified', (t) => {
  const input = fixture();
  const first = run(t, input);
  for (const tier of input.tiers) tier.candidates.reverse();
  const second = run(t, input);
  assert.equal(first.status, 0);
  assert.equal(second.status, 0);
  assert.equal(first.stdout, second.stdout);
  assert.match(first.stdout, /complete historical disclosure evidence is operator supplied/);
});

test('a subsequent regrade checks all cells released by the previous batch', (t) => {
  const input = fixture();
  const first = run(t, input);
  assert.equal(first.status, 0, first.stderr);
  const result = JSON.parse(first.stdout);
  for (const tier of input.tiers) {
    const published = result.tiers.find((item) => item.tier === tier.tier);
    for (const entry of published.entries) {
      const source = tier.candidates.find((row) => row.model_id === entry.model_id && row.revision === entry.revision);
      tier.history.push({ ...source, cells: Object.fromEntries(entry.cells.map(({ label }) => [label, source.cells[label]])) });
    }
    const seal_sha256 = tier.seal_sha256;
    const manifest_sha256 = tier.manifest_sha256;
    tier.candidates = [{ model_id: 'new-model', revision: 1, seal_sha256, manifest_sha256,
      cells: { OG: tier.cohort.slice(2, 8), AB: tier.cohort.slice(3, 9) } }];
  }
  const next = run(t, input);
  assert.equal(next.status, 0, next.stderr);
  for (const tier of JSON.parse(next.stdout).tiers) {
    assert.deepEqual(tier.entries[0].cells, [{ label: 'AB', count: 6 }]);
  }
});
