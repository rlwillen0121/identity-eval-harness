import { pct } from '../format.js';
import { bindMark, chart, el, markPosition, modelRow, nameColumn, svgCanvas, text, tipContent } from './svg.js';

// One swatch per ten percentage points, with a distinct endpoint for a perfect pass rate.
const ramp = [
  '#fff3cc', '#f4e496', '#cae699', '#94deb0', '#57cdbc', '#31b7bc',
  '#169cac', '#047794', '#1556a3', '#293681', '#151b42',
];

export function heatColor(rate) {
  if (!Number.isFinite(rate)) return null;
  const percent = Math.round(Math.max(0, Math.min(1, rate)) * 100);
  const index = rate >= 1 ? 10 : Math.min(9, Math.floor(percent / 10));
  return { fill: ramp[index], ink: index >= 7 ? '#ffffff' : '#071621' };
}

export function heatmap(root, data, store, { title, subtitle, empty, columns, rates, scrollLabel = 'columns', columnWidth }) {
  const models = data.models.filter((model) => columns.some((col) => Number.isFinite(rates(model)?.[col.id])));
  const view = chart(root, title, subtitle, store, ({ width, canvas, tip }) => {
    if (!models.length) {
      const p = document.createElement('p');
      p.className = 'status-note muted';
      p.textContent = empty;
      canvas.append(p);
      return;
    }
    const minColumnWidth = columnWidth ?? (columns.length > 4 ? 51 : 72);
    const minimumWidth = columns.length * minColumnWidth + 154;
    const needsScroll = minimumWidth > width;
    const chartWidth = Math.max(width, minimumWidth);
    canvas.classList.toggle('heatmap-scroll', needsScroll);
    if (needsScroll) {
      const cue = document.createElement('p');
      cue.className = 'chart-scroll-cue';
      const cueId = `${root.getAttribute('id') || 'heatmap'}-scroll-cue`;
      cue.setAttribute('id', cueId);
      cue.setAttribute('role', 'note');
      cue.textContent = `Scroll horizontally to see all ${columns.length} ${scrollLabel}.`;
      canvas.append(cue);
      canvas.setAttribute('tabindex', '0');
      canvas.setAttribute('role', 'region');
      canvas.setAttribute('aria-label', `Scrollable heatmap by ${scrollLabel}`);
      canvas.setAttribute('aria-describedby', cueId);
    } else {
      canvas.removeAttribute('tabindex');
      canvas.removeAttribute('role');
      canvas.removeAttribute('aria-label');
      canvas.removeAttribute('aria-describedby');
    }
    const left = nameColumn(chartWidth, models);
    const rowH = 30;
    const top = 30 + 13 * (Math.max(1, ...columns.map(col => col.lines?.length ?? 1)) - 1);
    const colW = (chartWidth - left - 16) / columns.length;
    const svg = svgCanvas(canvas, chartWidth, top + models.length * rowH + 12, title);
    columns.forEach((col, i) => {
      const x = left + (i + 0.5) * colW;
      const heading = text(x, 16, '', { 'text-anchor': 'middle', class: 'chart-column-label', 'aria-label': col.title });
      (col.lines ?? [col.short]).forEach((line, index) => {
        heading.append(el('tspan', { x, dy: index === 0 ? 0 : 13 }, [line]));
      });
      svg.append(heading);
    });

    const rows = models.map((model, ri) => {
      const y = top + ri * rowH;
      const rowCtl = modelRow(svg, model, { left, width: chartWidth, top: y, pitch: rowH, height: 26 });
      const lines = columns.map((col) => [col.title, pct(rates(model)?.[col.id], 1)]);
      const events = bindMark(rowCtl.row, model, lines, store, tip, () => markPosition(svg, root, left, y));
      rowCtl.row.addEventListener('pointerleave', events.leave);
      rowCtl.name.addEventListener('pointerenter', events.show);
      for (const [ci, col] of columns.entries()) {
        const rate = rates(model)?.[col.id];
        const color = heatColor(rate);
        const x = left + ci * colW + 3;
        const w = colW - 6;
        const cell = el('rect', { x, y: y + 2, width: w, height: 22, rx: 3,
          fill: color?.fill ?? 'var(--wash)', stroke: 'none',
          class: color ? 'chart-heat-cell' : 'chart-heat-cell chart-heat-unavailable',
          'aria-hidden': 'true' });
        const label = text(x + w / 2, y + 17, color ? pct(rate, 0) : '—',
          { 'text-anchor': 'middle', class: 'chart-cell-label', 'aria-hidden': 'true' });
        if (color) label.style.fill = color.ink;
        cell.addEventListener('pointerenter', () => {
          store.set({ hover: model.id });
          const [px, py] = markPosition(svg, root, x, y);
          tip.show(tipContent(model, [lines[ci]]), px, py, model.id);
        });
        rowCtl.row.append(cell, label);
      }
      return rowCtl;
    });
    return (state) => {
      for (const row of rows) row.sync(state);
    };
  });
  if (models.length) {
    const legend = document.createElement('div');
    legend.className = 'chart-legend chart-heatmap-legend';
    const missing = models.some(model => columns.some(col => !Number.isFinite(rates(model)?.[col.id])));
    legend.innerHTML = (missing ? '<span><i class="heatmap-unavailable-key" aria-hidden="true"></i>Withheld</span>' : '') +
      '<span class="chart-scale-key"><span>0%</span><span class="heat-scale" aria-hidden="true">' +
      ramp.map(fill => `<i style="background:${fill}"></i>`).join('') +
      '</span><span>100%</span></span>';
    view.header.append(legend);
  }
  return () => view.destroy();
}
