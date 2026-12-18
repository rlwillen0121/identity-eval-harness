// The live site consumes a reviewed aggregate. Never regenerate it from local runs.
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const file = path => new URL(path, import.meta.url);
const read = path => readFileSync(file(path), 'utf8');
assert.ok(process.argv.slice(2).every(flag => flag === '--check'), 'Usage: node site/build.mjs --check');
const data = JSON.parse(read('data/v6-deep.json'));
assert.equal(data.suite.id, 'v6_deep');
assert.equal(data.confirmatory.scenarios, 72);
assert.ok(data.confirmatory.entries.length > 0);
assert.ok(!existsSync(file('data/leaderboard.json')), 'Keep archived rankings outside the deployed directory');
const html = read('index.html');
assert.match(html, /src="\/assets\/scripts\/v6\.js/);
assert.match(html, /href="\/data\/v6-deep\.json" download/);
for (const page of [html, read('run/index.html'), read('tasks/index.html')]) {
  for (const [, url] of page.matchAll(/(?:href|src)="(\/[^"?#]*)(?:[?#][^"]*)?"/g)) {
    const path = url.slice(1) + (url.endsWith('/') ? 'index.html' : '');
    assert.ok(existsSync(file(path)), 'Missing page or asset ' + url);
  }
}
console.log('Deep site checked with %d runs', data.confirmatory.entries.length);
