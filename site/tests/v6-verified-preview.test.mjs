import test from 'node:test';
import assert from 'node:assert/strict';
import { renderPreview } from '../v6-verified-preview.mjs';
const h = (s) => s.repeat(64);
function fixture() { return { kind: 'v6_verified_results_preview', publication_eligible: false, evidence_context: { sealed_companies_independently_replayed: 72, legacy_development_scope_labels: true, preview_scope: 'historical fixed-round rehearsal seal; aggregate preview only' }, boards: [
  { tier: 'v6_lite', seal_payload_sha256: h('a'), scoring_revision: 'v6.0', entries: [
    { model: 'test-model', effort: 'high', transport: 'native-cli', withheld_bundle_sha256: h('b'), standings_sha256: h('c'), numerator_tenths: 20, clean_solves: 2, score_interval: {lower: 0, upper: .4}, cost: null },
  ] },
  { tier: 'v6_lite', seal_payload_sha256: h('d'), scoring_revision: 'v6.0', entries: [] },
  { tier: 'v6_deep', seal_payload_sha256: h('e'), scoring_revision: 'v6.0', entries: [] },
] }; }
test('separates each exact seal and tier and labels the publication boundary', () => {
  const html = renderPreview(fixture());
  assert.equal((html.match(/Lite · 24 companies/g) || []).length, 2);
  assert.match(html, /Deep · 72 companies/);
  assert.match(html, /not publication eligible/);
  assert.match(html, /historical fixed-round rehearsal seal/);
  assert.match(html, /not an official ranking/);
  assert.match(html, /legacy metadata error/);
  assert.match(html, /all 72 sealed companies/);
  assert.match(html, /20\/240/);
  assert.match(html, /unmeasured/);
  assert.match(html, new RegExp(h('b')));
});
test('rejects private fields and malformed or incomplete aggregates', () => {
  const mutations = [
    x => { x.boards[0].entries[0].private_trace = 'secret'; },
    x => { x.boards[0].entries[0].withheld_bundle_sha256 = null; },
    x => { x.boards[0].entries[0].standings_sha256 = null; },
    x => { x.boards[0].entries[0].numerator_tenths = 21; },
    x => { x.boards[0].entries[0].score_interval.lower = 2; },
    x => { x.boards[0].entries[0].model = '<script>'; },
    x => { x.boards[0].entries[0].cost = {usd: 1, scope:'other'}; },
    x => { x.publication_eligible = true; },
    x => { x.evidence_context.sealed_companies_independently_replayed = 71; },
    x => { x.evidence_context.legacy_development_scope_labels = false; },
    x => { x.evidence_context.private_data = 'secret'; },
    x => { x.boards[1] = structuredClone(x.boards[0]); },
    x => { x.boards[0].tier = '__proto__'; },
    x => { x.boards[0].entries.push(structuredClone(x.boards[0].entries[0])); },
  ];
  for (const mutate of mutations) { const x = fixture(); mutate(x); assert.throws(() => renderPreview(x)); }
});
