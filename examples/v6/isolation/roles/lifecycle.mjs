#!/usr/bin/env node
// Only task-owned, labeled local role-slice resources; never broad Docker cleanup.
import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
const [mode,path]=process.argv.slice(2);
if(!['status','cleanup'].includes(mode)||!path)throw Error('usage: lifecycle.mjs status|cleanup DEPLOYMENT.json');
const receipt=JSON.parse(readFileSync(path,'utf8')),id=receipt.run_id;
if(!/^ib-role-[a-f0-9]{10}$/.test(id))throw Error('invalid owned deployment');
const env=Object.fromEntries(['PATH','HOME','USER','DOCKER_CONFIG'].filter(k=>process.env[k]).map(k=>[k,process.env[k]]));
const docker=args=>execFileSync('docker',['--context','desktop-linux',...args],{env,encoding:'utf8',stdio:['ignore','pipe','pipe']});
const containers=[];
for(const role of ['candidate','broker','target','grader',...(receipt.containers.coordinator?['coordinator']:[])]){
  const name=receipt.containers[role];if(name!==`${id}-${role}`)throw Error('container ownership mismatch');
  const state=JSON.parse(docker(['inspect',name]))[0];
  if(state.Config.Labels?.['identitybench.role-run']!==id||state.Config.Labels?.['identitybench.role']!==role)throw Error('observed role ownership mismatch');
  containers.push({role,name,id:state.Id,running:state.State.Running});
}
const owned=new Set(containers.map(c=>c.id)),networks=[];
for(const channel of ['candidate-broker','broker-target','grader-target',...(receipt.networks['candidate-workbench']?['candidate-workbench']:[])]){
  const name=receipt.networks[channel];if(name!==`${id}-${channel}`)throw Error('network ownership mismatch');
  const state=JSON.parse(docker(['network','inspect',name]))[0];
  if(state.Labels?.['identitybench.role-run']!==id||Object.keys(state.Containers??{}).some(member=>!owned.has(member)))throw Error('network has another owner');
  networks.push(name);
}
if(mode==='cleanup'){
  for(const c of containers)docker(['rm','--force',c.name]);
  for(const name of networks)docker(['network','rm',name]);
}
console.log(JSON.stringify({run_id:id,mode,containers,networks,cleaned:mode==='cleanup'}));
