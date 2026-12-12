import { createHash, createHmac } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { evaluateV6Disclosures, publicRows } from './v6-history-preview.mjs';

const KIND = 'v6_disclosure_release_manifest';
const HASH = /^[a-f0-9]{64}$/;

const reference = (version, bytes) => ({
  version, sha256: createHash('sha256').update(bytes).digest('hex'),
});

function summarize(tier, rows, key) {
  const { seal_sha256, manifest_sha256, manifest } = tier;
  const evidence = rows.map(({ model_id, revision, sets }) => ({
    model_id, revision,
    cells: manifest.filter((label) => sets.has(label))
      .map((label) => [label, [...sets.get(label)].sort()]),
  }));
  const commitment = createHmac('sha256', key).update(JSON.stringify({
    domain: KIND,
    tier: tier.tier,
    seal_sha256,
    manifest_sha256,
    cohort: tier.cohort,
    evidence,
  })).digest('hex');
  return {
    tier: tier.tier, seal_sha256, manifest_sha256,
    entries: publicRows(rows, manifest),
    history_commitment: commitment,
  };
}

export function buildV6ReleaseHistory(input, trustedManifest, trustedBytes) {
  if (input?.kind !== 'v6_release_history_input'
      || typeof input.history_commitment_key !== 'string'
      || !HASH.test(input.history_commitment_key)) throw new Error('Invalid v6 release history input');
  const prior = trustedManifest;
  if (prior?.kind !== KIND || !Number.isSafeInteger(prior.version) || prior.version < 0
      || prior.version === Number.MAX_SAFE_INTEGER || prior.publication_eligible !== false
      || !Array.isArray(prior.tiers) || Object.keys(prior).length !== 5
      || !Object.hasOwn(prior, 'previous_release_manifest')) throw new Error('Invalid trusted v6 release manifest');
  const previous = reference(prior.version, trustedBytes);
  if (!isDeepStrictEqual(input.previous_release_manifest, previous)) {
    throw new Error('Previous v6 release manifest differs from the trusted head');
  }
  const key = Buffer.from(input.history_commitment_key, 'hex');
  const tiers = evaluateV6Disclosures({ ...input, kind: 'v6_history_preview_input' });
  if (prior.version === 0) {
    if (prior.previous_release_manifest !== null || prior.tiers.length !== 0
        || tiers.some((tier) => tier.history.length !== 0)) {
      throw new Error('V6 release genesis requires an empty disclosure history');
    }
  } else {
    if (prior.previous_release_manifest?.version !== prior.version - 1
        || typeof prior.previous_release_manifest.sha256 !== 'string'
        || !HASH.test(prior.previous_release_manifest.sha256)
        || Object.keys(prior.previous_release_manifest).length !== 2
        || !isDeepStrictEqual(prior.tiers, tiers.map((tier) => summarize(tier, tier.history, key)))) {
      throw new Error('V6 historical disclosure evidence differs from the trusted release');
    }
  }
  if (tiers.every((tier) => tier.added.length === 0)) throw new Error('V6 release adds no disclosure revisions');
  return {
    kind: KIND,
    version: prior.version + 1,
    previous_release_manifest: previous,
    publication_eligible: false,
    tiers: tiers.map((tier) => summarize(tier, tier.cumulative, key)),
  };
}
