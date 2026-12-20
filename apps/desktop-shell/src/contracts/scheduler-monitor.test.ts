import {describe,expect,it,vi} from "vitest";
import {SchedulerMonitor} from "./scheduler-monitor";
import {SCHEDULER_SCHEMA, type SchedulerReply, type SchedulerRequest} from "./agent-scheduler";
const page:SchedulerReply={schema:"ocp.agent-scheduler-reply/1",kind:"page",observedAt:"2026-10-16T00:00:00Z",hostHealth:"ready",jobs:[],nextCursor:null};
describe("Scheduler monitor",()=>{
  it("remembers an established session but resets that evidence for a new Enable attempt",async()=>{
    const send=vi.fn(async():Promise<SchedulerReply>=>{throw new Error("unavailable");});
    const monitor=new SchedulerMonitor(send,()=>0);
    monitor.configure("a","live",true);
    monitor.configure("a","unavailable",true);
    expect(monitor.snapshot()).toMatchObject({enabled:false,sessionEstablished:true,fresh:false});
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-enable"});
    expect(monitor.snapshot()).toMatchObject({enabled:false,sessionEstablished:false,error:true});
    monitor.configure("b","disabled",true);
    expect(monitor.snapshot().sessionEstablished).toBe(false);
  });
  it("does not reuse a read across lost authority even if live status returns",async()=>{
    const f=await pendingRead();
    f.monitor.configure("a","unavailable",true);
    f.monitor.configure("a","live",true);
    f.complete(page);await f.read;
    expect(f.monitor.snapshot().fresh).toBe(false);
    await f.monitor.command(create);
    expect(f.send).toHaveBeenCalledTimes(2);
  });
  it("clears accepted freshness on authority loss even without an outstanding read",async()=>{
    const send=vi.fn(async()=>page);const monitor=new SchedulerMonitor(send,()=>0);
    monitor.configure("a","live",true);await monitor.tick();
    monitor.configure("a","unavailable",true);monitor.configure("a","live",true);
    expect(monitor.snapshot().fresh).toBe(false);
    await monitor.command(create);expect(send).toHaveBeenCalledTimes(1);
  });
  it("records successful Enable without claiming fresh host health",async()=>{
    const send=vi.fn(async():Promise<SchedulerReply>=>({schema:"ocp.agent-scheduler-reply/1",kind:"session",enabled:true}));
    const monitor=new SchedulerMonitor(send,()=>0);monitor.configure("a","disabled",true);
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-enable"});
    expect(monitor.snapshot()).toMatchObject({enabled:true,sessionEstablished:true,fresh:false,hostHealth:"unavailable"});
    await monitor.command(create);expect(send).toHaveBeenCalledTimes(1);
  });
  it("does not send control after authority changes during its preflight inspect",async()=>{
    let complete!:(reply:SchedulerReply)=>void;
    const send=vi.fn(async(request:SchedulerRequest):Promise<SchedulerReply>=>request.type==="scheduler-list"?page:new Promise(resolve=>{complete=resolve;}));
    const monitor=new SchedulerMonitor(send,()=>0);monitor.configure("a","live",true);await monitor.tick();
    const control=monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-control",jobId:"0199f000-0000-7000-8000-000000000001",command:"resume",expectedRevision:"0",idempotencyKey:"one-gesture"});
    monitor.configure("a","unavailable",true);monitor.configure("a","live",true);
    complete(page);await control;
    expect(send.mock.calls.map(call=>call[0].type)).toEqual(["scheduler-list","scheduler-inspect"]);
    expect(monitor.snapshot().fresh).toBe(false);
  });
  it("explicit re-enable resets stale focus and lists all recovered jobs without resuming",async()=>{
    let now=0;
    const job={jobId:"0199f000-0000-7000-8000-000000000001",taskId:"0199f000-0000-7000-8000-000000000003",dueAt:page.observedAt,state:"paused",revision:"110",completedSteps:109,totalSteps:120,resultAvailable:false} as const;
    const recovered:SchedulerReply={...page,jobs:[{workerActive:false,job},{workerActive:false,job:{...job,jobId:"0199f000-0000-7000-8000-000000000002",taskId:"0199f000-0000-7000-8000-000000000004",revision:"98",completedSteps:96}}]};
    const send=vi.fn(async(request:SchedulerRequest):Promise<SchedulerReply>=>{
      if(request.type==="scheduler-enable")return {schema:"ocp.agent-scheduler-reply/1",kind:"session",enabled:true};
      if(request.type==="scheduler-reference-create")return {schema:"ocp.agent-scheduler-reply/1",kind:"commit",receipt:{jobId:job.jobId,revision:"0"}};
      if(request.type==="scheduler-inspect")return {schema:"ocp.agent-scheduler-reply/1",kind:"observation",observation:{hostHealth:"ready",observedAt:page.observedAt,workerActive:false,job}};
      return recovered;
    });
    const monitor=new SchedulerMonitor(send,()=>now);monitor.configure("a","live",true);await monitor.tick();
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-reference-create",dueAt:page.observedAt,idempotencyKey:"first"});
    now=1000;await monitor.tick();expect(monitor.snapshot().jobs).toHaveLength(1);
    monitor.configure("a","unavailable",true);now=5000;
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-enable"});
    expect(monitor.snapshot().fresh).toBe(false);
    monitor.configure("a","live",true);await monitor.tick();
    expect(send.mock.calls.at(-1)?.[0]).toMatchObject({type:"scheduler-list",afterJobId:null});
    expect(monitor.snapshot().jobs).toHaveLength(2);
    expect(send.mock.calls.some(call=>call[0].type==="scheduler-control")).toBe(false);
  });
  const create:SchedulerRequest={schema:SCHEDULER_SCHEMA,type:"scheduler-reference-create",dueAt:page.observedAt,idempotencyKey:"one-user-click"};
  async function pendingRead() {
    let now=0;
    let complete!:(reply:SchedulerReply)=>void;
    let fail!:(error:Error)=>void;
    const send=vi.fn(async(request:SchedulerRequest):Promise<SchedulerReply>=>{
      if(request.type==="scheduler-list" && now===1000) return new Promise((resolve,reject)=>{complete=resolve;fail=reject;});
      if(request.type==="scheduler-reference-create") return {schema:"ocp.agent-scheduler-reply/1",kind:"commit",receipt:{jobId:"0199f000-0000-7000-8000-000000000001",revision:"0"}};
      return page;
    });
    const monitor=new SchedulerMonitor(send,()=>now);
    monitor.configure("a","live",true);await monitor.tick();now=1000;
    const read=monitor.tick();
    return {monitor,send,read,complete,fail,setNow:(value:number)=>{now=value;}};
  }
  it("preserves one explicit Create across an in-flight read, with its original key",async()=>{
    const f=await pendingRead();
    const action=f.monitor.command(create);
    expect(f.monitor.snapshot()).toMatchObject({busy:true,reading:true,actionQueued:true});
    await f.monitor.command({...create,idempotencyKey:"duplicate-click"});
    await f.monitor.tick();expect(f.send).toHaveBeenCalledTimes(2);
    f.complete(page);await f.read;await action;
    expect(f.send.mock.calls.map(call=>call[0].type)).toEqual(["scheduler-list","scheduler-list","scheduler-reference-create"]);
    expect(f.send.mock.calls[2][0]).toEqual(create);
    expect(f.monitor.snapshot()).toMatchObject({busy:false,reading:false,actionQueued:false,fresh:false});
  });
  it.each(["owner","hidden","expired","disposed","failed"])("drops waiting Create after %s invalidation, never retries",async(reason)=>{
    const f=await pendingRead();const action=f.monitor.command(create);
    if(reason==="owner")f.monitor.configure("b","live",true);
    if(reason==="hidden") {f.monitor.configure("a","live",false);f.monitor.configure("a","live",true);}
    if(reason==="expired") {f.monitor.configure("a","unavailable",true);f.monitor.configure("a","live",true);}
    if(reason==="disposed")f.monitor.dispose();
    if(reason==="failed")f.fail(new Error("unavailable"));else f.complete(page);
    await f.read;await action;expect(f.send).toHaveBeenCalledTimes(2);
  });
  it("only timer-reads at most once/sec, never enables or controls",async()=>{
    let now=0; const send=vi.fn(async(_request:SchedulerRequest)=>page); const monitor=new SchedulerMonitor(send,()=>now);
    monitor.configure("account-generation-1","live",true);
    await monitor.tick(); await monitor.tick(); expect(send).toHaveBeenCalledTimes(1);
    now=999; await monitor.tick(); expect(send).toHaveBeenCalledTimes(1);
    now=1000; await monitor.tick(); expect(send).toHaveBeenCalledTimes(2);
    expect(send.mock.calls.every(call=>call[0].type==="scheduler-list")).toBe(true);
  });
  it("single in-flight and hidden/disposed pages do not refresh or cancel",async()=>{
    let complete!:(reply:SchedulerReply)=>void;
    const send=vi.fn(()=>new Promise<SchedulerReply>(resolve=>{complete=resolve;}));
    const monitor=new SchedulerMonitor(send,()=>0); monitor.configure("a","live",true);
    const pending=monitor.tick(); await monitor.tick(); expect(send).toHaveBeenCalledTimes(1);
    monitor.configure("a","live",false); complete(page); await pending;
    await monitor.tick(); expect(send).toHaveBeenCalledTimes(1);
    monitor.dispose(); await monitor.tick(); expect(send).toHaveBeenCalledTimes(1);
  });
  it("discards late old-generation response and clears projection",async()=>{
    let complete!:(reply:SchedulerReply)=>void;
    const monitor=new SchedulerMonitor(()=>new Promise(resolve=>{complete=resolve;}),()=>0);
    monitor.configure("a","live",true); const pending=monitor.tick();
    monitor.configure("b","disabled",true); complete(page); await pending;
    expect(monitor.snapshot().fresh).toBe(false); expect(monitor.snapshot().hostHealth).toBe("unavailable");
  });
  it("marks data stale after 3sec and refuses writes without fresh health",async()=>{
    let now=0; const send=vi.fn(async()=>page); const monitor=new SchedulerMonitor(send,()=>now);
    monitor.configure("a","live",true); await monitor.tick(); expect(monitor.snapshot().fresh).toBe(true);
    now=3001; monitor.age(); expect(monitor.snapshot().fresh).toBe(false);
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-reference-create",dueAt:page.observedAt,idempotencyKey:"x"});
    expect(send).toHaveBeenCalledTimes(1);
  });
  it("commit receipt never rewinds observed progress or enables automatic retries",async()=>{
    const send=vi.fn(async()=>page); const monitor=new SchedulerMonitor(send,()=>0);
    monitor.configure("a","disabled",true);
    await monitor.tick(); expect(send).not.toHaveBeenCalled();
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-control",jobId:"0199f000-0000-7000-8000-000000000001",command:"resume",expectedRevision:"0",idempotencyKey:"x"});
    expect(send).not.toHaveBeenCalled();
  });
  it("explicit control inspects current state before its one CAS attempt",async()=>{
    const job={jobId:"0199f000-0000-7000-8000-000000000001",taskId:"0199f000-0000-7000-8000-000000000002",dueAt:page.observedAt,state:"running",revision:"20",completedSteps:19,totalSteps:120,resultAvailable:false} as const;
    const send=vi.fn(async(request:SchedulerRequest):Promise<SchedulerReply>=>request.type==="scheduler-list"?page:request.type==="scheduler-inspect"?{schema:"ocp.agent-scheduler-reply/1",kind:"observation",observation:{observedAt:page.observedAt,hostHealth:"ready",workerActive:true,job}}:{schema:"ocp.agent-scheduler-reply/1",kind:"commit",receipt:{jobId:job.jobId,revision:"21"}});
    const monitor=new SchedulerMonitor(send,()=>0);monitor.configure("a","live",true);await monitor.tick();
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-control",jobId:job.jobId,command:"pause",expectedRevision:"10",idempotencyKey:"single-gesture"});
    expect(send.mock.calls.map(call=>call[0].type)).toEqual(["scheduler-list","scheduler-inspect","scheduler-control"]);
    expect(send.mock.calls[2][0]).toMatchObject({expectedRevision:"20",idempotencyKey:"single-gesture"});
    expect(monitor.snapshot().fresh).toBe(false);
  });
  it("a denied mutation is not retried and does not pretend the live pipe is closed",async()=>{
    const send=vi.fn(async(request:SchedulerRequest):Promise<SchedulerReply>=>{if(request.type==="scheduler-reference-create")throw new Error("Error invoking remote method: Scheduler command denied");return page;});
    const monitor=new SchedulerMonitor(send,()=>0);monitor.configure("a","live",true);await monitor.tick();
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-reference-create",dueAt:page.observedAt,idempotencyKey:"once"});
    expect(send).toHaveBeenCalledTimes(2);expect(monitor.snapshot().enabled).toBe(true);expect(monitor.snapshot().fresh).toBe(false);
    expect(monitor.snapshot().denied).toBe(true);
  });
  it("follows a create receipt with fresh inspect, not an unrelated first page",async()=>{
    let now=0;
    const job={jobId:"0199f000-0000-7000-8000-000000000001",taskId:"0199f000-0000-7000-8000-000000000002",dueAt:page.observedAt,state:"running",revision:"1",completedSteps:0,totalSteps:120,resultAvailable:false} as const;
    const send=vi.fn(async(request:SchedulerRequest):Promise<SchedulerReply>=>request.type==="scheduler-reference-create"?{schema:"ocp.agent-scheduler-reply/1",kind:"commit",receipt:{jobId:job.jobId,revision:"0"}}:request.type==="scheduler-inspect"?{schema:"ocp.agent-scheduler-reply/1",kind:"observation",observation:{observedAt:page.observedAt,hostHealth:"ready",workerActive:true,job}}:page);
    const monitor=new SchedulerMonitor(send,()=>now);monitor.configure("a","live",true);await monitor.tick();
    await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-reference-create",dueAt:page.observedAt,idempotencyKey:"new"});
    expect(monitor.snapshot().fresh).toBe(false);now=1000;await monitor.tick();
    expect(send.mock.calls.at(-1)?.[0]).toMatchObject({type:"scheduler-inspect",jobId:job.jobId});
    expect(monitor.snapshot().jobs[0].job.revision).toBe("1");
  });
  it("coalesces a throttled page request and keeps that page on refresh",async()=>{
    let now=0;const send=vi.fn(async(_request:SchedulerRequest)=>page);
    const monitor=new SchedulerMonitor(send,()=>now);monitor.configure("a","live",true);await monitor.tick();
    const cursor="0199f000-0000-7000-8000-000000000001";
    now=100;await monitor.command({schema:SCHEDULER_SCHEMA,type:"scheduler-list",afterJobId:cursor,limit:32});
    expect(send).toHaveBeenCalledTimes(1);now=1000;await monitor.tick();now=2000;await monitor.tick();
    expect(send.mock.calls.slice(1).every(call=>call[0].type==="scheduler-list" && call[0].afterJobId===cursor)).toBe(true);
    expect(send).toHaveBeenCalledTimes(3);
  });
});
