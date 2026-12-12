import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, statSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { closeInterruptedDiscovery } from './close-interrupted.mjs';

function fixture(t, extra = []) {
  const dir = mkdtempSync(join(tmpdir(), 'v6-closeout-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const source = join(dir, 'original'); mkdirSync(source);
  const reservation = { id: 'r1', slot_id: 'discovery-only--fixture', attempt: 1 };
  writeFileSync(join(source, 'diagnostic-plan.json'), JSON.stringify({ kind: 'first_turn_discovery_diagnostic',
    suite: 'v6_dev', ranked: false, retries: 0, max_provider_calls: 12 }));
  const ledger = join(source, 'dispatch-ledger.jsonl');
  writeFileSync(ledger, [{ event: 'reservation', reservation }, ...extra].map(JSON.stringify).join('\n') + '\n');
  return { source, output: join(dir, 'closeout.json'), ledger, reservation };
}

test('missing response gets derived quarantine with unknown usage and unchanged source', t => {
  const f = fixture(t), before = readFileSync(f.ledger);
  const receipt = closeInterruptedDiscovery(f.source, f.output);
  assert.equal(receipt.derived_events[0].usage, null);
  assert.equal(receipt.derived_events[0].provider_outcome, null);
  assert.equal(receipt.derived_events[0].retry_permitted, false);
  assert.equal(receipt.provider_calls, 0);
  assert.deepEqual(readFileSync(f.ledger), before);
  assert.equal(statSync(f.output).mode & 0o777, 0o600);
  assert.throws(() => closeInterruptedDiscovery(f.source, f.output), /EEXIST/);
});

test('known dispositions retain their original label and usage', t => {
  const f = fixture(t);
  const rows = ['generation', 'terminal', 'retryable_pre_inference', 'quarantined', 'duplicate'].flatMap((outcome, i) => [
    { event: 'reservation', reservation: { id: `known-${i}`, slot_id: `discovery-only--known-${i}`, attempt: 1 } },
    { event: 'classification', reservation_id: `known-${i}`, outcome: { outcome }, usage: { input_tokens: i + 1 } }
  ]);
  writeFileSync(f.ledger, rows.map(JSON.stringify).join('\n') + '\n' + readFileSync(f.ledger));
  const receipt = closeInterruptedDiscovery(f.source, f.output);
  assert.equal(receipt.derived_events.length, 1);
  assert.deepEqual(receipt.preserved_classifications.map(r => r.original_outcome),
    ['generation', 'terminal', 'retryable_pre_inference', 'quarantined', 'duplicate']);
  assert.equal(receipt.preserved_classifications[3].usage.input_tokens, 4);
});

for (const event of ['raw_response', 'provider_wire_response']) {
  test(`unclassified ${event} cannot be relabeled as missing response`, t => {
    const f = fixture(t, [{ event, reservation_id: 'r1' }]);
    assert.throws(() => closeInterruptedDiscovery(f.source, f.output), /manual review/);
    assert.equal(existsSync(f.output), false);
  });
}
test('closed reservation and retry events do not authorize interrupted closeout', t => {
  const f = fixture(t, [{ event: 'classification', reservation_id: 'r1', outcome: { outcome: 'generation' } }]);
  assert.throws(() => closeInterruptedDiscovery(f.source, f.output), /no missing-response/);
  writeFileSync(f.ledger, readFileSync(f.ledger) + JSON.stringify({ event: 'retry_reservation' }) + '\n');
  assert.throws(() => closeInterruptedDiscovery(f.source, f.output), /unsupported/);
});
test('rejects original-bundle destination and malformed ledger without writing', t => {
  const f = fixture(t);
  assert.throws(() => closeInterruptedDiscovery(f.source, join(f.source, 'closeout.json')), /outside/);
  writeFileSync(f.ledger, readFileSync(f.ledger) + '{');
  assert.throws(() => closeInterruptedDiscovery(f.source, f.output));
  assert.equal(existsSync(f.output), false);
});
