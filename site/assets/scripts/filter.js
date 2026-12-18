// v6 uses the same agent loop across CLI and API connections (SPEC-v6 §7).
export const AGENT_NAME = 'IdentityBench';
export const AGENT_LABEL = `${AGENT_NAME} v6`;

export function effortLabel(effort) {
  return effort === 'transport_default' ? 'Default' : effort;
}

export function matchesConfiguration(entry, { query = '', vendors }) {
  if (vendors?.size && !vendors.has(entry.vendor)) return false;
  const needle = query.trim().toLowerCase();
  const connection = entry.transport ?? entry.transport_label;
  return !needle || [entry.name, entry.model_id, entry.vendor_label, connection,
    entry.transport_id, entry.reasoning_effort, effortLabel(entry.reasoning_effort), entry.id,
    AGENT_LABEL, `${AGENT_NAME} via ${connection}`]
    .join(' ').toLowerCase().includes(needle);
}
