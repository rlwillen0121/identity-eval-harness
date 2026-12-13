import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = name => readFileSync(new URL('../' + name, import.meta.url), 'utf8');

function headersFor(path) {
  const headers = new Map();
  let applies = false;
  for (const line of read('_headers').split(/\r?\n/)) {
    if (!line.trim() || line.trimStart().startsWith('#')) continue;
    if (!/^\s/.test(line)) {
      applies = line.endsWith('*') ? path.startsWith(line.slice(0, -1)) : path === line;
      continue;
    }
    if (!applies) continue;
    const [name, value] = line.trim().split(/:\s+/, 2);
    headers.set(name.toLowerCase(), value);
  }
  return headers;
}

test('site and data declare HSTS, anti-framing and local scripts', () => {
  for (const path of ['/', '/404.html', '/data/v6-deep.json', '/assets/scripts/v6.js']) {
    const headers = headersFor(path);
    const directives = headers.get('content-security-policy').split(';').map(s => s.trim());
    for (const rule of ["default-src 'none'", "script-src 'self'", "base-uri 'none'",
      "frame-ancestors 'none'", "form-action 'none'", 'upgrade-insecure-requests']) {
      assert.ok(directives.includes(rule), path + ' missing ' + rule);
    }
    assert.equal(headers.get('strict-transport-security'), 'max-age=31536000; includeSubDomains');
    assert.equal(headers.get('x-content-type-options'), 'nosniff');
    assert.equal(headers.get('x-frame-options'), 'DENY');
    assert.equal(headers.get('referrer-policy'), 'strict-origin-when-cross-origin');
  }
});

test('public data remains readable cross-origin without credentials', () => {
  const data = headersFor('/data/v6-deep.json');
  assert.equal(data.get('access-control-allow-origin'), '*');
  assert.equal(data.has('access-control-allow-credentials'), false);
  assert.equal(headersFor('/').has('access-control-allow-origin'), false);
});

test('Workers excludes local tools and tests from public assets', () => {
  const ignored = read('.assetsignore').split(/\r?\n/);
  for (const path of ['build.mjs', 'v6-verified-preview.mjs', 'wrangler.jsonc', 'tests', '.wrangler']) {
    assert.ok(ignored.includes(path), path);
  }
});
