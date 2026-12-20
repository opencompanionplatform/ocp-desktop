// Fresh QA clone only; the immutable parent ASAR is never modified.
const asar=require('@electron/asar');
const fs=require('node:fs');
const path=require('node:path');
(async()=>{
 const [parent,stage,output]=process.argv.slice(2);
 if(!parent||!stage||!output||fs.existsSync(stage)) throw new Error('Fresh explicit stage required');
 fs.mkdirSync(stage,{recursive:true});asar.extractAll(parent,stage);
 for(const name of ['dist-electron','dist-renderer']){
  const target=path.resolve(stage,name);
  if(path.dirname(target)!==path.resolve(stage)) throw new Error('Staging escaped');
  fs.rmSync(target,{recursive:true,force:true});fs.cpSync(path.resolve(name),target,{recursive:true});
 }
 await asar.createPackage(stage,output);
 for(const [file,markers] of [
  ['electron/main.js',['ocp:scheduler-command','submitSystemScheduler','explicit consent']],
  ['electron/runtime-bridge.js',['schedulerContext','agent.scheduler.dispatch']],
  ['src/contracts/agent-scheduler.js',['ocp.agent-scheduler-command/1','scheduler-control']],
 ]){
  const bytes=asar.extractFile(output,path.join('dist-electron',file)).toString();
  if(!markers.every(marker=>bytes.includes(marker))) throw new Error('Missing Scheduler compiled boundary '+file);
 }
 const renderer=fs.readdirSync(path.join(stage,'dist-renderer','assets')).filter(name=>name.endsWith('.js')).map(name=>fs.readFileSync(path.join(stage,'dist-renderer','assets',name),'utf8')).join('\n');
 if(!renderer.includes('Background Tasks')||!renderer.includes('180 seconds')) throw new Error('Missing reference UI');
 console.log('SPRINT4_ASAR=PASS_PACKAGED_SCHEMA23_SCHEDULER');
})().catch(error=>{console.error(error.message);process.exitCode=1;});
