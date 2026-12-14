import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp,readFile,rm,access,stat } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { gzipSync } from 'node:zlib';
import { extractArtifacts } from './runner.mjs';

// Independent wire fixture: enough USTAR framing to exercise the host trust boundary.
function frame(name,type='0',content=Buffer.from('{}')){
  const header=Buffer.alloc(512);
  header.write(name,0,100);header.write('0000777\0',100);header.write('0000000\0',108);header.write('0000000\0',116);
  header.write(content.length.toString(8).padStart(11,'0')+'\0',124);header.fill(32,148,156);header.write(type,156);
  header.write('ustar\0',257);header.write('00',263);
  const checksum=header.reduce((sum,byte)=>sum+byte,0);
  header.write(checksum.toString(8).padStart(6,'0')+'\0 ',148);
  const padding=Buffer.alloc((512-content.length%512)%512);
  return Buffer.concat([header,content,padding]);
}
const encode=bytes=>gzipSync(Buffer.concat([bytes,Buffer.alloc(1024)])).toString('base64');

test('exports a flat JSON artifact without preserving executable mode',async()=>{
  const root=await mkdtemp(join(tmpdir(),'ib-isolation-tar-'));
  try{await extractArtifacts(encode(frame('./run.json')),join(root,'artifacts'));assert.equal(await readFile(join(root,'artifacts/run.json'),'utf8'),'{}');assert.equal((await stat(join(root,'artifacts/run.json'))).mode&0o777,0o600);}
  finally{await rm(root,{recursive:true,force:true});}
});

test('rejects host path traversal, absolute paths and links from a compromised container',async()=>{
  const root=await mkdtemp(join(tmpdir(),'ib-isolation-tar-'));
  try{
    for(const [index,[name,type]]of [['../outside.json','0'],['/tmp/outside.json','0'],['run.json','2'],['run.json','1']].entries()){
      await assert.rejects(extractArtifacts(encode(frame(name,type)),join(root,'attempt-'+index)),/unsupported export entry/);
    }
    await assert.rejects(access(join(root,'outside.json')));
  }finally{await rm(root,{recursive:true,force:true});}
});

test('rejects duplicate artifact names and corrupt archive headers',async()=>{
  const root=await mkdtemp(join(tmpdir(),'ib-isolation-tar-'));
  try{
    await assert.rejects(extractArtifacts(encode(Buffer.concat([frame('run.json'),frame('run.json')])),join(root,'duplicate')),/EEXIST/);
    const corrupt=frame('run.json');corrupt[10]^=1;
    await assert.rejects(extractArtifacts(encode(corrupt),join(root,'corrupt')),/invalid export tar header/);
  }finally{await rm(root,{recursive:true,force:true});}
});

test('bounds decompression before processing a container-controlled archive',async()=>{
  const root=await mkdtemp(join(tmpdir(),'ib-isolation-tar-'));
  try{
    const bomb=gzipSync(Buffer.alloc(64*1024*1024+1)).toString('base64');
    await assert.rejects(extractArtifacts(bomb,join(root,'bomb')));
    await assert.rejects(access(join(root,'bomb')));
  }finally{await rm(root,{recursive:true,force:true});}
});
