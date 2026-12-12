import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { buildFullSiteData, serializeV53SiteData } from '../build.mjs';
import { manifestDigest } from '../v6-history-preview.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const reportPath = path.join(root, 'reports/v53/confirmatory.json');
const siteDataPath = path.join(root, 'site/data/leaderboard.json');

function exerciseBuild(t, input) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ib-site-boundary-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const inputPath = path.join(dir, 'input.json');
  const outputPath = path.join(dir, 'leaderboard.json');
  fs.writeFileSync(inputPath, typeof input === 'string' ? input : JSON.stringify(input));
  fs.writeFileSync(outputPath, 'existing output');
  const result = spawnSync(process.execPath, ['site/build.mjs', '--input', inputPath, '--out', outputPath], {
    cwd: root, encoding: 'utf8',
  });
  assert.notEqual(result.status, 0);
  assert.equal(fs.readFileSync(outputPath, 'utf8'), 'existing output');
}

test('actual public build refuses unverified v6 diagnostics, including overlapping failure cuts', (t) => {
  for (const tier of ['v6_lite', 'v6_deep']) {
    exerciseBuild(t, {
      status: 'offline_diagnostic_unranked', publication_eligible: false, tier,
      entries: [{ company_tenths_numerator: 100, private_company: 'synthetic-private-company',
        failures: { all: 4, posture_a: 3, posture_b: 1 },
        reliability: { measured: false } }],
    });
  }
});

test('actual public build rejects private v6 slices smuggled into a v5.3 report', (t) => {
  const report = JSON.parse(fs.readFileSync(reportPath));
  report.entries[0].v6_breakdowns = {
    by_posture: { a: ['synthetic-company-1', 'synthetic-company-2', 'synthetic-company-3'], b: ['synthetic-company-4'] },
    by_domain: { x: ['synthetic-company-1', 'synthetic-company-4'] },
  };
  exerciseBuild(t, report);
});

test('actual public build rejects a row without its withheld bundle commitment', (t) => {
  const report = JSON.parse(fs.readFileSync(reportPath));
  delete report.entries[0].withheld_bundle_sha256;
  exerciseBuild(t, report);
});

test('shipped site remains the v5.3.1 full board, with no v6 synthetic output', () => {
  const actual = fs.readFileSync(siteDataPath, 'utf8');
  assert.equal(actual, serializeV53SiteData(buildFullSiteData()));
  const data = JSON.parse(actual);
  assert.equal(data.suite.id, 'v53_full');
  assert.equal(data.suite.scenarios, 96);
  assert.doesNotMatch(actual, /synthetic-private-company|synthetic-company-[1-4]|v6_breakdowns/);
});

function previewFixture() {
  return { kind: 'v6_operator_preview_input', tiers: [
    { tier: 'v6_deep', planned_companies: 72, entries: [{ model_id: 'deep-model', complete: true,
      withheld_bundle_sha256: 'a'.repeat(64), reliability_measured: true,
      failure_types: { one: ['synthetic-company-1'], three: ['a', 'b', 'c'] },
      posture: { total: 4, other: 3 }, private_trace: 'synthetic-private-company' }] },
    { tier: 'v6_lite', planned_companies: 24, entries: [{ model_id: 'lite-model', complete: true,
      withheld_bundle_sha256: 'b'.repeat(64), reliability_measured: false,
      domain: { overlapping: ['synthetic-company-1', 'synthetic-company-2'] } }] },
  ] };
}

function runPreview(t, input, options = [], mode = '--v6-operator-preview') {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ib-v6-preview-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const inputPath = path.join(dir, 'preview.json');
  fs.writeFileSync(inputPath, JSON.stringify(input));
  return spawnSync(process.execPath, ['site/build.mjs', mode, inputPath, ...options],
    { cwd: root, encoding: 'utf8' });
}

test('operator preview keeps tiers separate, commits each row, and omits all failure cuts', (t) => {
  const result = runPreview(t, previewFixture());
  assert.equal(result.status, 0, result.stderr);
  const output = JSON.parse(result.stdout);
  assert.equal(output.publication_eligible, false);
  assert.match(output.notice, /Unverified operator preview/);
  assert.deepEqual(output.tiers.map((tier) => [tier.tier, tier.planned_companies, tier.complete_entries]),
    [['v6_lite', 24, 1], ['v6_deep', 72, 1]]);
  assert.deepEqual(output.tiers[0].entries, [{ model_id: 'lite-model', withheld_bundle_sha256: 'b'.repeat(64), reliability: 'unmeasured', failure_count: null, failure_cells: [] }]);
  assert.deepEqual(output.tiers[1].entries, [{ model_id: 'deep-model', withheld_bundle_sha256: 'a'.repeat(64), reliability: 'measured', failure_count: null, failure_cells: [] }]);
  assert.doesNotMatch(result.stdout, /synthetic-company|synthetic-private|failure_types|posture|domain|overlapping/);
});

