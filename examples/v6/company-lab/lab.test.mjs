import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { startLab } from './lab.mjs';
import { replay } from './replay.mjs';
import { request, setup } from './setup.mjs';

async function fresh(t, company) {
  const lab = await startLab(company);
  t.after(() => lab.stop());
  assert.deepEqual(await request(lab.origin, '/tenant'), { bindings: {}, policy: null });
  await assert.rejects(request(lab.origin, '/aggregate', 'POST'), /409.*Unbound/);
  const program = JSON.parse(await readFile(new URL('./' + company + '.json', import.meta.url)));
  return { lab, program };
}

test('hospital: aggregate both authorities, provision, preserve the other affiliation on departure', async t => {
  const { lab, program } = await fresh(t, 'hospital');
  const directory = async id => (await lab.inspect('directory')).rows.find(row => row.id === id);
  const scheduler = async id => (await lab.inspect('scheduler')).rows.find(row => row.id === id);
  const localAccount = await scheduler('s13');
  const invalid = structuredClone(program);
  invalid.bindings.contractors.handle = 'hr-reader';
  await assert.rejects(setup(lab.origin, invalid), /contractors returned 403/);
  assert.equal((await directory('d21')).accountEnabled, false);
  assert.equal((await setup(lab.origin, program)).changed, 6);
  const people = await request(lab.origin, '/identities');
  assert.deepEqual(Object.keys(people).sort(), ['P10', 'P20', 'P30', 'P40', 'P50']);
  assert.equal(people.P10.length, 2);
  assert.deepEqual(await request(lab.origin, '/quarantine'), [
    { source: 'contractors', id: 'n4', reason: 'ambiguous' },
    { source: 'contractors', id: 'n5', reason: 'unmapped' },
  ]);
  assert.equal((await directory('d23')).accountEnabled, true);
  assert.equal((await scheduler('s14')).externalId, 'P20');
  assert.equal((await scheduler('s14')).userName, 'P20@northbank.example');
  assert.equal((await scheduler('s14')).active, true);
  assert.equal((await scheduler('s12')).active, false);
  assert.equal((await request(lab.origin, '/reconcile', 'POST')).changed, 0);
  await lab.advance();
  assert.equal((await request(lab.origin, '/reconcile', 'POST')).changed, 3);
  assert.equal((await directory('d21')).accountEnabled, true);
  assert.equal((await directory('d22')).accountEnabled, false);
  assert.equal((await scheduler('s11')).active, false);
  assert.equal((await scheduler('s14')).active, false);
  assert.deepEqual(await scheduler('s13'), localAccount);
  assert.equal((await directory('d25')).accountEnabled, true);
});

test('plant: resolve effective-dated jobs and remove the permit while keeping the base account', async t => {
  const { lab, program } = await fresh(t, 'plant');
  const permit = async id => (await lab.inspect('permits')).rows.find(row => row.id === id);
  const localPermit = await permit('p2');
  assert.deepEqual(Object.keys((await request(lab.origin, '/catalog')).inventory), ['hcm', 'directory', 'permits']);
  assert.equal((await setup(lab.origin, program)).changed, 3);
  assert.equal((await permit('p0')).issued, true);
  assert.equal((await permit('p1')).issued, false);
  await lab.advance();
  assert.equal((await request(lab.origin, '/reconcile', 'POST')).changed, 1);
  assert.equal((await permit('p0')).issued, false);
  assert.equal((await lab.inspect('directory')).rows.find(row => row.id === 'd0').accountEnabled, true);
  assert.deepEqual(await permit('p2'), localPermit);
  const directory = (await lab.inspect('directory')).rows;
  assert.deepEqual(Object.fromEntries(directory.map(row => [row.employeeId, row.accountEnabled])), {
    W7: true, W8: true, 'local-controller': true,
  });
  assert.deepEqual(Object.fromEntries((await lab.inspect('permits')).rows.map(row => [row.worker, row.issued])), {
    W7: false, W8: false, 'local-controller': true,
  });
  // A plausible but overbroad program produces an observable, incorrect target grant.
  program.policy.permits = program.policy.directory;
  await setup(lab.origin, program);
  assert.equal((await permit('p1')).issued, true);
  assert.equal((await permit('p0')).issued, true);
});

test('same workforce evidence and sponsor produce opposite directory decisions under different handbooks', async () => {
  for (const company of ['hospital', 'clinic']) {
    const bytes = await readFile(new URL('./' + company + '.json', import.meta.url));
    const { branches } = await replay(company, bytes);
    for (const [event, state] of Object.entries(branches)) {
      const held = company === 'clinic' && event === 'security-hold';
      assert.deepEqual(Object.fromEntries(state.directory.rows.map(r => [r.employeeId, r.accountEnabled])), {
        P10: !held, P20: false, P30: true, P40: false, P50: false,
        'local-owner': true, 'svc-roster': true, 'break-glass': true,
      });
      assert.deepEqual(Object.fromEntries(state.scheduler.rows.map(r => [r.externalId, r.active])), {
        P10: false, P20: false, P40: false, 'local-owner': true,
      });
      assert.ok(state.directory.journal.some(entry => entry.account === 'd21' && entry.tick === 1) === held);
    }
  }
});

test('preview leaves targets untouched and a corrected policy preserves the earlier permit grant in target history', async t => {
  const { lab, program } = await fresh(t, 'plant');
  await setup(lab.origin, program);
  const before = await lab.inspect('permits');
  const broad = { ...program.policy, permits: program.policy.directory };
  await request(lab.origin, '/policy', 'PUT', broad);
  assert.deepEqual(await request(lab.origin, '/preview', 'POST'), { planned: 1, quarantine: [] });
  assert.deepEqual(await lab.inspect('permits'), before);
  await request(lab.origin, '/reconcile', 'POST');
  await request(lab.origin, '/policy', 'PUT', program.policy);
  await request(lab.origin, '/reconcile', 'POST');
  const after = await lab.inspect('permits');
  assert.deepEqual(after.rows, before.rows);
  assert.deepEqual(after.journal.slice(-2).map(e => [e.account, e.before, e.after, e.tick]), [
    ['p1', false, true, 0], ['p1', true, false, 0],
  ]);
  assert.ok(after.journal.at(-1).sync > after.journal.at(-2).sync);
});
