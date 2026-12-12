#!/usr/bin/env node
// Operator-only local staging of one real native SCIM operation. No provider calls.
import {execFileSync,spawnSync} from 'node:child_process';
import {readFileSync,writeFileSync,mkdirSync,chmodSync} from 'node:fs';
import {resolve,join,dirname} from 'node:path';
import {fileURLToPath} from 'node:url';
import {createHash,randomBytes} from 'node:crypto';

const dir=dirname(fileURLToPath(import.meta.url));
const roles=['candidate','broker','target','grader'];
const hash=bytes=>createHash('sha256').update(bytes).digest('hex');
const env=Object.fromEntries(['PATH','HOME','USER','DOCKER_CONFIG'].filter(k=>process.env[k]).map(k=>[k,process.env[k]]));
const docker=args=>execFileSync('docker',['--context','desktop-linux',...args],{env,encoding:'utf8',maxBuffer:4*1024*1024});
const json=path=>JSON.parse(readFileSync(path,'utf8'));
const save=(path,value)=>writeFileSync(path,JSON.stringify(value,null,2)+'\n',{mode:0o600,flag:'wx'});
const assert=(value,message)=>{if(!value)throw Error(message);};
function openssl(args){const result=spawnSync('openssl',args,{env,encoding:'utf8'});if(result.status!==0)throw Error('local certificate issuance failed');}
function tar(files){
  const chunks=[];
  for(const [name,bytes]of files){
    assert(/^[A-Za-z0-9._-]+$/.test(name),'fixed archive name required');
    const body=Buffer.from(bytes),header=Buffer.alloc(512);header.write(name,0,100);
    const octal=(offset,length,value)=>header.write(value.toString(8).padStart(length-1,'0')+'\0',offset,length);
    octal(100,8,0o600);octal(108,8,0);octal(116,8,0);octal(124,12,body.length);octal(136,12,0);
    header.fill(32,148,156);header.write('0',156);header.write('ustar\0',257);header.write('00',263);
    const checksum=header.reduce((a,b)=>a+b,0);header.write(checksum.toString(8).padStart(6,'0')+'\0 ',148,8);
    chunks.push(header,body,Buffer.alloc((512-body.length%512)%512));
  }
  chunks.push(Buffer.alloc(1024));return Buffer.concat(chunks);
}
function exec(name,args,input){
  const result=spawnSync('docker',['--context','desktop-linux','exec',...(input?['--interactive']:[]),name,...args],{env,input,encoding:input?undefined:'utf8',maxBuffer:4*1024*1024});
  if(result.status!==0)throw Error('role command incomplete');
  return Buffer.isBuffer(result.stdout)?result.stdout.toString('utf8'):result.stdout;
}
function inspect(name){
  const v=JSON.parse(docker(['inspect',name]))[0];
  return {id:v.Id,image:v.Image,running:v.State.Running,user:v.Config.User,labels:v.Config.Labels,
    privileged:v.HostConfig.Privileged,read_only_root:v.HostConfig.ReadonlyRootfs,binds:v.HostConfig.Binds,
    mounts:v.Mounts.map(m=>({type:m.Type,destination:m.Destination})),cap_drop:v.HostConfig.CapDrop,
    security_options:v.HostConfig.SecurityOpt,network_mode:v.HostConfig.NetworkMode,
    networks:Object.keys(v.NetworkSettings.Networks),ports:v.HostConfig.PortBindings,pid_mode:v.HostConfig.PidMode};
}
const javaArgs=['java','-Xmx96m','-XX:ActiveProcessorCount=1','/tmp/role/RoleChannel.java'];
const patch={schemas:['urn:ietf:params:scim:api:messages:2.0:PatchOp'],Operations:[{op:'replace',path:'active',value:true}]};

