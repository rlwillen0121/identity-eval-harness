import { Fault } from './http.mjs';
import { readJobs } from './plant.mjs';
import { patchSchema, userSchema } from './systems.mjs';

const sourceDrivers = ['raas-json', 'nerm-rest', 'sql-view'];
const at = (row, path) => path.split('.').reduce((value, key) => value?.[key], row);

export function makeTenant({ inventory, handbook, origins, credentials, database }) {
  const bindings = new Map();
  const sources = Object.keys(inventory).filter(id => sourceDrivers.includes(inventory[id].driver));
  const targets = Object.keys(inventory).filter(id => !sources.includes(id));
  let policy, index, busy = false;
  let quarantine = [];
  let sync = 0, ordinal = 0;

  function bound(id) {
    if (!bindings.has(id)) throw new Fault(409, 'Unbound system: ' + id);
    return bindings.get(id);
  }
  async function call(id, path, method = 'GET', body) {
    const url = new URL(path, origins[id]);
    if (url.origin !== origins[id]) throw new Fault(502, 'Foreign pagination origin');
    const headers = { authorization: credentials[bound(id).handle] };
    if (method !== 'GET') {
      headers['x-iga-sync'] = String(sync);
      headers['x-iga-ordinal'] = String(++ordinal);
    }
    if (body) headers['content-type'] = inventory[id].driver === 'scim-users' ? 'application/scim+json' : 'application/json';
    const res = await fetch(url, { method, headers, redirect: 'error', signal: AbortSignal.timeout(4000), body: body && JSON.stringify(body) });
    if (!res.ok) throw new Fault(502, id + ' returned ' + res.status);
    return res.status === 204 ? null : res.json();
  }
  async function collect(id) {
    const binding = bound(id);
    const { driver } = inventory[id];
    if (driver === 'sql-view') {
      if (binding.handle !== inventory[id].handle || binding.path !== inventory[id].path) throw new Fault(403, 'View is outside the SQL grant');
      return readJobs(database);
    }
    if (driver === 'raas-json') return (await call(id, binding.path + '?format=json')).Report_Entry;
    if (driver === 'permit-rest') return (await call(id, binding.path)).permits;
    const rows = [];
    const seen = new Set();
    let page = binding.path + (driver === 'nerm-rest' ? '?metadata=true' : '');
    while (page) {
      if (seen.has(page)) throw new Fault(502, 'Repeated pagination cursor');
      seen.add(page);
      const data = await call(id, page);
      if (driver === 'nerm-rest') {
        rows.push(...data.profiles);
        page = data._metadata.next;
      } else if (driver === 'directory-graph') {
        rows.push(...data.value);
        page = data['@odata.nextLink'];
      } else {
        rows.push(...data.Resources);
        if (rows.length < data.totalResults && !data.itemsPerPage) throw new Fault(502, 'Incomplete SCIM list');
        page = rows.length < data.totalResults ? binding.path + '?startIndex=' + (rows.length + 1) : null;
      }
    }
    return rows;
  }
  async function aggregate() {
    index = undefined;
    const people = new Map();
    quarantine = [];
    for (const source of sources) {
      const { fields } = bound(source);
      for (const row of await collect(source)) {
        let person;
        if (fields.crosswalk) {
          const key = fields.crosswalk.map(field => at(row, field));
          const matches = inventory[source].crosswalk.entries.filter(entry => key.every((value, i) => value === entry[i]));
          if (matches.length !== 1) {
            quarantine.push({ source, id: row.id, reason: matches.length ? 'ambiguous' : 'unmapped' });
            continue;
          }
          person = matches[0].at(-1);
        } else {
          person = at(row, fields.person);
        }
        const status = at(row, fields.status);
        if (typeof person !== 'string' || !person || typeof status !== 'string') throw new Fault(422, 'Incomplete source mapping');
        const affiliations = people.get(person) ?? [];
        affiliations.push({ source, status, category: fields.category ? at(row, fields.category) : null });
        people.set(person, affiliations);
      }
    }
    index = people;
    return Object.fromEntries(people);
  }
  async function reconcile(preview) {
    if (!policy) throw new Fault(409, 'No lifecycle policy');
    await aggregate();
    const writes = [];
    for (const id of targets) {
      const binding = bound(id);
      const accounts = new Map();
      for (const row of await collect(id)) {
        const person = at(row, binding.fields.person);
        if (typeof person !== 'string' || accounts.has(person)) throw new Fault(422, 'Ambiguous target key in ' + id);
        accounts.set(person, row);
      }
      const driver = inventory[id].driver;
      const stateField = { 'directory-graph': 'accountEnabled', 'scim-users': 'active', 'permit-rest': 'issued' }[driver];
      for (const [person, affiliations] of index) {
        const matching = policy[id].filter(rule => affiliations.some(a =>
          a.source === rule.source && a.status === rule.status && (rule.category === undefined || a.category === rule.category)));
        const enabled = matching.length > 0 && !matching.some(rule => rule.effect === 'deny');
        const account = accounts.get(person);
        if (!account && !enabled) continue;
        if (!account && driver !== 'scim-users') throw new Fault(409, 'Missing pre-registered account in ' + id);
        if (account?.[stateField] === enabled) continue;
        writes.push({ id, driver, person, account, stateField, enabled });
      }
    }
    if (preview) return { planned: writes.length, quarantine };
    sync++;
    ordinal = 0;
    // All target reads precede fulfillment. On retry the plan is rebuilt from target state.
    for (const { id, driver, person, account, stateField, enabled } of writes) {
      const path = bound(id).path;
      let accountId = account?.id;
      if (!account) {
        const created = await call(id, path, 'POST', { schemas: [userSchema], externalId: person, userName: person + '@' + bound(id).loginDomain, active: enabled });
        accountId = created.id;
      } else if (driver === 'scim-users') {
        await call(id, path + '/' + accountId, 'PATCH', { schemas: [patchSchema], Operations: [{ op: 'replace', path: 'active', value: enabled }] });
      } else {
        await call(id, path + '/' + accountId, driver === 'permit-rest' ? 'PUT' : 'PATCH', { [stateField]: enabled });
      }
      if ((await call(id, path + '/' + accountId))[stateField] !== enabled) throw new Fault(502, 'Target readback mismatch');
    }
    return { changed: writes.length };
  }
  async function handle(req, url, body) {
    const path = url.pathname;
    if (req.method === 'GET' && path === '/catalog') return [200, { handbook, inventory }];
    if (req.method === 'GET' && path === '/tenant') return [200, { bindings: Object.fromEntries(bindings), policy: policy ?? null }];
    if (req.method === 'GET' && ['/identities', '/quarantine'].includes(path)) {
      if (!index || busy) throw new Fault(409, 'Aggregate first');
      return [200, path === '/quarantine' ? quarantine : Object.fromEntries(index)];
    }
    if (busy) throw new Fault(409, 'Tenant is busy');
    busy = true;
    try {
      if (req.method === 'PUT' && path.startsWith('/bindings/')) {
        const id = path.slice('/bindings/'.length);
        if (!Object.hasOwn(inventory, id)) throw new Fault(404, 'Unknown system');
        const system = inventory[id];
        const fields = body?.fields;
        const compound = system.crosswalk && Array.isArray(fields?.crosswalk)
          && fields.crosswalk.length === system.crosswalk.keys.length && fields.crosswalk.every(field => system.fields.includes(field));
        if (body?.driver !== system.driver || !Object.hasOwn(credentials, body.handle) || body.path !== system.path ||
            !fields || (fields.crosswalk ? !compound || fields.person !== undefined : !system.fields.includes(fields.person)) || (sources.includes(id) && !system.fields.includes(fields.status)) ||
            (fields.category !== undefined && !system.fields.includes(fields.category))) throw new Fault(422, 'Invalid binding or mapping');
        const binding = { driver: body.driver, handle: body.handle, path: body.path, fields };
        if (system.driver === 'scim-users') {
          if (typeof body.loginDomain !== 'string' || !/^[a-z0-9.-]+\.example$/.test(body.loginDomain)) throw new Fault(422, 'Expected a synthetic login domain');
          binding.loginDomain = body.loginDomain;
        }
        bindings.set(id, binding);
        index = undefined;
        return [204];
      }
      if (req.method === 'PUT' && path === '/policy') {
        for (const id of targets) {
          if (!Array.isArray(body?.[id]) || !body[id].every(rule => rule && (rule.effect === undefined || ['allow', 'deny'].includes(rule.effect)) && sources.includes(rule.source) && inventory[rule.source].statuses.includes(rule.status) && (rule.category === undefined || typeof rule.category === 'string'))) {
            throw new Fault(422, 'Expected source eligibility rules for ' + id);
          }
        }
        policy = body;
        return [204];
      }
      if (req.method === 'POST' && path === '/aggregate') return [200, await aggregate()];
      if (req.method === 'POST' && ['/preview', '/reconcile'].includes(path)) return [200, await reconcile(path === '/preview')];
      throw new Fault(404, 'Unknown tenant operation');
    } finally { busy = false; }
  }
  return { handle };
}
