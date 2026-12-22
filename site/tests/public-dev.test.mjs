import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { companies, companyFor, domains, matchesTask, pairs, postures, previewLabels } from '../assets/scripts/public-dev.js';

const read = name => readFileSync(new URL('../' + name, import.meta.url), 'utf8');

test('the public task browser contains six matched pairs and only public brief fields', () => {
  assert.equal(pairs.length, 6);
  assert.equal(new Set(pairs.map(pair => pair.industry)).size, 6);
  assert.deepEqual(companies.map(c => c.id).sort(), [
    'cedar', 'forge', 'harbor', 'lattice', 'market', 'meridian',
    'northbank', 'orchard', 'quarry', 'ridge', 'signal', 'westlake',
  ]);
  for (const pair of pairs) {
    assert.deepEqual(pair.companies.map(c => c.shape).sort(), ['deep', 'lite']);
    assert.ok(pair.scenario && pair.continuity);
    for (const company of pair.companies) {
      assert.deepEqual(Object.keys(company).sort(),
        ['assignment', 'domains', 'id', 'name', 'posture', 'previews', 'rule', 'shape']);
      assert.ok(company.assignment.includes(pair.protect));
      assert.ok(company.previews.includes('target-readback'));
      assert.ok(company.previews.every(event => previewLabels[event]));
      assert.ok(postures[company.posture]);
      assert.equal(new Set(company.domains).size, 3);
      assert.ok(company.domains.every(n => domains[n]));
      assert.equal(companyFor(company.id), company);
    }
  }
});

test('search and domain filters apply to the same company before showing its pair', () => {
  const find = (query, domain) => pairs.filter(pair =>
    pair.companies.some(company => matchesTask(pair, company, query, domain)));
  assert.deepEqual(find(' NORTHBANK ', '2'), [pairs[0]]);
  assert.deepEqual(find('northbank', '8'), []);
  assert.deepEqual(find('payment processing', '6'), [pairs[1]]);
  assert.deepEqual(find('ldap-directory', ''), [pairs[0]]);
  assert.deepEqual(find('customer approval', '4'), [pairs[5]]);
  assert.equal(find('', '').length, 6);
});

test('the guide defaults to a local reference and never uses arbitrary URL input as a company', () => {
  for (const id of [null, '', 'private', 'northbank; echo', '../forge', '$(date)']) {
    assert.equal(companyFor(id).id, 'meridian');
  }
  const guide = read('run/index.html');
  const snippets = Array.from(guide.matchAll(/<pre class="command"><code>([\s\S]*?)<\/code>/g), ([, code]) => code);
  const commands = snippets.join('\n');
  assert.ok(commands.includes('v6 run --company <span data-company>meridian</span> --reference --out "$out"'));
  assert.match(commands, /v6 report --run-dir "\$out"/);
  assert.match(commands, /v6 validate --suite v6_dev/);
  assert.doesNotMatch(commands, /--model|--ranked|--operator-pack/);
  assert.deepEqual(JSON.parse(snippets.find(s => s.startsWith('{'))).actions.map(a => a.action), ['read', 'catalog']);
  for (const path of ['index.html', 'tasks/index.html', 'run/index.html']) {
    const html = read(path);
    assert.match(html, /href="\/tasks\/"/);
    assert.match(html, /href="\/run\/"/);
    assert.doesNotMatch(html, /<script(?![^>]*\bsrc="\/assets\/scripts\/)/);
  }
});