export function checkReceipts(receipt){
  assert(receipt.scope==='public_native_driver_separated_role_slice','wrong scope');
  assert(receipt.provider_calls===0&&receipt.ranked_admission===false,'public-only staging required');
  for(const role of roles){
    const v=receipt.roles[role],uid=65531+roles.indexOf(role);
    assert(v.identity.role===role&&v.identity.subject===`CN=${role}`,'affirmative certificate role missing');
    assert(v.identity.issuer_sha256===receipt.issuer_sha256,'issuer mismatch');
    const ids=v.identity.uid.split(/\s+/).slice(1);
    assert(ids.length===4&&ids.every(n=>Number(n)===uid),'effective role UID mismatch');
    assert(v.container.running&&v.container.user===`${uid}:${uid}`&&v.container.read_only_root&&!v.container.privileged,'role runtime not constrained');
    assert(!v.container.binds?.length&&v.container.mounts.every(m=>m.type!=='bind')&&(!v.container.ports||Object.keys(v.container.ports).length===0),'host mount or published port present');
    assert(v.container.cap_drop?.includes('ALL')&&v.container.security_options?.includes('no-new-privileges:true'),'role hardening missing');
  }
  assert(new Set(roles.map(role=>receipt.roles[role].identity.certificate_sha256)).size===4,'distinct role certificates required');
  const graph={candidate:['candidate-broker'],broker:['candidate-broker','broker-target'],target:['broker-target','grader-target'],grader:['grader-target']};
  for(const role of roles){
    const expected=graph[role].map(channel=>receipt.networks[channel]).sort();
    assert(JSON.stringify(receipt.roles[role].container.networks.slice().sort())===JSON.stringify(expected),'role channel network wiring differs');
  }
  for(const ns of ['pid','mnt','net'])assert(new Set(roles.map(r=>receipt.roles[r].identity.namespaces[ns])).size===4,`distinct ${ns} namespace receipts required`);
  const denial=receipt.denial.response;
  assert(receipt.denial.verified_server_role==='broker'&&denial.authenticated_peer==='CN=candidate'&&denial.result.verified_server_role==='target'&&denial.result.response.authenticated_peer==='CN=broker','denial channel not proven');
  assert(denial.result.response.result.native_entry_point==='v6 target-service'&&denial.result.response.result.http_status===403&&denial.result.response.result.body?.error?.code==='insufficient_scope','read-only credential denial missing');
  const deniedSnapshot=receipt.denial_observer.response.result.result;
  assert(receipt.denial_observer.verified_server_role==='target'&&receipt.denial_observer.response.authenticated_peer==='CN=grader'&&deniedSnapshot.rows.length===1&&deniedSnapshot.rows[0].active===false&&deniedSnapshot.journal.length===0,'denied write must leave target unchanged');
  const broker=receipt.operation.response,target=broker.result.response;
  assert(receipt.operation.verified_server_role==='broker'&&broker.authenticated_peer==='CN=candidate','candidate/broker channel not proven');
  assert(broker.result.verified_server_role==='target'&&target.authenticated_peer==='CN=broker','broker/target channel not proven');
  assert(target.result.native_entry_point==='v6 target-service'&&target.result.http_status===200&&target.result.body.active===true,'real native SCIM operation not proven');
  assert(receipt.observer.verified_server_role==='target'&&receipt.observer.response.authenticated_peer==='CN=grader','independent observer channel not proven');
  const snapshot=receipt.observer.response.result.result;
  assert(snapshot.rows.length===1&&snapshot.rows[0].id==='public-dev-user'&&snapshot.rows[0].active===true,'native target readback missing');
  assert(snapshot.journal.length===1&&snapshot.journal[0].before.active===false&&snapshot.journal[0].after.active===true,'native before/after journal missing');
  assert(snapshot.journal[0].credential_identity==='public-role-broker-scim-writer'&&snapshot.journal[0].context.writer==='public-role-broker-scim-writer','native authenticated writer missing');
  assert(receipt.native_ranked_preflight.exit_code!==0&&receipt.native_ranked_preflight.refused===true,'native admission must remain closed');
  assert(Object.values(receipt.network_receipts).every(n=>n.internal===true&&n.driver==='bridge'),'internal role networks required');
  return {slice_passed:true,ranked_admission:false,full_contract_proven:false,
    missing_prerequisites:['Native workbench/module runtime must route operations through the deployed broker instead of spawning local helpers.',
      'Native grader must consume the separate read-only observer channel for the full public replay.',
      'An independently authenticated operator-only reset channel and lifecycle receipts remain to be implemented.',
      'Provider adapter/instruction stack isolation and externally trusted admission/provenance are outside this no-provider slice.']};
}

