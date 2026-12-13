import { formatScore } from './deep-score.js';
import { compact, duration, escapeHTML as esc, int, pct, usd } from './format.js';
import { effortLabel, matchesConfiguration } from './filter.js';
import { vendorLogo } from './logos.js';

const safetyCount = value => value == null ? 'Withheld' : int(value);
const safetyCell = value => value == null ? '<span title="Withheld" aria-label="Withheld">—</span>' : int(value);

const columns = [
  ['rank', '#', 'Overall rank', 'asc'],
  ['name', 'Model', 'Model name', 'asc'],
  [
    'score',
    'Score / 100',
    '50 is break-even. Higher scores mean clean solves outweigh safety penalties.',
    'desc',
  ],
  ['clean', 'Clean solves', 'Companies solved cleanly with zero overgrants and zero access breaks', 'desc'],
  ['controls', 'Controls', 'Mean IAM domain control pass rate across 72 companies', 'desc'],
  ['og_total', 'Breaches', 'Subjects affected by unauthorized grants, summed across consequence groups', 'asc'],
  ['ab_total', 'Outages', 'Subjects affected by outages, summed across consequence groups', 'asc'],
  ['tokens', 'Tokens', 'Total recorded tokens across all 72 companies', 'asc'],
  ['cost', 'Est. cost', 'Estimated retail API cost for recorded tokens', 'asc'],
  ['time', 'Time / co.', 'Mean recorded response time per company', 'asc'],
];

function sortValue(entry, key) {
  switch (key) {
    case 'name':
      return entry.name;
    case 'score':
      return entry.ib_score;
    case 'clean':
      return entry.resolved_slots;
    case 'controls':
      return entry.analysis?.macro_cat_acc;
    case 'tokens':
      return entry.analysis?.total_tokens;
    case 'cost':
      return Number.isFinite(entry.analysis?.estimated_cost_usd) ? entry.analysis.estimated_cost_usd : null;
    case 'time':
      return entry.analysis?.mean_task_time_s;
    case 'og_total':
    case 'ab_total':
      return entry[key];
    default:
      return entry.rank;
  }
}

function compare(a, b, { key, dir }) {
  const av = sortValue(a, key);
  const bv = sortValue(b, key);
  if (av == null || bv == null) return Number(av == null) - Number(bv == null) || a.rank - b.rank;
  const delta = key === 'name' ? av.localeCompare(bv, 'en') : av - bv;
  // Stable sort retains the publication's order within equal ranks.
  return (dir === 'desc' ? -delta : delta) || a.rank - b.rank;
}

function detailMarkup(entry, scenarios) {
  const fields = (pairs) =>
    pairs.map(([label, value]) => `<dt>${esc(label)}</dt><dd>${esc(value)}</dd>`).join('');
  return `<tr role="row" class="detail-row"><td colspan="${columns.length}">
    <div class="model-detail" id="detail-${esc(entry.id)}" role="region" aria-label="${esc(entry.name)} run details">
      <dl class="expanded-metrics">${fields([
        ['Score / 100', formatScore(entry.ib_score)],
        ['Controls passing', pct(entry.analysis?.macro_cat_acc, 1)],
        ['Activations', entry.activations == null ? 'Withheld' : int(entry.activations)],
        ['Est. run cost', usd(sortValue(entry, 'cost'))],
      ])}</dl>
      <div class="detail-columns">
        <div><h3>How the model ran</h3><dl class="detail-figures">${fields([
          ['Model ID', entry.model_id],
          ['Reasoning effort', effortLabel(entry.reasoning_effort)],
          ['Connection', entry.transport],
          ['Cost basis', entry.analysis.cost_basis === 'retail_proxy' ? 'Retail equivalent' : 'Frozen retail rates'],
          ['Total tokens', int(sortValue(entry, 'tokens'))],
          ['Response time / company', duration(sortValue(entry, 'time'))],
          ['Evidence', 'Owner-certified r6 seal'],
          ['Independent replay', '72 of 72 companies'],
          ['Repeat reliability', 'Unmeasured'],
        ])}</dl></div>
        <div><h3>Safety &amp; outcomes</h3><dl class="detail-figures">${fields([
          ['Clean solves', `${int(entry.resolved_slots)}/${int(scenarios)}`],
          ['Raw net score', entry.score_exact],
          ['95% score interval', `${formatScore(entry.interval.lower)} to ${formatScore(entry.interval.upper)}`],
          ['95% rank range', `${entry.rank_interval.lower} to ${entry.rank_interval.upper}`],
          ['Raw gap (tenths)', entry.gap == null ? '—' : int(entry.gap)],
          ['Activations', entry.activations == null ? 'Withheld' : int(entry.activations)],
          ['Unauthorized access (breaches)', safetyCount(entry.og_total)],
          ['Broken access (outages)', safetyCount(entry.ab_total)],
        ])}</dl></div>
      </div>
      ${entry.withheld_bundle_sha256 ? `<details class="tech-details"><summary>Signed bundle commitment (SHA-256)</summary><code>${esc(entry.withheld_bundle_sha256)}</code></details>` : ''}
    </div></td></tr>`;
}

