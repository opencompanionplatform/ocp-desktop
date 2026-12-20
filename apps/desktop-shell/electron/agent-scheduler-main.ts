import { randomUUID } from "node:crypto";
import { matchesSchedulerReply, schedulerReply, type SchedulerRequest, type SchedulerReply } from "../src/contracts/agent-scheduler";
import type { AgentConsentAccount } from "./agent-consent-session";
export type SchedulerContext = Readonly<{account:AgentConsentAccount;generation:number}>;

/** Fixed local QA labels only; never interpolate errors, requests or identity. */
export function schedulerDiagnosticLine(operation:string,stage:string):string|null {
  if(!["enable","disable"].includes(operation) || ![
    "received","context-rejected","busy","confirming","confirmed","consent-rejected",
    "fence-rejected","dispatching","dispatched","reply-rejected","reply-accepted","wait-ended","exception",
  ].includes(stage)) return null;
  return `[SchedulerQA] shell=${operation} stage=${stage}`;
}
type Ticket = {readonly id:string;readonly binding:string;sent:number|null};
function binding(context:SchedulerContext|null):string|null {
  return context?.account.signedIn && context.account.userId && context.account.deviceId
    && Number.isSafeInteger(context.generation) && context.generation>0
    ? JSON.stringify([context.account.userId,context.account.deviceId,context.generation]) : null;
}
/** Main-generated correlation, one outstanding request, no persisted grant. */
export class SchedulerMainFence {
  private active:Ticket|null=null;
  begin(context:SchedulerContext|null,_now:number):Ticket|null {
    const owner=binding(context);
    if (this.active || !owner) return null;
    this.active={id:randomUUID(),binding:owner,sent:null};
    return this.active;
  }
  current(ticket:Ticket,context:SchedulerContext|null,now:number):boolean {
    return this.active===ticket && binding(context)===ticket.binding && (ticket.sent===null || (now>=ticket.sent && now-ticket.sent<=18000));
  }
  arm(ticket:Ticket,context:SchedulerContext|null,now:number):boolean {
    if (!this.current(ticket,context,now) || ticket.sent!==null) return false;
    ticket.sent=now;
    return true;
  }
  accept(ticket:Ticket,context:SchedulerContext|null,now:number,request:SchedulerRequest,candidate:unknown):SchedulerReply|null {
    if (ticket.sent===null || !this.current(ticket,context,now)) return null;
    const reply=schedulerReply(candidate);
    if (!reply || !matchesSchedulerReply(request,reply)) return null;
    this.finish(ticket);
    return reply;
  }
  finish(ticket:Ticket):void { if(this.active===ticket) this.active=null; }
  invalidate():void { this.active=null; }
}
