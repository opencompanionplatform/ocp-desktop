/** Frozen ADR-0067 data boundary. Validation grants no consent or authority. */
export const SCHEDULER_SCHEMA = "ocp.agent-scheduler-command/1" as const;
const REPLY_SCHEMA = "ocp.agent-scheduler-reply/1";
export type SchedulerRequest = Readonly<{schema: typeof SCHEDULER_SCHEMA} & (
  {type:"scheduler-enable" | "scheduler-disable"} |
  {type:"scheduler-reference-create";dueAt:string;idempotencyKey:string} |
  {type:"scheduler-control";jobId:string;command:"pause"|"resume"|"cancel";expectedRevision:string;idempotencyKey:string} |
  {type:"scheduler-inspect";jobId:string} |
  {type:"scheduler-list";afterJobId:string|null;limit:number})>;
export type SchedulerJob = Readonly<{jobId:string;taskId:string;dueAt:string;state:"scheduled"|"running"|"pause-requested"|"cancel-requested"|"paused"|"completed"|"cancelled"|"quarantined";revision:string;completedSteps:number;totalSteps:number;resultAvailable:boolean}>;
export type SchedulerEntry = Readonly<{workerActive:boolean;job:SchedulerJob}>;
export type SchedulerReply = Readonly<{schema:typeof REPLY_SCHEMA} & (
  {kind:"session";enabled:boolean} |
  {kind:"commit";receipt:{jobId:string;revision:string}} |
  {kind:"observation";observation:SchedulerEntry & {observedAt:string;hostHealth:"ready"|"faulted"}} |
  {kind:"page";observedAt:string;hostHealth:"ready"|"faulted";jobs:readonly SchedulerEntry[];nextCursor:string|null})>;
type RecordValue = Record<string, unknown>;
const record = (v:unknown):v is RecordValue => typeof v === "object" && v !== null && !Array.isArray(v);
const exact = (v:RecordValue, keys:string[]) => Object.keys(v).length === keys.length && keys.every(k => Object.hasOwn(v,k));
const id = (v:unknown):v is string => typeof v === "string" && /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(v);
const revision = (v:unknown) => typeof v === "string" && /^(0|[1-9][0-9]{0,19})$/.test(v) && BigInt(v) <= 18446744073709551615n;
const key = (v:unknown) => typeof v === "string" && v.trim().length > 0 && new TextEncoder().encode(v).length <= 128 && !/\p{Cc}/u.test(v)
  && ![...v].some(ch=>{const cp=ch.codePointAt(0)!;return cp>=0xD800 && cp<=0xDFFF;});