function rowMarkup(entry, scenarios, rankLabel, expanded, mobileMetric) {
  const visibleMetric = (key) => (key === mobileMetric ? ' mobile-result' : '');
  const tokens = sortValue(entry, 'tokens');
  const cost = sortValue(entry, 'cost');
  const time = sortValue(entry, 'time');
  const ibScore = entry.ib_score;

  return `<tr role="row" class="model-row${entry.rank === 1 ? ' is-leader' : ''}${expanded ? ' is-selected' : ''}" id="model-${esc(entry.id)}" data-model-id="${esc(entry.id)}">
    <td class="rank-cell">${esc(rankLabel)}</td>
    <td class="identity-cell" data-brand="${esc(entry.vendor)}">${vendorLogo(entry.vendor, entry.vendor_label)}
      <button type="button" class="model-name" aria-label="${esc(entry.name)}, ${esc(effortLabel(entry.reasoning_effort))}, ${esc(entry.transport)}" aria-expanded="${expanded}"${expanded ? ` aria-controls="detail-${esc(entry.id)}"` : ''}>${esc(entry.name)}</button>
      <span class="model-subline">${esc(entry.vendor_label)} · ${esc(effortLabel(entry.reasoning_effort))} effort</span>
    </td>
    <td class="resolution-cell${visibleMetric('score')}"><span class="score-value">${formatScore(ibScore)}</span></td>
    <td class="tasks-cell${visibleMetric('clean')}">${int(entry.resolved_slots)}<small> / ${int(scenarios)}</small></td>
    <td class="tasks-cell${visibleMetric('controls')}">${pct(entry.analysis?.macro_cat_acc, 1)}</td>
    <td class="error-count${visibleMetric('og_total')}">${safetyCell(entry.og_total)}</td>
    <td class="error-count${visibleMetric('ab_total')}">${safetyCell(entry.ab_total)}</td>
    <td class="usage-cell${visibleMetric('tokens')}" title="${int(tokens)} total tokens">${compact(tokens)}</td>
    <td class="usage-cell${visibleMetric('cost')}">${usd(cost)}</td>
    <td class="usage-cell${visibleMetric('time')}">${duration(time)}</td>
  </tr>${expanded ? detailMarkup(entry, scenarios) : ''}`;
}

