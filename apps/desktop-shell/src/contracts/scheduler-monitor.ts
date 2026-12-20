import {SCHEDULER_SCHEMA, matchesSchedulerReply, schedulerReply, type SchedulerEntry, type SchedulerReply, type SchedulerRequest} from "./agent-scheduler";
type View = Readonly<{enabled:boolean;sessionEstablished:boolean;busy:boolean;reading:boolean;actionQueued:boolean;fresh:boolean;hostHealth:"ready"|"faulted"|"unavailable";jobs:readonly SchedulerEntry[];nextCursor:string|null;error:boolean;denied:boolean;pendingStop:string|null}>;
/** No timers here: the visible component calls tick. Timed work is reads ONLY. */
export class SchedulerMonitor {
  private value:View={enabled:false,sessionEstablished:false,busy:false,reading:false,actionQueued:false,fresh:false,hostHealth:"unavailable",jobs:[],nextCursor:null,error:false,denied:false,pendingStop:null};
  private owner="";
  private epoch=0;
  private visible=false;
  private disposed=false;
  private received:number|null=null;
  private lastRead=-Infinity;
  private pageCursor:string|null=null;
  private focusedJobId:string|null=null;
  private pendingRead:SchedulerRequest|null=null;
  private readFinished:Promise<void>|null=null;
  private intentEpoch=0;
  private authorityEpoch=0;
  private listeners=new Set<()=>void>();
  constructor(private send:(request:SchedulerRequest)=>Promise<SchedulerReply>,private now:()=>number) {}
  snapshot=():View=>this.value;
  subscribe=(listener:()=>void):(()=>void)=>{this.listeners.add(listener);return ()=>{this.listeners.delete(listener);};};
  private update(patch:Partial<View>):void { this.value={...this.value,...patch};this.listeners.forEach(fn=>fn()); }
  configure(owner:string,status:string,visible:boolean):void {
    if(this.disposed) return;
    if(owner!==this.owner) {
      this.owner=owner;this.epoch++;this.received=null;this.lastRead=-Infinity;
      this.pageCursor=null;this.focusedJobId=null;this.pendingRead=null;
      this.update({enabled:false,sessionEstablished:false,busy:false,reading:false,actionQueued:false,fresh:false,hostHealth:"unavailable",jobs:[],nextCursor:null,error:false,denied:false,pendingStop:null});
    }
    if(!visible || status!=="live") {this.intentEpoch++;this.update({actionQueued:false});}
    if(status!=="live") {this.authorityEpoch++;this.received=null;}
    this.visible=visible;
    const enabled=Boolean(owner) && status==="live";
    this.update({enabled,sessionEstablished:enabled || this.value.sessionEstablished});this.age();
  }
  age():void {
    const fresh=this.value.enabled && this.received!==null && this.now()>=this.received && this.now()-this.received<=3000;
    if(fresh!==this.value.fresh) this.update({fresh});
  }
  async tick():Promise<void> {
    this.age();
    if(this.disposed || !this.visible || !this.value.enabled || this.value.busy || this.value.actionQueued || this.now()-this.lastRead<1000) return;
    const request=this.pendingRead??(this.focusedJobId
      ? {schema:SCHEDULER_SCHEMA,type:"scheduler-inspect",jobId:this.focusedJobId} as const
      : {schema:SCHEDULER_SCHEMA,type:"scheduler-list",afterJobId:this.pageCursor,limit:32} as const);
    this.pendingRead=null;
    await this.command(request);
  }
  async command(request:SchedulerRequest):Promise<void> {
    this.age();
    if(this.disposed || !this.owner) return;
    const read=request.type==="scheduler-list" || request.type==="scheduler-inspect";
    const mutation=request.type==="scheduler-control" || request.type==="scheduler-reference-create";
    if(this.value.busy || this.value.actionQueued) {
      if(!mutation || !this.value.reading || this.value.actionQueued || !this.readFinished || !this.visible || !this.value.fresh || this.value.hostHealth!=="ready") return;
      const epoch=this.epoch, intentEpoch=this.intentEpoch;
      const finished=this.readFinished;
      this.update({actionQueued:true});
      // Continue the original user event once; a refresh timer never submits a
      // mutation. No command has been sent yet, so this is not a write retry.
      await finished;
      if(this.disposed || epoch!==this.epoch || intentEpoch!==this.intentEpoch) return;
      this.update({actionQueued:false});
      return this.command(request);
    }
    if(read && (!this.visible || !this.value.enabled)) return;
    if(read && this.now()-this.lastRead<1000) {this.pendingRead=request;return;}
    if(mutation && (!this.visible || !this.value.fresh || this.value.hostHealth!=="ready")) return;
    if(read) this.lastRead=this.now();
    const epoch=this.epoch;
    const authorityEpoch=this.authorityEpoch;
    let finishRead:(()=>void)|undefined;
    if(read) this.readFinished=new Promise<void>(resolve=>{finishRead=resolve;});
    this.update({busy:true,reading:read,error:false,denied:false});
    if(request.type==="scheduler-enable") this.update({sessionEstablished:false});
    try {
      let outgoing=request;
      if(request.type==="scheduler-control") {
        // Explicit user control, not a refresh-timer mutation or a retry.
        // Resolve the UI's first CAS command from a fresh authenticated inspect
        // before constructing the wire body; never rewrite a submitted command.
        const probe:SchedulerRequest={schema:SCHEDULER_SCHEMA,type:"scheduler-inspect",jobId:request.jobId};
        const observed=schedulerReply(await this.send(probe));
        if(this.disposed || epoch!==this.epoch || authorityEpoch!==this.authorityEpoch || !this.value.enabled) return;
        if(!observed || !matchesSchedulerReply(probe,observed) || observed.kind!=="observation" || observed.observation.hostHealth!=="ready") throw new Error("unavailable");
        const current=observed.observation.job;
        const allowed=request.command==="pause"?["scheduled","running"]:request.command==="resume"?["paused"]:["scheduled","running","paused","pause-requested"];
        if(!allowed.includes(current.state) || BigInt(current.revision)<BigInt(request.expectedRevision)) throw new Error("Scheduler command denied");
        outgoing={...request,expectedRevision:current.revision};
      }
      const reply=schedulerReply(await this.send(outgoing));
      if(this.disposed || epoch!==this.epoch) return;
      // A response from authority lost while reading cannot become fresh just
      // because a later snapshot reports live again under the same account.
      if(read && authorityEpoch!==this.authorityEpoch) return;
      if(!reply || !matchesSchedulerReply(outgoing,reply)) throw new Error("unavailable");
      if(reply.kind==="session") {
        this.update({enabled:reply.enabled,sessionEstablished:reply.enabled});
        if(reply.enabled) {
          // A new explicit session must rediscover current persisted states,
          // not remain focused on the last job from expired authority.
          this.focusedJobId=null;this.pageCursor=null;this.pendingRead=null;
          this.received=null;this.update({fresh:false,hostHealth:"unavailable"});
        }
        if(!reply.enabled) {this.received=null;this.update({fresh:false,hostHealth:"unavailable"});}
      } else if(reply.kind==="page") {
        if(outgoing.type==="scheduler-list") this.pageCursor=outgoing.afterJobId;
        this.focusedJobId=null;
        this.received=this.now();
        this.update({jobs:reply.jobs,hostHealth:reply.hostHealth,nextCursor:reply.nextCursor,pendingStop:null});
      } else if(reply.kind==="observation") {
        this.focusedJobId=reply.observation.job.jobId;
        this.received=this.now();
        this.update({jobs:[reply.observation],hostHealth:reply.observation.hostHealth,nextCursor:null,pendingStop:null});
      } else {
        // Receipt is historical, never an observation or progress update.
        this.focusedJobId=reply.receipt.jobId;this.pendingRead=null;
        this.received=null;
        this.update({fresh:false,pendingStop:request.type==="scheduler-control" && request.command!=="resume"?request.jobId:null});
      }
      this.age();
    } catch(error) {
      if(!this.disposed && epoch===this.epoch) {
        const denied=error instanceof Error && ["Scheduler command denied","Scheduler consent not granted","Scheduler busy"].some(code=>error.message.includes(code));
        this.received=null;this.update({enabled:denied && this.value.enabled,fresh:false,hostHealth:"unavailable",error:true,denied,pendingStop:null});
      }
    } finally {
      if(!this.disposed && epoch===this.epoch) {if(read)this.readFinished=null;this.update({busy:false,reading:false});}
      finishRead?.();
    }
  }
  dispose():void {this.disposed=true;this.epoch++;this.intentEpoch++;this.listeners.clear();}
}
