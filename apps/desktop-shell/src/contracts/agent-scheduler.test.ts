import { describe, expect, it } from "vitest";
import { schedulerRequest, schedulerReply, matchesSchedulerReply } from "./agent-scheduler";
const schema = "ocp.agent-scheduler-command/1";
const replySchema = "ocp.agent-scheduler-reply/1";
const id = "0199f000-0000-7000-8000-000000000001";
const job = { jobId: id, taskId: "0199f000-0000-7000-8000-000000000002", dueAt: "2026-10-16T00:00:00Z", state: "running", revision: "18446744073709551615", completedSteps: 1, totalSteps: 120, resultAvailable: false };
describe("frozen Scheduler boundary", () => {
  it("normalizes UTC without rounding nanoseconds or accepting unpaired Unicode", () => {
    const request=schedulerRequest({schema,type:"scheduler-reference-create",dueAt:"2026-10-16T07:00:00.123456789+07:00",idempotencyKey:"fixed"});
    expect(request?.type==="scheduler-reference-create"?request.dueAt:null).toBe("2026-10-16T00:00:00.123456789Z");
    expect(schedulerRequest({schema,type:"scheduler-reference-create",dueAt:job.dueAt,idempotencyKey:"\uD800"})).toBeNull();
    expect(schedulerRequest({schema,type:"scheduler-reference-create",dueAt:"2026-10-16T24:00:00Z",idempotencyKey:"fixed"})).toBeNull();
  });
  it("accepts six exact commands, not authority fields", () => {
    for (const request of [{schema,type:"scheduler-enable"}, {schema,type:"scheduler-disable"}, {schema,type:"scheduler-reference-create",dueAt:job.dueAt,idempotencyKey:"new"}, {schema,type:"scheduler-control",jobId:id,command:"pause",expectedRevision:job.revision,idempotencyKey:"stop"}, {schema,type:"scheduler-inspect",jobId:id}, {schema,type:"scheduler-list",afterJobId:null,limit:32}]) {
      expect(schedulerRequest(request)).not.toBeNull();
      expect(schedulerRequest({...request, owner:"forged"})).toBeNull();
    }
  });
  it("denies numeric/rounded/noncanonical/out-of-range revisions", () => {
    for (const revision of [1, "01", "-1", "18446744073709551616", "", "١"]) expect(schedulerRequest({schema,type:"scheduler-control",jobId:id,command:"pause",expectedRevision:revision,idempotencyKey:"x"})).toBeNull();
  });
  it("requires cursor and bounds keys, byte length, dates and v7 IDs", () => {
    for (const request of [{schema,type:"scheduler-list",limit:1}, {schema,type:"scheduler-list",afterJobId:null,limit:33}, {schema,type:"scheduler-inspect",jobId:id.replace("7000","4000")}, {schema,type:"scheduler-reference-create",dueAt:"tomorrow",idempotencyKey:"x"}, {schema,type:"scheduler-reference-create",dueAt:job.dueAt,idempotencyKey:"ก".repeat(43)}, {schema,type:"scheduler-reference-create",dueAt:job.dueAt,idempotencyKey:"x\n"}]) expect(schedulerRequest(request)).toBeNull();
  });
  it("validates redacted progress and worker health separately", () => {
    const reply = {schema:replySchema,kind:"observation",observation:{observedAt:job.dueAt,hostHealth:"ready",workerActive:true,job}};
    expect(schedulerReply(reply)).not.toBeNull();
    expect(schedulerReply({...reply,observation:{...reply.observation,hostHealth:"faulted"}})).toBeNull();
    expect(schedulerReply({...reply,observation:{...reply.observation,job:{...job,bearer:"leak"}}})).toBeNull();
    expect(schedulerReply({...reply,observation:{...reply.observation,job:{...job,resultAvailable:true}}})).toBeNull();
  });
  it("rejects duplicate jobs, multiple workers and invalid cursors", () => {
    const entry={workerActive:true,job};
    expect(schedulerReply({schema:replySchema,kind:"page",observedAt:job.dueAt,hostHealth:"ready",jobs:[entry,entry],nextCursor:null})).toBeNull();
    expect(schedulerReply({schema:replySchema,kind:"page",observedAt:job.dueAt,hostHealth:"ready",jobs:[],nextCursor:id})).toBeNull();
  });
  it("matches reply kind, job identity and requested page limits", () => {
    const enable=schedulerRequest({schema,type:"scheduler-enable"})!;
    expect(matchesSchedulerReply(enable,schedulerReply({schema:replySchema,kind:"session",enabled:true})!)).toBe(true);
    expect(matchesSchedulerReply(enable,schedulerReply({schema:replySchema,kind:"session",enabled:false})!)).toBe(false);
    const inspect=schedulerRequest({schema,type:"scheduler-inspect",jobId:job.taskId})!;
    expect(matchesSchedulerReply(inspect,schedulerReply({schema:replySchema,kind:"observation",observation:{observedAt:job.dueAt,hostHealth:"ready",workerActive:true,job}})!)).toBe(false);
  });
});
