import { mount as pareto } from './pareto.js?v=6';
import { mount as safety } from './safety.js?v=6';
import { mount as categories } from './categories.js?v=5';

export function fullChartData({ confirmatory, categories = [], regimes = [] }) {
  const scenarios = confirmatory?.scenarios;
  const entries = confirmatory?.entries ?? [];
  const counts = new Map();
  for (const entry of entries) counts.set(entry.name, (counts.get(entry.name) ?? 0) + 1);
  const models = entries.map((entry) => {
    const analysis = entry.analysis ?? {};
    const effort = entry.reasoning_effort === 'transport_default' ? 'default' : entry.reasoning_effort;
    const name = counts.get(entry.name) > 1 && effort ? `${entry.name} · ${effort}` : entry.name;
    return {
      id: entry.id, model_id: entry.model_id, name, rank: entry.rank,
      vendor: entry.vendor, vendor_label: entry.vendor_label,
      reasoning_effort: entry.reasoning_effort, transport: entry.transport, transport_id: entry.transport_id,
      scores: {
        ib_score: entry.ib_score ?? 0,
        safety_adjusted_score: entry.safety_adjusted_score_tenths / (10 * scenarios),
        g_srr: entry.resolved_slots / scenarios,
        og_total: entry.og_total, ab_total: entry.ab_total,
        macro_cat_acc: analysis.macro_cat_acc,
        category_pass_rates: analysis.category_pass_rates,
      },
      usage: {
        estimated_cost_usd: Number.isFinite(analysis.estimated_cost_usd) ? analysis.estimated_cost_usd : undefined,
        total_tokens: analysis.total_tokens,
        mean_task_time_s: analysis.mean_task_time_s,
        total_time_s: Number.isFinite(analysis.mean_task_time_s) ? analysis.mean_task_time_s * confirmatory.scenarios : null,
      },
    };
  });
  return { models, scenarios, categories, regimes };
}

export function mountAnalysis(root, data, store, onSelect) {
  const chartData = fullChartData(data);
  const linkedStore = {
    ...store,
    set(patch) {
      if (patch.selected) {
        store.set({ ...patch, vendors: new Set(), query: '', hover: null });
        onSelect(patch.selected);
      } else {
        store.set(patch);
      }
    },
  };
  const panels = { pareto, safety, categories };
  return Object.entries(panels).map(([id, mount]) => mount(root.querySelector(`#chart-${id}`), chartData, linkedStore));
}
