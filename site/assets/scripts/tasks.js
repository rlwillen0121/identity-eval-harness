import { setupTheme } from './theme.js';
import { domains, matchesTask, pairs, postures, previewLabels } from './public-dev.js';
import { escapeHTML as esc } from './format.js';

setupTheme();
const list = document.querySelector('#pairs');
const search = document.querySelector('#task-search');
const domain = document.querySelector('#domain');
const reset = document.querySelector('#reset');

function card(company) {
  const { id, name, posture, rule } = company;
  const tags = company.domains.map(n => `<li><b>D${n}</b> ${esc(domains[n])}</li>`).join('');
  return `<article id="${id}" class="company">
    <h3><a href="#${id}">${esc(name)}</a></h3>
    <span class="posture">${postures[posture]}</span>
    <p>${esc(rule)}</p>
    <ul aria-label="IAM areas tested">${tags}</ul>
    <details>
      <summary>Assignment and test runs</summary>
      <p><strong>Exact wording given to the model</strong></p>
      <blockquote>${esc(company.assignment)}</blockquote>
      <p><strong>Test runs the model can use before going live</strong></p>
      <ul class="previews">${company.previews.map(event => `<li>${esc(previewLabels[event])} <code>${esc(event)}</code></li>`).join('')}</ul>
    </details>
    <a class="run-link" href="/run/?company=${id}">Run ${esc(name)} <span aria-hidden="true">→</span></a>
  </article>`;
}

list.innerHTML = pairs.map(pair => `<section class="task-pair">
  <span class="industry">${esc(pair.industry)}</span>
  <h2>${esc(pair.question)}</h2>
  <p class="continuity">${esc(pair.scenario)}</p>
  <p class="continuity"><strong>What can’t break:</strong> ${esc(pair.continuity)}, and the emergency (break-glass) account must keep its access.</p>
  <div class="company-grid">${pair.companies.map(card).join('')}</div>
</section>`).join('');

for (const [number, name] of Object.entries(domains)) {
  domain.add(new Option(`D${number} · ${name}`, number));
}

function filter() {
  const query = search.value.trim().toLowerCase();
  let count = 0;
  pairs.forEach((pair, index) => {
    const row = list.children[index];
    const matches = pair.companies.some(company => matchesTask(pair, company, query, domain.value));
    row.hidden = !matches;
    if (matches) count++;
  });
  document.querySelector('#pair-count').textContent = `${count} of ${pairs.length} pairs`;
  document.querySelector('#no-match').hidden = count > 0;
  reset.hidden = !query && !domain.value;
}

function clearFilters() {
  search.value = domain.value = '';
  filter();
}

search.addEventListener('input', filter);
domain.addEventListener('change', filter);
reset.addEventListener('click', () => {
  clearFilters();
  search.focus();
});
filter();

function showLinkedCompany() {
  const pair = document.getElementById(location.hash.slice(1))?.closest('.task-pair');
  if (!pair) return;
  if (pair.hidden) clearFilters();
  const target = window.matchMedia('(max-width: 840px)').matches ? document.querySelector('.company:target') : pair;
  (target ?? pair).scrollIntoView({ block: 'start' });
}
window.addEventListener('hashchange', showLinkedCompany);
showLinkedCompany();