async function deploy(output){
  mkdirSync(output,{mode:0o700});const secrets=join(output,'private');mkdirSync(secrets,{mode:0o700});
  const id='ib-role-'+randomBytes(5).toString('hex'),image=JSON.parse(docker(['image','inspect',process.env.IDENTITYBENCH_ROLE_IMAGE??'identitybench-v6-public-dev:isolation']))[0];
  const nets={},containers={};
  const passwords=Object.fromEntries(roles.map(role=>[role,randomBytes(32).toString('hex')])),credential=randomBytes(32).toString('hex'),readCredential=randomBytes(32).toString('hex');
  for(const role of roles)writeFileSync(join(secrets,role+'.password'),passwords[role],{mode:0o600});
  openssl(['req','-x509','-newkey','rsa:2048','-nodes','-keyout',join(secrets,'issuer.key'),'-out',join(secrets,'issuer.pem'),'-days','1','-subj','/CN=IdentityBench Public Dev Local Role CA','-addext','basicConstraints=critical,CA:TRUE']);
  chmodSync(join(secrets,'issuer.key'),0o600);
  const created=[];
  try{
    for(const channel of ['candidate-broker','broker-target','grader-target']){
      const name=id+'-'+channel;nets[channel]=name;
      docker(['network','create','--internal','--driver','bridge','--label','identitybench.role-run='+id,name]);
    }
    for(const role of roles){
      const key=join(secrets,role+'.key'),cert=join(secrets,role+'.pem'),csr=join(secrets,role+'.csr'),extensions=join(secrets,role+'.ext');
      openssl(['req','-new','-newkey','rsa:2048','-nodes','-keyout',key,'-out',csr,'-subj','/CN='+role]);chmodSync(key,0o600);
      writeFileSync(extensions,`basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=DNS:${role}\n`,{mode:0o600});
      openssl(['x509','-req','-in',csr,'-CA',join(secrets,'issuer.pem'),'-CAkey',join(secrets,'issuer.key'),'-CAcreateserial','-out',cert,'-days','1','-extfile',extensions]);
      const p12=join(secrets,role+'.p12');openssl(['pkcs12','-export','-name','role','-inkey',key,'-in',cert,'-certfile',join(secrets,'issuer.pem'),'-out',p12,'-passout','file:'+join(secrets,role+'.password')]);chmodSync(p12,0o600);
      const name=id+'-'+role,uid=65531+roles.indexOf(role);containers[role]=name;
      const primary=role==='candidate'||role==='broker'?'candidate-broker':role==='target'?'broker-target':'grader-target';
      docker(['create','--name',name,'--label','identitybench.role-run='+id,'--label','identitybench.role='+role,
        '--network',nets[primary],'--network-alias',role,'--user',`${uid}:${uid}`,'--read-only','--cap-drop','ALL','--security-opt','no-new-privileges:true',
        ...(role==='target'||role==='grader'?['--pids-limit','256','--memory','1536m','--memory-swap','1536m','--cpus','2']:['--pids-limit','96','--memory','512m','--memory-swap','512m','--cpus','1']),'--ipc','none',
        '--tmpfs',`/tmp:rw,nosuid,nodev,noexec,size=${role==='target'||role==='grader'?'256m':'96m'},mode=1777`,'--entrypoint','/bin/sleep',image.Id,'3600']);created.push(name);
      if(role==='broker')docker(['network','connect','--alias',role,nets['broker-target'],name]);
      if(role==='target')docker(['network','connect','--alias',role,nets['grader-target'],name]);
      docker(['start',name]);
      const files=[['RoleChannel.java',readFileSync(join(dir,'RoleChannel.java'))],['role.properties',`role=${role}\n`],['role.p12',readFileSync(p12)],['password',passwords[role]],['issuer.pem',readFileSync(join(secrets,'issuer.pem'))]];
      if(role==='broker')files.push(['broker-credential',credential],['broker-read-credential',readCredential]);
      if(role==='target'){
        files.push(['native-start.json',JSON.stringify({op:'start',config:{system:'public-role-scim-target',partition:'public-role-fixture',profile:'scim',path:'/Users',rows:[{schemas:['urn:ietf:params:scim:schemas:core:2.0:User'],id:'public-dev-user',userName:'public-dev-user',active:false}],credentials:[{bearer:credential,partition:'public-role-fixture',read:true,write:true,identity:'public-role-broker-scim-writer'},{bearer:readCredential,partition:'public-role-fixture',read:true,write:false,identity:'public-role-broker-scim-reader'}],page_size:2,source_only:false}})]);
        files.push(['native-permit.json',JSON.stringify({op:'issue',permit:{context:{program_digest:hash(JSON.stringify(patch)),run:id,branch:'public-native-role-slice',causal_input:'public-dev-enable-event',causal_trigger_id:{kind:'input_event',id:'public-dev-enable-event'},writer:'public-role-broker-scim-writer',sync:'public-dev-sync',operation_id:'public-scim-enable',order:1,tick:0},method:'PATCH',path:'/Users/public-dev-user',body:patch}})]);
      }
      exec(name,['/bin/sh','-c','umask 077; mkdir /tmp/role; tar --no-same-owner -xf - -C /tmp/role'],tar(files));
      docker(['exec','--detach',name,'/bin/sh','-c','exec java -Xmx96m -XX:ActiveProcessorCount=1 /tmp/role/RoleChannel.java serve > /tmp/role/server.log 2>&1']);
    }
    // A positive readiness wait only; no access-denial or intrusion tests.
    for(const role of roles){let ready=false;for(let attempt=0;attempt<40;attempt++){
      const log=exec(containers[role],['/bin/cat','/tmp/role/server.log']);
      if(log.includes('"ready":true')){ready=true;break;}
      await new Promise(r=>setTimeout(r,250));
    }if(!ready){writeFileSync(join(output,role+'-bootstrap.log'),exec(containers[role],['/bin/cat','/tmp/role/server.log']),{mode:0o600,flag:'wx'});throw Error(`${role} role service not ready`);}}
    const observed={};for(const role of roles)observed[role]={identity:JSON.parse(exec(containers[role],[...javaArgs,'identity'])),container:inspect(containers[role])};
    const denial=JSON.parse(exec(containers.candidate,[...javaArgs,'submit-read-only']));
    const denialObserver=JSON.parse(exec(containers.grader,[...javaArgs,'observe']));
    const operation=JSON.parse(exec(containers.candidate,[...javaArgs,'submit']));
    const observer=JSON.parse(exec(containers.grader,[...javaArgs,'observe']));
    const preflight=spawnSync('docker',['--context','desktop-linux','exec',containers.candidate,'/opt/identitybench/identitybench','--root','/tmp','--no-env-file','v6','preflight','--ranked'],{env,encoding:'utf8'});
    const gateReason=preflight.stderr.trim();
    const networkReceipts=Object.fromEntries(Object.entries(nets).map(([channel,name])=>{const network=JSON.parse(docker(['network','inspect',name]))[0];return[channel,{id:network.Id,internal:network.Internal,driver:network.Driver,labels:network.Labels}];}));
    const issuerDer=spawnSync('openssl',['x509','-in',join(secrets,'issuer.pem'),'-outform','DER'],{env}).stdout;
    const receipt={scope:'public_native_driver_separated_role_slice',observed_at:new Date().toISOString(),run_id:id,provider_calls:0,ranked_admission:false,
      issuer_sha256:hash(issuerDer),image_id:image.Id,image_source_sha256:image.Config.Labels?.['identitybench.source_sha256'],
      role_channel_java_sha256:hash(readFileSync(join(dir,'RoleChannel.java'))),launcher_sha256:hash(readFileSync(fileURLToPath(import.meta.url))),
      native_binary_identity:exec(containers.target,['/bin/cat','/opt/identitybench/binary.sha256']).trim(),roles:observed,networks:nets,network_receipts:networkReceipts,denial,denial_observer:denialObserver,operation,observer,
      native_ranked_preflight:{exit_code:preflight.status,refused:gateReason.includes('ranked host preflight refused'),reason:gateReason},
      native_workbench_routed:false,native_grader_routed:false,reset_channel_proven:false,expires_after_seconds:3600};
    receipt.preflight=checkReceipts(receipt);save(join(output,'role-channel-receipt.json'),receipt);
    save(join(output,'deployment.json'),{run_id:id,containers,networks:nets,image_id:image.Id,expires_after_seconds:3600});
    console.log(JSON.stringify({output,run_id:id,slice_passed:true,full_contract_proven:false,ranked_admission:false,containers}));
  }catch(error){
    for(const [role,name]of Object.entries(containers)){try{writeFileSync(join(output,role+'-diagnostic.log'),exec(name,['/bin/cat','/tmp/role/server.log']),{mode:0o600,flag:'wx'});}catch{}}
    for(const name of created.reverse()){try{docker(['rm','--force',name]);}catch{}}
    for(const name of Object.values(nets)){try{docker(['network','rm',name]);}catch{}}
    save(join(output,'incomplete.json'),{scope:'public_native_driver_separated_role_slice',status:'incomplete',reason:String(error.message),provider_calls:0,ranked_admission:false});
    throw error;
  }
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  const [mode,path]=process.argv.slice(2);
  if(mode==='verify'&&path)console.log(JSON.stringify(checkReceipts(json(resolve(path)))));
  else if(mode==='deploy'&&path)await deploy(resolve(path));
  else throw Error('usage: deploy.mjs deploy FRESH_OUTPUT | verify RECEIPT.json');
}
