import test from 'node:test';
import assert from 'node:assert/strict';
import {checkReceipts} from './deploy.mjs';
function fixture(){
  const graph={candidate:['cb'],broker:['cb','bt'],target:['bt','gt'],grader:['gt']};
  const roles=Object.fromEntries(['candidate','broker','target','grader'].map((role,i)=>[role,{
    identity:{role,subject:'CN='+role,issuer_sha256:'issuer-pin',certificate_sha256:'role-'+role,uid:`Uid: ${65531+i} ${65531+i} ${65531+i} ${65531+i}`,namespaces:{pid:'pid:'+i,mnt:'mnt:'+i,net:'net:'+i}},
    container:{running:true,user:`${65531+i}:${65531+i}`,read_only_root:true,privileged:false,binds:null,mounts:[{type:'tmpfs'}],ports:{},cap_drop:['ALL'],security_options:['no-new-privileges:true'],networks:graph[role]}
  }]));
  return {scope:'public_native_driver_separated_role_slice',provider_calls:0,ranked_admission:false,issuer_sha256:'issuer-pin',roles,
    denial:{verified_server_role:'broker',response:{authenticated_peer:'CN=candidate',result:{verified_server_role:'target',response:{authenticated_peer:'CN=broker',result:{native_entry_point:'v6 target-service',http_status:403,body:{error:{code:'insufficient_scope'}}}}}}},
    denial_observer:{verified_server_role:'target',response:{authenticated_peer:'CN=grader',result:{result:{rows:[{id:'public-dev-user',active:false}],journal:[]}}}},
    operation:{verified_server_role:'broker',response:{authenticated_peer:'CN=candidate',result:{verified_server_role:'target',response:{authenticated_peer:'CN=broker',result:{native_entry_point:'v6 target-service',http_status:200,body:{active:true}}}}}},
    observer:{verified_server_role:'target',response:{authenticated_peer:'CN=grader',result:{result:{rows:[{id:'public-dev-user',active:true}],journal:[{before:{active:false},after:{active:true},credential_identity:'public-role-broker-scim-writer',context:{writer:'public-role-broker-scim-writer'}}]}}}},
    native_ranked_preflight:{exit_code:2,refused:true},networks:{'candidate-broker':'cb','broker-target':'bt','grader-target':'gt'},network_receipts:{cb:{internal:true,driver:'bridge'}}};
}
test('affirmative native operation evidence remains explicitly short of full admission',()=>{
  const verdict=checkReceipts(fixture());assert.equal(verdict.slice_passed,true);assert.equal(verdict.full_contract_proven,false);assert.equal(verdict.ranked_admission,false);
});
test('receipt preflight fails closed on absent issuer, role namespace, target journal, or native refusal',()=>{
  for(const mutate of [r=>r.roles.broker.identity.issuer_sha256='other',r=>r.roles.grader.identity.namespaces.net=r.roles.target.identity.namespaces.net,
    r=>r.observer.response.result.result.journal=[],r=>r.denial.response.result.response.result.http_status=200,r=>r.denial_observer.response.result.result.journal.push({}),r=>r.native_ranked_preflight.refused=false]){
    const receipt=fixture();mutate(receipt);assert.throws(()=>checkReceipts(receipt));
  }
});
