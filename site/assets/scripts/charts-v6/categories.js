import { heatmap } from './heatmap.js';

const headings = {
  d1_reconcile: ['Connect &', 'reconcile'],
  d2_lifecycle: ['Joiners, movers', 'and leavers'],
  d3_reviews: ['Requests &', 'access reviews'],
  d4_leases: ['Least privilege', 'and leases'],
  d5_sso: ['SSO & session', 'policy'],
  d6_agents: ['Workloads &', 'AI agents'],
  d7_cloud: ['Cloud', 'permissions'],
  d8_cutovers: ['Safe cutovers', 'and rollover'],
  identity_resolution: ['Matching', 'identities'],
  human_lifecycle: ['Joiners, movers', 'and leavers'],
  nhi_agent_governance: ['Machine identities', 'and AI agents'],
  integration_fulfillment: ['App', 'provisioning'],
  access_policy: ['Access', 'policies'],
  cloud_entitlements: ['Cloud', 'permissions'],
  certification_remediation: ['Access', 'reviews'],
  change_cutover_safety: ['Safe', 'cutovers'],
};

export function mount(root, data, store) {
  return heatmap(root, data, store, {
    title: 'Control pass rates by domain',
    subtitle: '',
    empty: 'No full-suite results by IAM domain are available yet.',
    scrollLabel: 'columns',
    columnWidth: 90,
    columns: [
      { id: 'overall', lines: ['Overall', 'controls', 'n = ' + data.scenarios], title: 'Overall control pass rate' },
      ...(data.categories ?? []).map((col) => {
        const lines = headings[col.id];
        return {
          id: col.id,
          lines: [...(lines ?? [col.short]), 'n = ' + col.companies],
          title: (lines?.join(' ') ?? col.title) + ' (' + col.companies + ' companies)',
        };
      }),
    ],
    rates: (model) => ({ ...model.scores.category_pass_rates, overall: model.scores.macro_cat_acc }),
  });
}