function date(v:unknown):v is string {
  if (typeof v !== "string" || !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?(Z|[+-]\d{2}:\d{2})$/.test(v) || !Number.isFinite(Date.parse(v))) return false;
  const y=Number(v.slice(0,4)), m=Number(v.slice(5,7)), d=Number(v.slice(8,10));
  const leap=y%4===0 && (y%100!==0 || y%400===0);
  return m>=1 && m<=12 && d>=1 && d<=[31,leap?29:28,31,30,31,30,31,31,30,31,30,31][m-1]
    && Number(v.slice(11,13))<=23 && Number(v.slice(14,16))<=59 && Number(v.slice(17,19))<=59;
}
function boundedClone(v:unknown, max:number):unknown {
  try { const raw=JSON.stringify(v); return raw && new TextEncoder().encode(raw).length <= max ? JSON.parse(raw) as unknown : null; } catch { return null; }
}
export function schedulerRequest(value:unknown):SchedulerRequest|null {
  const v=boundedClone(value,36*1024);
  if (!record(v) || v.schema!==SCHEDULER_SCHEMA) return null;
  const base=["schema","type"];
  let good=false;
  switch(v.type) {
    case "scheduler-enable": case "scheduler-disable": good=exact(v,base); break;
    case "scheduler-reference-create": good=exact(v,[...base,"dueAt","idempotencyKey"]) && date(v.dueAt) && key(v.idempotencyKey); break;
    case "scheduler-control": good=exact(v,[...base,"jobId","command","expectedRevision","idempotencyKey"]) && id(v.jobId) && ["pause","resume","cancel"].includes(String(v.command)) && revision(v.expectedRevision) && key(v.idempotencyKey); break;
    case "scheduler-inspect": good=exact(v,[...base,"jobId"]) && id(v.jobId); break;
    case "scheduler-list": good=exact(v,[...base,"afterJobId","limit"]) && (v.afterJobId===null || id(v.afterJobId)) && Number.isInteger(v.limit) && Number(v.limit)>=1 && Number(v.limit)<=32; break;
  }
  if (!good) return null;
  if (v.type==="scheduler-reference-create") {
    const raw=String(v.dueAt), fraction=/\.(\d{1,9})/.exec(raw)?.[1];
    v.dueAt=new Date(raw).toISOString().replace(/\.\d{3}Z$/,fraction?`.${fraction}Z`:"Z");
  }
  return v as SchedulerRequest;
}
function job(v:unknown):v is SchedulerJob {
  if (!record(v) || !exact(v,["jobId","taskId","dueAt","state","revision","completedSteps","totalSteps","resultAvailable"])) return false;
  return id(v.jobId) && id(v.taskId) && date(v.dueAt) && revision(v.revision)
    && ["scheduled","running","pause-requested","cancel-requested","paused","completed","cancelled","quarantined"].includes(String(v.state))
    && Number.isInteger(v.totalSteps) && Number(v.totalSteps)>=1 && Number(v.totalSteps)<=10000
    && Number.isInteger(v.completedSteps) && Number(v.completedSteps)>=0 && Number(v.completedSteps)<=Number(v.totalSteps)
    && typeof v.resultAvailable==="boolean" && (v.state==="completed")===v.resultAvailable
    && (v.state!=="completed" || v.completedSteps===v.totalSteps);
}
function entry(v:unknown,health:unknown,observation=false):v is SchedulerEntry {
  return record(v) && exact(v,observation?["observedAt","hostHealth","workerActive","job"]:["workerActive","job"])
    && job(v.job) && typeof v.workerActive==="boolean"
    && (!v.workerActive || (health==="ready" && ["running","pause-requested","cancel-requested"].includes(v.job.state)));
}
export function schedulerReply(value:unknown):SchedulerReply|null {
  const v=boundedClone(value,96*1024);
  if (!record(v) || v.schema!==REPLY_SCHEMA) return null;
  const base=["schema","kind"];
  let good=false;
  switch(v.kind) {
    case "session": good=exact(v,[...base,"enabled"]) && typeof v.enabled==="boolean"; break;
    case "commit": good=exact(v,[...base,"receipt"]) && record(v.receipt) && exact(v.receipt,["jobId","revision"]) && id(v.receipt.jobId) && revision(v.receipt.revision); break;
    case "observation": good=exact(v,[...base,"observation"]) && record(v.observation) && date(v.observation.observedAt) && ["ready","faulted"].includes(String(v.observation.hostHealth)) && entry(v.observation,v.observation.hostHealth,true); break;
    case "page": {
      if (!exact(v,[...base,"observedAt","hostHealth","jobs","nextCursor"]) || !date(v.observedAt) || !["ready","faulted"].includes(String(v.hostHealth)) || !Array.isArray(v.jobs) || v.jobs.length>32 || !v.jobs.every(e=>entry(e,v.hostHealth))) break;
      const jobs=v.jobs as SchedulerEntry[];
      good=new Set(jobs.map(e=>e.job.taskId.toLowerCase())).size===jobs.length
        && jobs.every((e,i)=>i===0 || jobs[i-1].job.jobId.toLowerCase()<e.job.jobId.toLowerCase())
        && jobs.filter(e=>e.workerActive).length<=1
        && (v.nextCursor===null || (id(v.nextCursor) && v.nextCursor.toLowerCase()===jobs.at(-1)?.job.jobId.toLowerCase()));
      break;
    }
  }
  return good ? v as SchedulerReply : null;
}
export function matchesSchedulerReply(request:SchedulerRequest,reply:SchedulerReply):boolean {
  switch(request.type) {
    case "scheduler-enable": return reply.kind==="session" && reply.enabled;
    case "scheduler-disable": return reply.kind==="session" && !reply.enabled;
    case "scheduler-reference-create": return reply.kind==="commit";
    case "scheduler-control": return reply.kind==="commit" && reply.receipt.jobId.toLowerCase()===request.jobId.toLowerCase();
    case "scheduler-inspect": return reply.kind==="observation" && reply.observation.job.jobId.toLowerCase()===request.jobId.toLowerCase();
    case "scheduler-list": return reply.kind==="page" && reply.jobs.length<=request.limit
      && (reply.nextCursor===null || reply.jobs.length===request.limit)
      && (request.afterJobId===null || reply.jobs.every(e=>e.job.jobId.toLowerCase()>request.afterJobId!.toLowerCase()));
  }
}
