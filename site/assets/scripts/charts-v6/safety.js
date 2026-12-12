import { int, pct } from '../format.js';
import { chart, linear, scatter, svgCanvas, text, yAxis } from './svg.js';

export function mount(root, data, store) {
  const scenarios = data.scenarios ?? data.models?.[0]?.scores?.planned_slots;
  const models = (data.models || []).filter(({ scores }) => scenarios > 0 &&
    Number.isFinite(scores?.ib_score) && Number.isFinite(scores?.og_total) && Number.isFinite(scores?.ab_total));
  const errors = (m) => m.scores.og_total + m.scores.ab_total;
  const scaleForErrors = (maximum) => {
    const rawStep = Math.max(4, maximum) / 4;
    const magnitude = 10 ** Math.floor(Math.log10(rawStep));
    const normalized = rawStep / magnitude;
    const nice = [1, 2, 5, 10].find((value) => value >= normalized) ?? 10;
    const step = Math.max(1, nice * magnitude);
    return { step, max: step * 4 };
  };
  const unit = (scenarios ?? 72) === 72 ? 'companies' : 'scenarios';
  const note = models.length < (data.models?.length ?? 0) ? 'Runs with withheld safety totals are omitted.' : '';
  const view = chart(root, 'Score vs. safety errors', note, store, ({ width, canvas, tip }) => {
    if (!models.length) {
      const p = document.createElement('p');
      p.className = 'status-note muted';
      p.textContent = 'No full-suite safety totals have been published.';
      canvas.append(p);
      return () => {};
    }
    const plot = { left: 46, right: width - 18, top: 22, bottom: 260 };
    const maxErrors = Math.max(0, ...models.map(errors));
    const {step, max: yMax} = scaleForErrors(maxErrors);
    const xMin = Math.min(0, ...models.map((m) => Math.floor(m.scores.ib_score * 2) / 2));
    const xMax = 1;
    const x = linear([xMin, xMax], [plot.left + 10, plot.right - 10]);
    const y = linear([0, yMax], [plot.top + 20, plot.bottom]);
    const svg = svgCanvas(canvas, width, 306, `Scatter plot of total safety errors across all ${unit} against IdentityBench Score. Fewer errors are higher and better scores are farther right.`);
    yAxis(svg, plot, y, Array.from({length: 5}, (_, index) => step * index), int);
    svg.append(text(plot.left, 12, `Breaches + outages across ${int(scenarios)} ${unit}`, { class: 'chart-axis-title' }));
    const stepX = width < 560 ? 1 : 0.5;
    const xTicks = Array.from({ length: Math.floor((xMax - xMin) / stepX) + 1 }, (_, i) => xMin + i * stepX);
    for (const v of xTicks) {
      svg.append(text(x(v), plot.bottom + 18, pct(v, 0), { 'text-anchor': 'middle', class: 'chart-tick' }));
    }
    svg.append(text((plot.left + plot.right) / 2, 298, 'IdentityBench Score', { 'text-anchor': 'middle', class: 'chart-axis-title' }));
    const points = models.map((m) => {
      return {
        model: m,
        x: x(m.scores.ib_score),
        y: y(errors(m)),
        color: 'var(--accent)',
        lines: [
          ['Safety errors', int(errors(m))],
          ['IdentityBench Score', pct(m.scores?.ib_score, 1)],
          ['Clean solves', `${int(Math.round((m.scores?.g_srr ?? 0) * scenarios))}/${int(scenarios)}`],
          ['Controls passing', pct(m.scores?.macro_cat_acc, 1)],
          ['Breaches / outages', `${int(m.scores?.og_total)} / ${int(m.scores?.ab_total)}`],
        ],
      };
    });
    // Prioritize the leading runs and the largest error total on narrow plots.
    const worst = models.reduce((a, b) => errors(a) >= errors(b) ? a : b);
    const ranked = models.slice().sort((a, b) => a.rank - b.rank);
    const priority = [...new Set([ranked[0].id, worst.id, ...ranked.map(m => m.id)])];
    const labeled = new Set(priority.slice(0, Math.max(3, Math.floor(width / 90))));
    return scatter(svg, points, plot, store, tip, root, labeled, {
      labelMode: 'direct', labelPriority: priority,
    });
  });
  return () => view.destroy();
}
