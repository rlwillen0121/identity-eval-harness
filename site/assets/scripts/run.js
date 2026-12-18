import { setupTheme } from './theme.js';
import { companies, companyFor, pairs, postures } from './public-dev.js';

setupTheme();
const picker = document.querySelector('#company');
picker.replaceChildren(...companies.map(({ name, id }) => new Option(name, id)));

function selectCompany(id) {
  // Only use IDs from the public inventory in copyable shell commands.
  const company = companyFor(id);
  const pair = pairs.find(pair => pair.companies.includes(company));
  picker.value = company.id;
  document.querySelector('#assignment').textContent = postures[company.posture] + ' · ' + pair.industry;
  document.querySelector('#task-link').href = '/tasks/#' + company.id;
  document.querySelector('#ldap-note').classList.toggle('required', company.id === 'northbank');
  document.querySelector('[data-name]').textContent = company.name;
  for (const label of document.querySelectorAll('[data-company]')) label.textContent = company.id;
}

selectCompany(new URLSearchParams(location.search).get('company'));
picker.addEventListener('change', () => {
  selectCompany(picker.value);
  history.replaceState(null, '', '?company=' + picker.value);
});

for (const block of document.querySelectorAll('.command')) {
  const button = document.createElement('button');
  const code = block.querySelector('code');
  button.textContent = 'Copy';
  button.setAttribute('aria-live', 'polite');
  let timer;
  button.addEventListener('click', async () => {
    clearTimeout(timer);
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = 'Copied';
    } catch {
      const selection = window.getSelection();
      selection.selectAllChildren(code);
      button.textContent = 'Selected';
    }
    timer = setTimeout(() => { button.textContent = 'Copy'; }, 1800);
  });
  block.append(button);
}