test('operator preview fails closed on missing commitments, incomplete rows, malformed tiers and site output options', (t) => {
  const cases = [
    (x) => { delete x.tiers[0].entries[0].withheld_bundle_sha256; },
    (x) => { x.tiers[0].entries[0].complete = false; },
    (x) => { x.tiers[0].entries[0].reliability_measured = null; },
    (x) => { x.tiers[0].tier = 'v6_lite'; },
    (x) => { x.tiers[0].planned_companies = 24; },
    (x) => { x.tiers[0].tier = '__proto__'; },
  ];
  for (const mutate of cases) {
    const fixture = previewFixture(); mutate(fixture);
    const result = runPreview(t, fixture);
    assert.notEqual(result.status, 0);
    assert.equal(result.stdout, '');
  }
  const result = runPreview(t, previewFixture(), ['--out', siteDataPath]);
  assert.notEqual(result.status, 0);
  assert.equal(result.stdout, '');
});

test('operator HTML displays separate tiers and commitments without sensitive breakdowns', (t) => {
  const result = runPreview(t, previewFixture(), ['--format', 'html']);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /<h2>Lite<\/h2>/);
  assert.match(result.stdout, /<h2>Deep<\/h2>/);
  assert.match(result.stdout, /withheld_bundle_sha256/);
  assert.match(result.stdout, new RegExp('b'.repeat(64)));
  assert.match(result.stdout, new RegExp('a'.repeat(64)));
  assert.match(result.stdout, /<td>unmeasured<\/td>/);
  assert.match(result.stdout, /<td>measured<\/td>/);
  assert.match(result.stdout, /Unverified operator preview/);
  assert.doesNotMatch(result.stdout, /synthetic-company|synthetic-private|failure_types|posture|domain|overlapping/);
  const invalid = previewFixture();
  invalid.tiers[0].entries[0].model_id = '<script>alert(1)</script>';
  const rejected = runPreview(t, invalid, ['--format', 'html']);
  assert.notEqual(rejected.status, 0);
  assert.equal(rejected.stdout, '');
  const missingCommitment = previewFixture();
  delete missingCommitment.tiers[0].entries[0].withheld_bundle_sha256;
  const missing = runPreview(t, missingCommitment, ['--format', 'html']);
  assert.notEqual(missing.status, 0);
  assert.equal(missing.stdout, '');
});

test('HTML renderer escapes dynamic strings as defense in depth', async () => {
  const { renderV6OperatorPreview } = await import('../v6-preview.mjs');
  const html = renderV6OperatorPreview({ notice: '<unsafe & "quoted">', tiers: [
    { tier: 'v6_lite', planned_companies: 24, complete_entries: 1,
      entries: [{ model_id: '<model>', withheld_bundle_sha256: 'a&b', reliability: 'unmeasured' }] },
  ] });
  assert.match(html, /&lt;unsafe &amp; &quot;quoted&quot;&gt;/);
  assert.match(html, /&lt;model&gt;/);
  assert.match(html, /a&amp;b/);
  assert.doesNotMatch(html, /<model>/);
});

function withFailureEvidence(liteCount, deepCount) {
  const input = previewFixture();
  for (const tier of input.tiers) {
    const size = tier.planned_companies;
    const count = tier.tier === 'v6_lite' ? liteCount : deepCount;
    const cohort = Array.from({ length: size }, (_, i) => `private-${tier.tier}-${i}`);
    tier.entries[0].failure_cell = { cohort, contributors: cohort.slice(0, count) };
    // An overlapping cut and its complement must never reach either output.
    tier.entries[0].failure_slices = { posture: { total: count, other: count - 1 }, domain: { intersection: 1 } };
  }
  return input;
}

test('operator preview releases one sufficiently supported cell per tier in JSON and HTML', (t) => {
  const input = withFailureEvidence(3, 69);
  for (const format of ['json', 'html']) {
    const result = runPreview(t, input, ['--format', format]);
    assert.equal(result.status, 0, result.stderr);
    assert.doesNotMatch(result.stdout, /private-v6_|failure_slices|intersection|posture|contributors|cohort/);
    if (format === 'json') {
      const output = JSON.parse(result.stdout);
      assert.deepEqual(output.tiers.map((tier) => tier.entries[0].failure_count), [3, 69]);
    } else {
      assert.match(result.stdout, /<td>3<\/td>/);
      assert.match(result.stdout, /<td>69<\/td>/);
    }
  }
});

test('small cells, repeated company contributions, and small complements are withheld', (t) => {
  for (const [lite, deep] of [[1, 2], [22, 71]]) {
    const input = withFailureEvidence(lite, deep);
    input.tiers[1].entries[0].failure_cell.contributors.push(...input.tiers[1].entries[0].failure_cell.contributors);
    const json = runPreview(t, input);
    assert.equal(json.status, 0, json.stderr);
    assert.deepEqual(JSON.parse(json.stdout).tiers.map((tier) => tier.entries[0].failure_count), [null, null]);
    const html = runPreview(t, input, ['--format', 'html']);
    assert.equal(html.status, 0, html.stderr);
    assert.equal((html.stdout.match(/<td>withheld<\/td>/g) || []).length, 4);
    assert.doesNotMatch(html.stdout, /private-v6_|failure_slices|intersection/);
  }
});

