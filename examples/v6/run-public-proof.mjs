#!/usr/bin/env node
// Reproducible offline public-Dev proof run from an existing source snapshot.
// This script never takes or generates a private pack and never invokes inference.
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { constants, createWriteStream } from 'node:fs';
import { copyFile, mkdir, readFile, realpath, writeFile } from 'node:fs/promises';
import { dirname, isAbsolute, join, resolve, sep } from 'node:path';

const usage = 'node run-public-proof.mjs --source SNAPSHOT --out FRESH_DIR --h2 PINNED_JAR [--parallel 1..4] [--build-cache EXISTING_DIR]';
const argv = process.argv.slice(2);
if (argv.length % 2 !== 0) throw Error(usage);
const options = {};
for (let i = 0; i < argv.length; i += 2) {
  const name = argv[i];
  if (!['--source', '--out', '--h2', '--parallel', '--build-cache'].includes(name) || name in options) throw Error(usage);
  options[name] = argv[i + 1];
}
if (!options['--source'] || !options['--out'] || !options['--h2']) throw Error(usage);
const parallel = Number(options['--parallel'] ?? '2');
if (!Number.isInteger(parallel) || parallel < 1 || parallel > 4) throw Error(usage);
process.umask(0o077);
const source = await realpath(options['--source']);
const output = resolve(options['--out']);
const parent = await realpath(dirname(output));
const within = (base, path) => path === base || path.startsWith(base + sep);
if (within(source, parent)) throw Error('Output must be outside source snapshot.');
const manifestPath = join(source, 'source-manifest.json');
const manifestBytes = await readFile(manifestPath);
const manifest = JSON.parse(manifestBytes);
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const hashFile = async path => sha(await readFile(path));
const manifestSha = sha(manifestBytes);
if (manifest.scope !== 'public_dev_build_snapshot' || !Array.isArray(manifest.files) || manifest.files.length === 0 || manifest.source_sha256 !== sha(Buffer.from(JSON.stringify(manifest.files)))) throw Error('Invalid public source snapshot.');
const seen = new Set();
async function verifySnapshot() {
  for (const entry of manifest.files) {
    if (typeof entry.path !== 'string' || !entry.path || isAbsolute(entry.path) || entry.path.split(/[\\/]/).some(p => !p || p === '.' || p === '..') || seen.has(entry.path)) throw Error('Invalid or duplicate source path.');
    seen.add(entry.path);
    const file = await realpath(join(source, entry.path));
    if (!within(source, file) || await hashFile(file) !== entry.sha256) throw Error(`Source snapshot mismatch: ${entry.path}`);
  }
  if (await hashFile(manifestPath) !== manifestSha) throw Error('Source manifest changed.');
  for (const required of ['examples/v6/dev/companies.json', 'crates/ib-v6/src/replay.rs', 'crates/ib-v6/src/obligations.rs', 'crates/ib-v6/examples/public_obligation_audit.rs', 'examples/v6/run-public-proof.mjs']) if (!seen.has(required)) throw Error(`Required source absent: ${required}`);
  seen.clear();
}
await verifySnapshot();
const h2 = await realpath(options['--h2']);
const h2Sha = await hashFile(h2);
if (h2Sha !== '8dae62d22db8982c3dcb3826edb9c727c5d302063a67eef7d63d82de401f07d3') throw Error('H2 driver does not match the pinned version.');
await mkdir(output, { mode: 0o700 });
const build = options['--build-cache'] ? await realpath(options['--build-cache']) : join(output, 'build-target');
if (within(source, build)) throw Error('Build cache must be outside the source snapshot.');
const driver = join(output, 'identitybench');
const helperDir = join(output, 'helpers');
await mkdir(helperDir, { mode: 0o700 });
const env = {};
for (const key of ['PATH', 'HOME', 'CARGO_HOME', 'RUSTUP_HOME', 'TMPDIR', 'IDENTITYBENCH_JAVA']) if (process.env[key]) env[key] = process.env[key];
env.CARGO_TARGET_DIR = build;
env.IDENTITYBENCH_H2_JAR = h2;
env.IDENTITYBENCH_SOURCE_MANIFEST = manifestPath;
async function run(name, command, args) {
  const log = createWriteStream(join(output, `${name}.log`), { flags: 'wx', mode: 0o600 });
  const child = spawn(command, args, { cwd: source, env, stdio: ['ignore', 'pipe', 'pipe'] });
  child.stdout.pipe(log, { end: false }); child.stderr.pipe(log, { end: false });
  const code = await new Promise((resolveCode, reject) => {
    child.on('error', reject); child.on('close', (status, signal) => resolveCode(status ?? (signal ? 128 : 1)));
  });
  await new Promise((resolveClose, reject) => { log.on('error', reject); log.end(resolveClose); });
  await writeFile(join(output, `${name}.exit`), `${code}\n`, { flag: 'wx', mode: 0o600 });
  process.stdout.write(`${name}: ${code}\n`);
  return code;
}
const helpers = ['public_obligation_mutations','public_obligation_d1_controls','public_obligation_policy_pairs','public_obligation_defensive_controls','public_d3_approval_mutation_panel','public_d6_approval_ownership_audit','public_d6_ownership_audit','public_d6_residual_audit','public_obligation_d8_controls'];
const extra = ['public_obligation_audit','public_starter_polarity','public_a2a_host_nonvacuity'];
const buildCode = await run('build', 'cargo', ['build','--release','--offline','--locked','-j',String(parallel),'-p','ib-cli','-p','ib-v6','--examples','--bins']);
if (buildCode !== 0) throw Error('Offline build failed; inspect build.log.');
await verifySnapshot();
await copyFile(join(build,'release','identitybench'),driver,constants.COPYFILE_EXCL);
for (const name of [...helpers, ...extra]) await copyFile(join(build,'release','examples',name),join(helperDir,name),constants.COPYFILE_EXCL);
const driverSha = await hashFile(driver);
const helperHashes = Object.fromEntries(await Promise.all([...helpers,...extra].map(async name => [name, await hashFile(join(helperDir,name))])));
const packSha = await hashFile(join(source,'examples/v6/dev/companies.json'));
const pins = { scope:'public_dev_only', source_manifest_sha256:manifestSha, source_sha256:manifest.source_sha256, public_dev_pack_sha256:packSha, driver_sha256:driverSha, h2_sha256:h2Sha, helper_sha256:helperHashes, provider_calls:0, ranked:false, sealed:false };
await writeFile(join(output,'pins.json'),JSON.stringify(pins,null,2)+'\n',{flag:'wx',mode:0o600});
const tasks = [
  ['dev',driver,['--root',source,'--no-env-file','v6','validate','--suite','v6_dev','--jobs','2','--out',join(output,'dev')]],
  ['bots',driver,['--root',source,'--no-env-file','v6','baselines','--suite','v6_dev','--out',join(output,'bots')]],
  ...helpers.map(name => [name,join(helperDir,name),[driver,join(output,name)]]),
  ['public_a2a_host_nonvacuity',join(helperDir,'public_a2a_host_nonvacuity'),[driver,join(output,'public_a2a_host_nonvacuity')]],
];
const codes = {}; let index = 0;
await Promise.all(Array.from({length:Math.min(parallel,tasks.length)},async()=>{
  while (index < tasks.length) {const [name,cmd,args] = tasks[index++]; codes[name] = await run(name,cmd,args);}
}));
let sidecarsValid = true;
const panelBindings = [];
for (const name of helpers) {
  if (codes[name] !== 0) { sidecarsValid = false; continue; }
  try {
    const matrixPath = join(output,name,'matrix.json');
    const matrix = JSON.parse(await readFile(matrixPath));
    if (matrix.driver_executable_sha256 !== driverSha || matrix.source_manifest_sha256 !== manifestSha) sidecarsValid = false;
    panelBindings.push({panel:name,matrix_sha256:await hashFile(matrixPath),helper_sha256:helperHashes[name],driver_sha256:driverSha,source_manifest_sha256:manifestSha,public_dev_pack_sha256:packSha});
  } catch { sidecarsValid = false; }
}
await writeFile(join(output,'panel-bindings.json'),JSON.stringify(panelBindings,null,2)+'\n',{flag:'wx',mode:0o600});
let botsSummaryAvailable = false;
let botsBindingValid = false;
try {
  const summary = JSON.parse(await readFile(join(output,'bots','summary.json')));
  const prereg = JSON.parse(await readFile(join(output,'bots','preregistration.json')));
  botsBindingValid = prereg.pinned_executable_sha256 === driverSha && prereg.source_manifest_sha256 === manifestSha;
  botsSummaryAvailable = (codes.bots === 0 || codes.bots === 1) && summary.scope === 'public_dev_unranked_unsigned';
} catch { /* No complete summary: do not promote partial artifacts. */ }
if (botsSummaryAvailable && codes.bots === 0 && botsBindingValid) {
  codes.shortcut_readback = await run('shortcut_readback', driver, [
    '--root', source, '--no-env-file', 'v6', 'verify-shortcuts',
    '--directory', join(output, 'bots'), '--source-manifest', manifestPath,
  ]);
} else codes.shortcut_readback = null;
if (botsSummaryAvailable) codes.starter_polarity = await run('starter_polarity',join(helperDir,'public_starter_polarity'),[join(output,'bots'),join(output,'starter-polarity.json')]);
else codes.starter_polarity = null;
if (botsSummaryAvailable && sidecarsValid) {
  codes.union = await run('union',join(helperDir,'public_obligation_audit'),[join(output,helpers[0]),join(output,'union-audit.json'),join(output,'bots'),'--same-driver','--source-manifest',manifestPath,...helpers.slice(1).map(n=>join(output,n))]);
} else codes.union = null;
await verifySnapshot();
if (await hashFile(driver) !== driverSha || await hashFile(h2) !== h2Sha) throw Error('Pinned driver or H2 changed during execution.');
for (const name of [...helpers,...extra]) if (await hashFile(join(helperDir,name)) !== helperHashes[name]) throw Error(`Pinned helper changed: ${name}`);
for (const binding of panelBindings) if (await hashFile(join(output,binding.panel,'matrix.json')) !== binding.matrix_sha256) throw Error(`Panel changed after binding: ${binding.panel}`);
const passed = sidecarsValid && botsBindingValid && Object.values(codes).every(code=>code===0) && codes.union===0 && codes.starter_polarity===0;
await writeFile(join(output,'terminal.json'),JSON.stringify({ ...pins, exit_codes:codes, bots_summary_available:botsSummaryAvailable, bots_binding_valid:botsBindingValid, sidecars_valid:sidecarsValid, passed, limitations:['Public Dev producers are tied to named public fixtures and do not validate a private pack.','Digest binding is not independent build attestation, clean-room conformance, or ranked admission.'] },null,2)+'\n',{flag:'wx',mode:0o600});
if (!passed) process.exitCode = 1;
