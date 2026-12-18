#!/usr/bin/env node
// Offline derived closeout only. Never dispatches, retries, scores, or edits a bundle.
import { readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { resolve, dirname, basename, join, relative, isAbsolute, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';

const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const require = (ok, message) => { if (!ok) throw new Error(message); };

export function closeInterruptedDiscovery(source, output) {
  source = realpathSync(source);
  output = join(realpathSync(dirname(resolve(output))), basename(resolve(output)));
  const rel = relative(source, output);
  require(rel.startsWith('..' + sep) || isAbsolute(rel), 'receipt must be outside original bundle');
  const planPath = join(source, 'diagnostic-plan.json');
  const ledgerPath = join(source, 'dispatch-ledger.jsonl');
  const planBytes = readFileSync(planPath), ledgerBytes = readFileSync(ledgerPath);
  const plan = JSON.parse(planBytes);
  require(plan.kind === 'first_turn_discovery_diagnostic' && plan.suite === 'v6_dev' &&
    plan.ranked === false && plan.retries === 0, 'expected unranked no-retry discovery bundle');
  const lines = ledgerBytes.toString('utf8').trim().split('\n');
  const rows = lines.map(line => JSON.parse(line));
  const reservations = new Map();
  const supported = new Set(['reservation', 'dev_effective_request', 'provider_wire_response', 'raw_response', 'classification']);
  for (const row of rows) {
    require(supported.has(row.event), 'unsupported ledger event; manual review required');
    if (row.event === 'reservation') {
      const r = row.reservation;
      require(typeof r?.id === 'string' && r.id && r.attempt === 1 &&
        typeof r.slot_id === 'string' && r.slot_id.startsWith('discovery-only--') &&
        !reservations.has(r.id), 'invalid or duplicate discovery reservation');
      reservations.set(r.id, { reservation: r, events: [], classification: null });
    } else {
      const r = reservations.get(row.reservation_id ?? row.reservation?.id);
      require(r, 'event missing preceding reservation');
      if (row.reservation) require(JSON.stringify(row.reservation) === JSON.stringify(r.reservation), 'reservation binding changed');
      r.events.push(row.event);
      if (row.event === 'classification') {
        require(!r.classification && typeof row.outcome?.outcome === 'string', 'invalid or duplicate classification');
        r.classification = row;
      }
    }
  }
  require(reservations.size > 0 && reservations.size <= plan.max_provider_calls, 'invalid reservation count');
  const known = [], derived = [];
  for (const { reservation, events, classification } of reservations.values()) {
    if (classification) {
      known.push({ reservation_id: reservation.id, slot_id: reservation.slot_id,
        original_outcome: classification.outcome.outcome, usage: classification.usage ?? null });
      continue;
    }
    require(!events.includes('raw_response') && !events.includes('provider_wire_response'),
      'unclassified response evidence requires manual review');
    derived.push({ event: 'derived_interruption_quarantine', reservation_id: reservation.id,
      slot_id: reservation.slot_id, original_ledger_disposition: 'reserved_without_terminal_receipt',
      derived_disposition: 'quarantined', reason: 'operator_stopped_missing_response_receipt',
      usage: null, provider_outcome: null, retry_permitted: false });
  }
  require(derived.length > 0, 'no missing-response reservation to close');
  const receipt = { schema: 'identitybench.v6.discovery-interruption-closeout.v1',
    derived_only: true, ranked: false, scoring_performed: false, provider_calls: 0,
    original_bundle_modified: false, created_at: new Date().toISOString(),
    source: { bundle: source, plan_sha256: hash(planBytes), ledger_sha256: hash(ledgerBytes) },
    reservations: reservations.size, preserved_classifications: known, derived_events: derived,
    limitations: ['Derived quarantine is an operator closeout, not an original ledger classification.',
      'Missing provider usage remains unknown; null never means zero. No retry or resume is authorized.'] };
  require(hash(readFileSync(planPath)) === receipt.source.plan_sha256 &&
    hash(readFileSync(ledgerPath)) === receipt.source.ledger_sha256, 'source changed during closeout');
  writeFileSync(output, JSON.stringify(receipt, null, 2) + '\n', { flag: 'wx', mode: 0o600 });
  return receipt;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    if (process.argv.length !== 4) throw new Error('arguments');
    const receipt = closeInterruptedDiscovery(process.argv[2], process.argv[3]);
    console.log(JSON.stringify({ reservations: receipt.reservations,
      preserved: receipt.preserved_classifications.length, quarantined: receipt.derived_events.length,
      provider_calls: 0, usage_for_interrupted: null }));
  } catch {
    process.stderr.write('Offline closeout refused; check discovery ledger, missing-response evidence and fresh receipt destination.\n');
    process.exitCode = 1;
  }
}