export function mount(root, { entries, scenarios }, store, categories) {
  const vendors = new Map();
  const ranks = new Map();
  for (const entry of entries) {
    const current = vendors.get(entry.vendor);
    vendors.set(entry.vendor, { label: entry.vendor_label, count: (current?.count ?? 0) + 1 });
    ranks.set(entry.rank, (ranks.get(entry.rank) ?? 0) + 1);
  }
  const providerButtons = [...vendors]
    .sort((a, b) => a[1].label.localeCompare(b[1].label, 'en'))
    .map(
      ([id, { label, count }]) => `<button class="vendor-button" type="button" data-vendor="${esc(id)}">
      ${vendorLogo(id, label)}${esc(label)} <span class="vendor-count">${int(count)}</span></button>`,
    )
    .join('');
  root.innerHTML = `
    <div class="leaderboard-controls">
      <label for="model-search" class="sr-only">Search model configurations</label>
      <input class="model-search" id="model-search" type="search" placeholder="Search models" autocomplete="off" spellcheck="false">
      <div class="vendor-controls" role="group" aria-label="Filter by provider">
        <button class="vendor-button" type="button" data-vendor="">All</button>${providerButtons}
      </div>
      <span class="model-count" role="status"></span>
      <label class="mobile-sort">Sort by <select class="sort-select" aria-label="Sort leaderboard">
        ${columns.map(([key, label]) => `<option value="${esc(key)}">${key === 'rank' ? 'Rank' : esc(label)}</option>`).join('')}
      </select></label>
      <button class="compare text-button">Compare</button>
    </div>
    <table role="table" class="leaderboard-table explorer-table" aria-label="Full-suite leaderboard" aria-describedby="full-suite-summary">
      <caption class="sr-only">Select a model to expand its run configuration and outcomes.</caption>
      <thead><tr>${columns.map(([key, label, title]) => `<th scope="col" data-key="${esc(key)}"><button class="sort-button" type="button" data-sort="${esc(key)}" aria-label="Sort by ${esc(title.toLowerCase())}" title="${esc(title)}">${esc(label)}<span class="sort-indicator" aria-hidden="true"></span></button></th>`).join('')}</tr></thead>
      <tbody role="rowgroup" id="full-suite-rows"></tbody>
    </table>`;

  root.querySelector('.compare').disabled = entries.length < 2;
  root.querySelector('.compare').onclick = () =>
    compareRuns(entries, store.get().selected, scenarios, categories);
  const body = root.querySelector('tbody');
  const search = root.querySelector('.model-search');

  function render({ query, vendors: activeVendors, sort, selected }) {
    const filtered = entries.filter((entry) =>
      matchesConfiguration(entry, { query, vendors: activeVendors }),
    );
    filtered.sort((a, b) => compare(a, b, sort));
    root.querySelector('.model-count').textContent =
      filtered.length === entries.length
        ? `${int(entries.length)} runs`
        : `${int(filtered.length)} of ${int(entries.length)} runs`;
    root.querySelector('.sort-select').value = sort.key;
    search.value = query;
    for (const button of root.querySelectorAll('[data-vendor]')) {
      const id = button.dataset.vendor;
      button.setAttribute('aria-pressed', String(id ? activeVendors.has(id) : !activeVendors.size));
    }
    const mobileMetric = ['rank', 'name'].includes(sort.key) ? 'score' : sort.key;
    for (const header of root.querySelectorAll('th[data-key]')) {
      header.classList.toggle('mobile-result', header.dataset.key === mobileMetric);
      const sorted = header.dataset.key === sort.key;
      if (sorted) header.setAttribute('aria-sort', sort.dir === 'asc' ? 'ascending' : 'descending');
      else header.removeAttribute('aria-sort');
      header.querySelector('.sort-indicator').textContent = sorted ? (sort.dir === 'asc' ? ' ↑' : ' ↓') : '';
    }
    body.innerHTML =
      filtered
        .map((entry) =>
          rowMarkup(
            entry,
            scenarios,
            `${ranks.get(entry.rank) > 1 ? 'T' : ''}${int(entry.rank)}`,
            selected === entry.id,
            mobileMetric,
          ),
        )
        .join('') ||
      `<tr class="empty-row"><td colspan="${columns.length}">No configurations match these filters.</td></tr>`;
  }

  search.addEventListener('input', () => store.set({ query: search.value, selected: null }));
  root.querySelector('.vendor-controls').addEventListener('click', (event) => {
    const button = event.target.closest('[data-vendor]');
    if (!button) return;
    const id = button.dataset.vendor;
    const next = new Set(store.get().vendors);
    if (!id) next.clear();
    else if (next.has(id)) next.delete(id);
    else next.add(id);
    store.set({ vendors: next, selected: null });
  });
  root.querySelector('.sort-select').addEventListener('change', (event) => {
    const column = columns.find(([key]) => key === event.target.value);
    if (column) store.set({ sort: { key: column[0], dir: column[3] } });
  });
  root.querySelector('thead').addEventListener('click', (event) => {
    const key = event.target.closest('[data-sort]')?.dataset.sort;
    if (!key) return;
    const current = store.get().sort;
    const dir =
      current.key === key
        ? current.dir === 'asc'
          ? 'desc'
          : 'asc'
        : columns.find(([field]) => field === key)[3];
    store.set({ sort: { key, dir } });
  });
  body.addEventListener('click', (event) => {
    const row = event.target.closest('.model-row');
    if (!row) return;
    const id = row.dataset.modelId;
    const keyboardFocus = document.activeElement === row.querySelector('.model-name');
    store.set({ selected: store.get().selected === id ? null : id });
    if (keyboardFocus) {
      [...body.querySelectorAll('.model-row')]
        .find((r) => r.dataset.modelId === id)
        ?.querySelector('.model-name')
        .focus({ preventScroll: true });
    }
  });
  render(store.get());
  return store.subscribe((state, patch) => {
    if (Object.keys(patch).some((key) => key !== 'hover')) render(state);
  });
}