test('failure aggregates without complete subject evidence are rejected', (t) => {
  const cases = [
    (cell) => { delete cell.cohort; cell.count = 3; },
    (cell) => { delete cell.contributors; cell.count = 3; },
    (cell) => { cell.cohort.pop(); },
    (cell) => { cell.cohort[1] = cell.cohort[0]; },
    (cell) => { cell.contributors.push('not-in-cohort'); },
  ];
  for (const mutate of cases) {
    const input = withFailureEvidence(3, 3);
    mutate(input.tiers[0].entries[0].failure_cell);
    for (const format of ['json', 'html']) {
      const result = runPreview(t, input, ['--format', format]);
      assert.notEqual(result.status, 0);
      assert.equal(result.stdout, '');
    }
  }
});

function withNamedBreakdown(unsafe) {
  const input = previewFixture();
  for (const tier of input.tiers) {
    const cohort = Array.from({ length: tier.planned_companies }, (_, i) => `opaque-${tier.tier}-${i}`);
    const og = cohort.slice(0, 6);
    // Unsafe overlap has one subject; safe overlap partitions into four atoms >= 3.
    const ab = unsafe ? [cohort[5], ...cohort.slice(6, 11)] : [...cohort.slice(3, 9)];
    tier.entries[0].failure_breakdown = { cohort, cells: { AB: ab, OG: og } };
  }
  return input;
}

test('ordinary public writer rejects generated v6 previews with actual disclosure counts', (t) => {
  const operatorInput = withNamedBreakdown(false);
  const historyInput = {
    kind: 'v6_history_preview_input',
    tiers: operatorInput.tiers.map(({ tier, entries }) => {
      const [{ model_id, failure_breakdown }] = entries;
      const seal_sha256 = (tier === 'v6_lite' ? 'a' : 'b').repeat(64);
      const manifest = ['OG', 'AB'];
      const manifest_sha256 = manifestDigest(seal_sha256, manifest);
      return {
        tier, seal_sha256, manifest, manifest_sha256, cohort: failure_breakdown.cohort, history: [],
        candidates: [{ model_id, revision: 0, seal_sha256, manifest_sha256, cells: failure_breakdown.cells }],
      };
    }),
  };
  for (const preview of [
    runPreview(t, operatorInput),
    runPreview(t, operatorInput, ['--format', 'html']),
    runPreview(t, historyInput, [], '--v6-history-preview'),
  ]) {
    assert.equal(preview.status, 0, preview.stderr);
    assert.match(preview.stdout, /"count": 6|OG: 6/);
    exerciseBuild(t, preview.stdout);
  }
});

test('named failure slices suppress unsafe intersections and differences on both tiers', (t) => {
  for (const unsafeAB of [true, false]) {
    const input = withNamedBreakdown(unsafeAB);
    if (!unsafeAB) {
      // Independently safe cells with a two-company difference.
      for (const tier of input.tiers) {
        const cohort = tier.entries[0].failure_breakdown.cohort;
        tier.entries[0].failure_breakdown.cells.AB = cohort.slice(2, 8);
      }
    }
    for (const format of ['json', 'html']) {
      const result = runPreview(t, input, ['--format', format]);
      assert.equal(result.status, 0, result.stderr);
      assert.doesNotMatch(result.stdout, /opaque-v6_|contributors|cohort/);
      if (format === 'json') {
        for (const tier of JSON.parse(result.stdout).tiers) assert.deepEqual(tier.entries[0].failure_cells, [{ label: 'OG', count: 6 }]);
      } else {
        assert.match(result.stdout, /OG: 6/);
        assert.doesNotMatch(result.stdout, /AB: 6/);
      }
    }
  }
});

test('safe overlapping named cells publish in canonical order on both tiers', (t) => {
  const input = withNamedBreakdown(false);
  for (const format of ['json', 'html']) {
    const result = runPreview(t, input, ['--format', format]);
    assert.equal(result.status, 0, result.stderr);
    assert.doesNotMatch(result.stdout, /opaque-v6_|contributors|cohort/);
    if (format === 'json') {
      for (const tier of JSON.parse(result.stdout).tiers) assert.deepEqual(tier.entries[0].failure_cells, [{ label: 'OG', count: 6 }, { label: 'AB', count: 6 }]);
    } else assert.match(result.stdout, /OG: 6, AB: 6/);
  }
});

test('named cells reject unsupported labels, missing evidence, foreign subjects, and mixed protocols', (t) => {
  const mutations = [
    (row) => { row.failure_breakdown.cells['secret-name'] = []; },
    (row) => { row.failure_breakdown.cells.OG = 6; },
    (row) => { row.failure_breakdown.cells.OG.push('outside-cohort'); },
    (row) => { row.failure_breakdown.cohort.pop(); },
    (row) => { row.failure_cell = { cohort: [], contributors: [] }; },
  ];
  for (const mutate of mutations) {
    const input = withNamedBreakdown(false);
    mutate(input.tiers[0].entries[0]);
    const result = runPreview(t, input);
    assert.notEqual(result.status, 0);
    assert.equal(result.stdout, '');
  }
});
