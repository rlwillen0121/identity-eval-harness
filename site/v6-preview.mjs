/** Unverified operator-only preview. This is not a publication admission check. */
const SIZES = { v6_lite: 24, v6_deep: 72 };
const DIGEST = /^[a-f0-9]{64}$/;
const ID = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,127}$/;

// A single fixed, operator-selected failure cell may be shown per entry. Never
// project its subject IDs or any other slice. The complement is also protected.
function projectFailureCell(cell, planned) {
  if (cell === undefined || cell === null) return null;
  if (!cell || !Array.isArray(cell.cohort) || cell.cohort.length !== planned
      || !Array.isArray(cell.contributors)) throw new Error('Invalid failure-cell evidence');
  const validId = (id) => typeof id === 'string' && ID.test(id);
  if (!cell.cohort.every(validId) || !cell.contributors.every(validId)) throw new Error('Invalid failure-cell evidence');
  const cohort = new Set(cell.cohort);
  if (cohort.size !== planned || cell.contributors.some((id) => !cohort.has(id))) {
    throw new Error('Invalid failure-cell evidence');
  }
  const count = new Set(cell.contributors).size;
  return count >= 3 && planned - count >= 3 ? count : null;
}

// Fixed labels and ordering; never use caller-supplied strings as output labels.
const FAILURE_LABELS = ['OG', 'AB', 'posture_greenfield', 'posture_replatform', 'posture_repair'];
function projectFailureBreakdown(breakdown, planned) {
  if (breakdown === undefined || breakdown === null) return [];
  if (!breakdown || !Array.isArray(breakdown.cohort) || breakdown.cohort.length !== planned
      || !breakdown.cells || typeof breakdown.cells !== 'object' || Array.isArray(breakdown.cells)) {
    throw new Error('Invalid failure-breakdown evidence');
  }
  const validId = (id) => typeof id === 'string' && ID.test(id);
  if (!breakdown.cohort.every(validId)) throw new Error('Invalid failure-breakdown evidence');
  const cohort = new Set(breakdown.cohort);
  if (cohort.size !== planned || Object.keys(breakdown.cells).some((label) => !FAILURE_LABELS.includes(label))) {
    throw new Error('Invalid failure-breakdown evidence');
  }
  const candidates = new Map();
  for (const label of FAILURE_LABELS) {
    if (!Object.hasOwn(breakdown.cells, label)) continue;
    const subjects = breakdown.cells[label];
    if (!Array.isArray(subjects) || !subjects.every(validId) || subjects.some((id) => !cohort.has(id))) {
      throw new Error('Invalid failure-breakdown evidence');
    }
    candidates.set(label, new Set(subjects));
  }
  // Greedily retain a candidate only if every nonempty atom formed by all
  // retained membership sets and their complements has >= 3 companies.
  const selected = [];
  for (const label of FAILURE_LABELS) {
    if (!candidates.has(label)) continue;
    const sets = [...selected.map((item) => candidates.get(item.label)), candidates.get(label)];
    const atoms = new Map();
    for (const id of cohort) {
      const signature = sets.map((set) => set.has(id) ? '1' : '0').join('');
      atoms.set(signature, (atoms.get(signature) || 0) + 1);
    }
    const count = candidates.get(label).size;
    if (count >= 3 && [...atoms.values()].every((size) => size >= 3)) selected.push({ label, count });
  }
  return selected;
}

export function buildV6OperatorPreview(input) {
  if (!input || input.kind !== 'v6_operator_preview_input' || !Array.isArray(input.tiers)
      || input.tiers.length !== 2) throw new Error('Invalid v6 operator preview input');
  const tiers = new Map();
  for (const tier of input.tiers) {
    const planned = SIZES[tier?.tier];
    if (!Object.hasOwn(SIZES, tier?.tier) || tiers.has(tier.tier) || tier.planned_companies !== planned
        || !Array.isArray(tier.entries)) throw new Error('Invalid v6 tier');
    const seen = new Set();
    const entries = tier.entries.map((row) => {
      if (!row || row.complete !== true || typeof row.model_id !== 'string' || !ID.test(row.model_id)
          || seen.has(row.model_id) || typeof row.withheld_bundle_sha256 !== 'string'
          || !DIGEST.test(row.withheld_bundle_sha256)
          || typeof row.reliability_measured !== 'boolean') throw new Error('Invalid v6 preview entry');
      seen.add(row.model_id);
      if (row.failure_cell != null && row.failure_breakdown != null) throw new Error('Conflicting failure evidence');
      return { model_id: row.model_id, withheld_bundle_sha256: row.withheld_bundle_sha256,
        reliability: row.reliability_measured ? 'measured' : 'unmeasured',
        failure_count: projectFailureCell(row.failure_cell, planned),
        failure_cells: projectFailureBreakdown(row.failure_breakdown, planned) };
    });
    tiers.set(tier.tier, { tier: tier.tier, planned_companies: planned, complete_entries: entries.length, entries });
  }
  return { kind: 'v6_operator_preview', publication_eligible: false,
    notice: 'Unverified operator preview; not a public leaderboard or admission decision.',
    tiers: [tiers.get('v6_lite'), tiers.get('v6_deep')] };
}

function escapeHtml(value) {
  return String(value).replace(/[&<>"']/g, (character) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[character]);
}

/** Render only the already projected, allow-listed operator preview. */
export function renderV6OperatorPreview(preview) {
  const tiers = preview.tiers.map((tier) => {
    const title = tier.tier === 'v6_lite' ? 'Lite' : 'Deep';
    const rows = tier.entries.map((entry) => `<tr><th scope="row">${escapeHtml(entry.model_id)}</th><td><code>${escapeHtml(entry.withheld_bundle_sha256)}</code></td><td>${escapeHtml(entry.reliability)}</td><td>${entry.failure_count === null ? 'withheld' : escapeHtml(entry.failure_count)}</td><td>${(entry.failure_cells || []).map((cell) => `${escapeHtml(cell.label)}: ${escapeHtml(cell.count)}`).join(', ') || 'withheld'}</td></tr>`).join('');
    return `<section><h2>${title}</h2><p>${tier.planned_companies} planned companies; ${tier.complete_entries} complete entries</p><table><thead><tr><th>Model</th><th>withheld_bundle_sha256</th><th>Reliability</th><th>Selected failure cell</th><th>Failure breakdown</th></tr></thead><tbody>${rows}</tbody></table></section>`;
  }).join('');
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>v6 operator preview</title></head><body><main><h1>v6 operator preview</h1><p>${escapeHtml(preview.notice)}</p>${tiers}</main></body></html>\n`;
}