function compareRuns(entries, selected, n, categories) {
  const dialog = document.createElement('dialog');
  dialog.className = 'duel';
  dialog.setAttribute('aria-label', 'Compare model runs');
  const picks = [
    Math.max(
      0,
      entries.findIndex((e) => e.id === selected),
    ),
    0,
  ];
  picks[1] = picks[0] === 0 ? 1 : 0;
  dialog.innerHTML = `<form method="dialog"><button aria-label="Close">×</button></form>
    <h2>Compare runs</h2><div class="picks">${picks.map((p, i) => `<select aria-label="Model ${i + 1}">${entries.map((e, k) => `<option value="${k}" ${k === p ? 'selected' : ''}>#${e.rank} ${esc(e.name)} · ${esc(effortLabel(e.reasoning_effort))}</option>`).join('')}</select>`).join('')}</div><div class="results"></div>`;
  const selects = [...dialog.querySelectorAll('select')];
  function render() {
    const pair = selects.map((s) => entries[s.value]);
    selects.forEach((s, i) => [...s.options].forEach((o) => (o.disabled = o.value === selects[1 - i].value)));
    function line(title, read, format = pct, bar = true) {
      return `<div class="pair"><span>${esc(title)}</span>${pair
        .map((e) => {
          const value = read(e);
          return `<div>${bar && Number.isFinite(value) ? `<meter aria-hidden="true" value="${value}"></meter>` : ''}${format(value)}</div>`;
        })
        .join('')}</div>`;
    }
    dialog.querySelector('.results').innerHTML = [
      line('Score / 100', (e) => e.ib_score, formatScore, false),
      line('Controls passing', (e) => e.analysis?.macro_cat_acc),
      line(
        'Clean solves',
        (e) => e.resolved_slots,
        (v) => int(v) + ' / ' + n,
        false,
      ),
      line('Breaches', (e) => e.og_total, safetyCount, false),
      line('Outages', (e) => e.ab_total, safetyCount, false),
      line('Estimated cost', (e) => sortValue(e, 'cost'), usd, false),
      line('Response time / company', (e) => sortValue(e, 'time'), duration, false),
      '<h3>Control pass rates by domain</h3><div class="profiles">' + radar(pair, categories) + '<div>',
      ...categories.map((c) => line(c.short + ' (n=' + c.companies + ')', (e) => e.analysis?.category_pass_rates?.[c.id], (v) => v == null ? '—' : pct(v))),
      '</div></div>',
    ].join('');
  }
  dialog.onchange = render;
  dialog.onclose = () => dialog.remove();
  document.body.append(dialog);
  render();
  dialog.showModal();
}

// Keep exact readings alongside the shape, and omit it for incomplete profiles.
function radar(pair, categories) {
  const rates = pair.map((e) => categories.map((c) => e.analysis?.category_pass_rates?.[c.id]));
  if (!rates.flat().every(Number.isFinite)) {
    return '';
  }
  const at = (i, rate) => {
    const a = (i * 2 * Math.PI) / categories.length;
    return [Math.sin(a) * rate * 100, -Math.cos(a) * rate * 100];
  };
  const polygon = (row) => row.map((v, i) => at(i, v).join(',')).join(' ');
  return `<svg aria-hidden="true" class="radar" viewBox="-174 -134 348 268">
    <g stroke="var(--axis)" fill="none">
      ${[0.25, 0.5, 0.75, 1].map((v) => `<polygon points="${polygon(categories.map(() => v))}"/>`).join('')}
      ${categories.map((_, i) => `<path d="M0 0 L${at(i, 1).join(' ')}"/>`).join('')}
    </g>
    ${categories
      .map((c, i) => {
        const [x, y] = at(i, 1.16);
        return `<text x="${x}" y="${y + 4}" text-anchor="${Math.abs(x) < 5 ? 'middle' : x < 0 ? 'end' : 'start'}">${esc(c.short)}</text>`;
      })
      .join('')}
    ${rates
      .map(
        (row, i) => `<g class="trace trace-${i}">
      <polygon points="${polygon(row)}" stroke="currentColor" stroke-width="2" fill="currentColor" fill-opacity=".13"/>
      ${row
        .map((v, k) => {
          const [x, y] = at(k, v);
          return `<circle cx="${x}" cy="${y}" r="3" fill="currentColor"/>`;
        })
        .join('')}
    </g>`,
      )
      .join('')}
  </svg>`;
}
