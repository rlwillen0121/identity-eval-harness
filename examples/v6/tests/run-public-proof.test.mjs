import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, readFile, writeFile, chmod, rm } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { tmpdir, homedir } from 'node:os';
import { join, dirname, resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';

const script = resolve('examples/v6/run-public-proof.mjs');
const jar = process.env.IDENTITYBENCH_H2_JAR ?? join(homedir(),'.cache/identitybench/v6/h2-2.3.232.jar');
const sha = b => createHash('sha256').update(b).digest('hex');

test('incomplete bots still permits separately labelled polarity and union diagnostics', {skip:!existsSync(jar)}, async () => {
  const root=await mkdtemp(join(tmpdir(),'ib-proof-launcher-'));
  try {
    const source=join(root,'snapshot'), output=join(root,'out'), cache=join(root,'cache'), mockbin=join(root,'bin');
    await mkdir(source); await mkdir(cache); await mkdir(mockbin);
    const files=[];
    for(const path of ['examples/v6/dev/companies.json','crates/ib-v6/src/replay.rs','crates/ib-v6/src/obligations.rs','crates/ib-v6/examples/public_obligation_audit.rs','examples/v6/run-public-proof.mjs']) {
      const bytes=Buffer.from(`fixture:${path}`); await mkdir(dirname(join(source,path)),{recursive:true}); await writeFile(join(source,path),bytes); files.push({path,sha256:sha(bytes),bytes:bytes.length});
    }
    const manifest={scope:'public_dev_build_snapshot',files,source_sha256:sha(Buffer.from(JSON.stringify(files)))};
    await writeFile(join(source,'source-manifest.json'),JSON.stringify(manifest));
    const fake=String.raw`#!/usr/bin/env node
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto');
const hash=f=>crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
const name=path.basename(process.argv[1]),args=process.argv.slice(2);
if(name==='identitybench') { const out=args[args.indexOf('--out')+1]; fs.mkdirSync(out); if(args.includes('baselines')){fs.writeFileSync(path.join(out,'summary.json'),JSON.stringify({scope:'public_dev_unranked_unsigned'}));fs.writeFileSync(path.join(out,'preregistration.json'),JSON.stringify({pinned_executable_sha256:hash(process.argv[1]),source_manifest_sha256:hash(process.env.IDENTITYBENCH_SOURCE_MANIFEST)}));process.exit(1)} process.exit(0); }
if(name==='public_obligation_audit'||name==='public_starter_polarity') {fs.writeFileSync(args[name==='public_obligation_audit'?1:1],'{}');process.exit(0)}
if(args.length!==2) process.exit(9);
fs.mkdirSync(args[1]);
if(name==='public_a2a_host_nonvacuity'){fs.writeFileSync(path.join(args[1],'proof.json'),'{}');process.exit(0)}
fs.writeFileSync(path.join(args[1],'matrix.json'),JSON.stringify({driver_executable_sha256:hash(args[0]),source_manifest_sha256:hash(process.env.IDENTITYBENCH_SOURCE_MANIFEST)}));
`;
    const fakeCargo=String.raw`#!/usr/bin/env node
const fs=require('node:fs'),path=require('node:path');const target=process.env.CARGO_TARGET_DIR,code=${JSON.stringify(fake)};
const names=['public_obligation_mutations','public_obligation_d1_controls','public_obligation_policy_pairs','public_obligation_defensive_controls','public_d3_approval_mutation_panel','public_d6_approval_ownership_audit','public_d6_ownership_audit','public_d6_residual_audit','public_obligation_d8_controls','public_obligation_audit','public_starter_polarity','public_a2a_host_nonvacuity'];
fs.mkdirSync(path.join(target,'release','examples'),{recursive:true});
for(const file of [path.join(target,'release','identitybench'),...names.map(x=>path.join(target,'release','examples',x))])fs.writeFileSync(file,code,{mode:0o755});
`;
    await writeFile(join(mockbin,'cargo'),fakeCargo); await chmod(join(mockbin,'cargo'),0o755);
    const run=spawnSync(process.execPath,[script,'--source',source,'--out',output,'--h2',jar,'--parallel','2','--build-cache',cache],{encoding:'utf8',env:{...process.env,PATH:`${mockbin}:${process.env.PATH}`},timeout:60000});
    assert.equal(run.status,1,run.stderr);
    const terminal=JSON.parse(await readFile(join(output,'terminal.json')));
    assert.equal(terminal.exit_codes.bots,1); assert.equal(terminal.bots_summary_available,true); assert.equal(terminal.bots_binding_valid,true);
    assert.equal(terminal.exit_codes.starter_polarity,0); assert.equal(terminal.exit_codes.union,0);
    assert.equal(terminal.exit_codes.public_a2a_host_nonvacuity,0); assert.equal(terminal.sidecars_valid,true); assert.equal(terminal.passed,false);
    assert.ok(existsSync(join(cache,'release','identitybench')));
  } finally { await rm(root,{recursive:true,force:true}); }
});
