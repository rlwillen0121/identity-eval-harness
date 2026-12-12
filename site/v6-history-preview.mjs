import { createHash } from 'node:crypto';

const ORDER = ['OG', 'AB', 'posture_greenfield', 'posture_replatform', 'posture_repair'];
const SIZES = { v6_lite: 24, v6_deep: 72 };
const ID = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,127}$/;
const HASH = /^[a-f0-9]{64}$/;

export function manifestDigest(seal, labels) {
  return createHash('sha256').update(JSON.stringify({ seal_sha256: seal, labels })).digest('hex');
}

const compareRecords = (a, b) => a.model_id < b.model_id ? -1 : a.model_id > b.model_id ? 1 : a.revision - b.revision;

export function evaluateV6Disclosures(input) {
  if (input?.kind !== 'v6_history_preview_input' || !Array.isArray(input.tiers) || input.tiers.length !== 2) throw new Error('Invalid history preview');
  const tiers = new Map();
  const allCompanies = new Set();
  for (const tier of input.tiers) {
    if (!Object.hasOwn(SIZES, tier?.tier) || tiers.has(tier.tier) || !HASH.test(tier.seal_sha256 || '')
        || !Array.isArray(tier.manifest) || !tier.manifest.length
        || tier.manifest.some((x) => !ORDER.includes(x))
        || JSON.stringify(tier.manifest) !== JSON.stringify(ORDER.filter((x) => tier.manifest.includes(x)))
        || tier.manifest_sha256 !== manifestDigest(tier.seal_sha256, tier.manifest)
        || !Array.isArray(tier.cohort) || tier.cohort.length !== SIZES[tier.tier]
        || !Array.isArray(tier.history) || !Array.isArray(tier.candidates)) throw new Error('Invalid tier disclosure context');
    const cohort = new Set(tier.cohort);
    if (cohort.size !== SIZES[tier.tier] || [...cohort].some((id) => typeof id !== 'string' || !ID.test(id) || allCompanies.has(id))) throw new Error('Invalid tier cohort');
    for (const id of cohort) allCompanies.add(id);
    const keys = new Set();
    const parse = (row, complete) => {
      if (!row || typeof row.model_id !== 'string' || !ID.test(row.model_id)
          || !Number.isSafeInteger(row.revision) || row.revision < 0
          || row.seal_sha256 !== tier.seal_sha256 || row.manifest_sha256 !== tier.manifest_sha256
          || !row.cells || typeof row.cells !== 'object' || Array.isArray(row.cells)) throw new Error('Invalid disclosure record');
      const key = JSON.stringify([row.model_id, row.revision]);
      if (keys.has(key)) throw new Error('Duplicate disclosure record');
      keys.add(key);
      const labels = Object.keys(row.cells);
      if (labels.some((label) => !tier.manifest.includes(label))
          || (complete && (labels.length !== tier.manifest.length || tier.manifest.some((label) => !Object.hasOwn(row.cells, label))))) throw new Error('Disclosure does not match manifest');
      const sets = new Map();
      for (const label of labels) {
        const ids = row.cells[label];
        if (!Array.isArray(ids) || ids.some((id) => typeof id !== 'string' || !cohort.has(id))) throw new Error('Invalid disclosure subjects');
        sets.set(label, new Set(ids));
      }
      return { model_id: row.model_id, revision: row.revision, sets };
    };
    const history = tier.history.map((row) => parse(row, false)).sort(compareRecords);
    const candidates = tier.candidates.map((row) => parse(row, true)).sort(compareRecords);
    const lastRevision = new Map();
    for (const row of history) lastRevision.set(row.model_id, Math.max(lastRevision.get(row.model_id) ?? -1, row.revision));
    for (const row of candidates) {
      if (row.revision <= (lastRevision.get(row.model_id) ?? -1)) throw new Error('Nonsequential disclosure revision');
      lastRevision.set(row.model_id, row.revision);
    }
    let released = [];
    const safe = (sets) => {
      const atoms = new Map();
      for (const id of cohort) {
        const sig = sets.map((set) => set.has(id) ? '1' : '0').join('');
        atoms.set(sig, (atoms.get(sig) || 0) + 1);
      }
      return [...atoms.values()].every((size) => size >= 3);
    };
    for (const row of history) for (const label of tier.manifest) if (row.sets.has(label)) {
      const set = row.sets.get(label);
      if (set.size < 3) throw new Error('Unsafe supplied history');
      released.push(set);
    }
    if (!safe(released)) throw new Error('Unsafe supplied history');
    const added = candidates.map((row) => {
      const sets = new Map();
      for (const label of tier.manifest) {
        const set = row.sets.get(label);
        if (set.size >= 3 && safe([...released, set])) {
          sets.set(label, set);
          released.push(set);
        }
      }
      return { model_id: row.model_id, revision: row.revision, sets };
    });
    tiers.set(tier.tier, {
      tier: tier.tier, seal_sha256: tier.seal_sha256, manifest_sha256: tier.manifest_sha256,
      manifest: tier.manifest, cohort: [...cohort].sort(), history, added,
      cumulative: [...history, ...added].sort(compareRecords),
    });
  }
  return [tiers.get('v6_lite'), tiers.get('v6_deep')];
}

export function publicRows(rows, manifest) {
  return rows.map(({ model_id, revision, sets }) => ({
    model_id, revision,
    cells: manifest.filter((label) => sets.has(label)).map((label) => ({ label, count: sets.get(label).size })),
  }));
}

export function buildV6HistoryPreview(input) {
  const tiers = evaluateV6Disclosures(input);
  return { kind: 'v6_history_operator_preview', publication_eligible: false,
    notice: 'Unverified operator preview; complete historical disclosure evidence is operator supplied.',
    tiers: tiers.map(({ tier, seal_sha256, manifest_sha256, manifest, added }) => ({
      tier, seal_sha256, manifest_sha256, entries: publicRows(added, manifest),
    })) };
}
