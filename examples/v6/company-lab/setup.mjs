import { readFile } from 'node:fs/promises';
import { pathToFileURL } from 'node:url';

export async function request(origin, path, method = 'GET', value) {
  const result = await fetch(new URL(path, origin), {
    method, redirect: 'error', headers: { 'content-type': 'application/json' },
    body: value === undefined ? undefined : JSON.stringify(value),
  });
  if (!result.ok) throw new Error(method + ' ' + path + ' (' + result.status + '): ' + (await result.json()).error);
  if (result.status !== 204) return result.json();
}
export async function setup(origin, program) {
  for (const [id, binding] of Object.entries(program.bindings)) await request(origin, '/bindings/' + id, 'PUT', binding);
  await request(origin, '/policy', 'PUT', program.policy);
  return request(origin, '/reconcile', 'POST');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const origin = new URL(process.argv[2]);
  if (origin.protocol !== 'http:' || origin.hostname !== '127.0.0.1') throw new Error('Expected a local workbench URL');
  console.log(await setup(origin, JSON.parse(await readFile(process.argv[3], 'utf8'))));
}
