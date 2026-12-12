import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { manifestDigest } from '../v6-history-preview.mjs';

const repo = fileURLToPath(new URL('../../', import.meta.url));
const anchorPath = 'reports/v6/release-manifest.json';

function buildFixture(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ib-v6-release-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  for (const file of [anchorPath, 'scripts/import-v53-run.mjs', 'site/build.mjs',
    'site/v6-history-preview.mjs', 'site/v6-release-history.mjs', 'site/v6-preview.mjs']) {
    const dest = path.join(dir, file);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(path.join(repo, file), dest);
  }
  const anchor = path.join(dir, anchorPath);
  const inputPath = path.join(dir, 'input.json');
  return {
    genesis: fs.readFileSync(anchor),
    promote: (bytes) => fs.writeFileSync(anchor, bytes),
    removeAnchor: () => fs.unlinkSync(anchor),
    run(input, options = ['--v6-release-history', inputPath]) {
      fs.writeFileSync(inputPath, JSON.stringify(input));
      return spawnSync(process.execPath, ['site/build.mjs', ...options], { cwd: dir, encoding: 'utf8' });
    },
  };
}

function reference(bytes) {
  return { version: JSON.parse(bytes).version, sha256: createHash('sha256').update(bytes).digest('hex') };
}

function fixture(genesis) {
  return {
    kind: 'v6_release_history_input',
    previous_release_manifest: reference(genesis),
    history_commitment_key: 'c'.repeat(64),
    tiers: ['v6_lite', 'v6_deep'].map((tier, index) => {
      const cohort = Array.from({ length: index ? 72 : 24 }, (_, i) => `opaque-${tier}-${i}`);
      const seal_sha256 = (index ? 'b' : 'a').repeat(64);
      const manifest = ['OG', 'AB'];
      const manifest_sha256 = manifestDigest(seal_sha256, manifest);
      return {
        tier, cohort, seal_sha256, manifest, manifest_sha256, history: [],
        candidates: [{ model_id: 'model', revision: 0, seal_sha256, manifest_sha256,
          cells: { OG: cohort.slice(0, 6), AB: [] } }],
      };
    }),
  };
}

function accepted(result) {
  assert.equal(result.status, 0, result.stderr);
  assert.doesNotMatch(result.stdout, /opaque-v6_|history_commitment_key|cohort|contributors/);
  return JSON.parse(result.stdout);
}

function rejected(result, message) {
  assert.notEqual(result.status, 0);
  assert.equal(result.stdout, '');
  assert.match(result.stderr, message);
}

function revise(input, result, start, end) {
  const manifest = JSON.parse(result.stdout);
  input.previous_release_manifest = reference(result.stdout);
  for (const tier of input.tiers) {
    const [source] = tier.candidates;
    const publicTier = manifest.tiers.find((item) => item.tier === tier.tier);
    const latest = publicTier.entries.find((row) => row.model_id === source.model_id && row.revision === source.revision);
    tier.history.push({
      ...source, cells: Object.fromEntries(latest.cells.map(({ label }) => [label, source.cells[label]])),
    });
    tier.candidates = [{ ...source, revision: source.revision + 1,
      cells: { OG: tier.cohort.slice(start, end), AB: [] } }];
  }
}

test('v6 site build anchors three releases and suppresses a cell that overlaps older disclosures', (t) => {
  const build = buildFixture(t);
  const input = fixture(build.genesis);
  const first = build.run(input);
  const firstOutput = accepted(first);
  assert.equal(firstOutput.version, 1);
  assert.equal(firstOutput.publication_eligible, false);
  assert.deepEqual(firstOutput.previous_release_manifest, reference(build.genesis));
  build.promote(first.stdout);
  revise(input, first, 9, 15);
  const second = build.run(input);
  assert.equal(accepted(second).version, 2);
  build.promote(second.stdout);
  revise(input, second, 5, 9);
  const third = accepted(build.run(input));
  assert.equal(third.version, 3);
  assert.deepEqual(third.previous_release_manifest, reference(second.stdout));
  for (const tier of third.tiers) {
    assert.deepEqual(tier.entries.map(({ cells }) => cells), [
      [{ label: 'OG', count: 6 }],
      [{ label: 'OG', count: 6 }],
      [],
    ]);
  }
  for (const tier of input.tiers) {
    tier.history.reverse();
    for (const row of tier.history) row.cells.OG.reverse();
  }
  assert.deepEqual(accepted(build.run(input)), third);
});

test('v6 release cannot omit history, roll back the trusted head, or recalculate a different history', (t) => {
  const build = buildFixture(t);
  const input = fixture(build.genesis);
  const first = build.run(input);
  accepted(first);
  const alternate = fixture(build.genesis);
  alternate.tiers[0].candidates[0].cells.OG = alternate.tiers[0].cohort.slice(1, 7);
  const forged = build.run(alternate);
  accepted(forged);
  assert.equal(JSON.parse(first.stdout).tiers[0].entries[0].cells[0].count,
    JSON.parse(forged.stdout).tiers[0].entries[0].cells[0].count);
  build.promote(first.stdout);
  revise(input, first, 9, 15);
  revise(alternate, forged, 9, 15);
  const candidate = structuredClone(input);
  candidate.tiers[0].history = [];
  rejected(build.run(candidate), /differs from the trusted release/);
  delete candidate.tiers[0].history;
  rejected(build.run(candidate), /Invalid tier disclosure context/);
  rejected(build.run(alternate), /differs from the trusted head/);
  alternate.previous_release_manifest = reference(first.stdout);
  rejected(build.run(alternate), /differs from the trusted release/);
  const second = build.run(input);
  accepted(second);
  build.promote(second.stdout);
  rejected(build.run(input), /differs from the trusted head/);
  delete input.previous_release_manifest;
  rejected(build.run(input), /differs from the trusted head/);
});

test('v6 release requires an explicit empty genesis and stays outside the public v5 build', (t) => {
  const build = buildFixture(t);
  const input = fixture(build.genesis);
  const first = build.run(input);
  accepted(first);
  revise(input, first, 9, 15);
  input.previous_release_manifest = reference(build.genesis);
  rejected(build.run(input), /genesis requires an empty disclosure history/);
  const nonemptyGenesis = { ...JSON.parse(build.genesis), tiers: JSON.parse(first.stdout).tiers };
  const nonemptyBytes = JSON.stringify(nonemptyGenesis);
  build.promote(nonemptyBytes);
  const reset = fixture(nonemptyBytes);
  rejected(build.run(reset), /genesis requires an empty disclosure history/);
  const v5Input = path.join(repo, 'reports/v6/release-manifest.json');
  rejected(spawnSync(process.execPath, ['site/build.mjs', '--input', v5Input], {
    cwd: repo, encoding: 'utf8',
  }), /confirmatory/);
  build.removeAnchor();
  rejected(build.run(reset), /trusted v6 release manifest could not be opened safely/);
});
