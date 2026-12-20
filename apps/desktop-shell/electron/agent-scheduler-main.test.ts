import { describe, expect, it } from "vitest";
import { SchedulerMainFence, schedulerDiagnosticLine } from "./agent-scheduler-main";
import { SCHEDULER_SCHEMA } from "../src/contracts/agent-scheduler";
const context={account:{signedIn:true,userId:"fixture",deviceId:"device"},generation:4};
describe("Scheduler main correlation/authority",()=>{
  it("diagnostics contain only allowlisted local stages, never arbitrary errors",()=>{
    expect(schedulerDiagnosticLine("enable", "confirmed")).toBe("[SchedulerQA] shell=enable stage=confirmed");
    expect(schedulerDiagnosticLine("disable", "reply-rejected")).toBe("[SchedulerQA] shell=disable stage=reply-rejected");
    expect(schedulerDiagnosticLine("read", "confirmed")).toBeNull();
    expect(schedulerDiagnosticLine("enable", "Bearer secret")).toBeNull();
    expect(schedulerDiagnosticLine("secret-account", "confirmed")).toBeNull();
  });
  it("is inert, single in-flight, and never trusts renderer correlation",()=>{
    const fence=new SchedulerMainFence();
    const ticket=fence.begin(context,0)!;
    expect(ticket.id).toMatch(/^[0-9a-f-]{36}$/);
    expect(fence.begin(context,1)).toBeNull();
    fence.finish(ticket);
    expect(fence.begin(context,2)).not.toBeNull();
  });
  it("rejects same-account token generation switch, logout, and stale response",()=>{
    const fence=new SchedulerMainFence(); const ticket=fence.begin(context,0)!;
    expect(fence.arm(ticket,context,0)).toBe(true);
    expect(fence.current(ticket,context,100)).toBe(true);
    expect(fence.current(ticket,{...context,generation:5},100)).toBe(false);
    expect(fence.current(ticket,{...context,account:{...context.account,signedIn:false}},100)).toBe(false);
    expect(fence.current(ticket,context,18001)).toBe(false);
    fence.invalidate(); expect(fence.current(ticket,context,100)).toBe(false);
  });
  it("accepts only matching replies and consumes its ticket once",()=>{
    const fence=new SchedulerMainFence(); const ticket=fence.begin(context,0)!;
    expect(fence.arm(ticket,context,0)).toBe(true);
    const req={schema:SCHEDULER_SCHEMA,type:"scheduler-enable"} as const;
    const reply={schema:"ocp.agent-scheduler-reply/1",kind:"session",enabled:true};
    expect(fence.accept(ticket,context,100,req,{...reply,bearer:"forged"})).toBeNull();
    expect(fence.accept(ticket,context,100,req,reply)).not.toBeNull();
    expect(fence.accept(ticket,context,101,req,reply)).toBeNull();
  });
});
