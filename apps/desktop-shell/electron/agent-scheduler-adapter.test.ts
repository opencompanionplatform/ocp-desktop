import {describe,expect,it} from "vitest";
import {sanitizeRuntimeBridgeCommand,sanitizeCommandResult,projectRuntimeSnapshotForView,type RuntimeSnapshot} from "./runtime-bridge";
const reply={schema:"ocp.agent-scheduler-reply/1",kind:"session",enabled:true};
const result={id:"main-generated",type:"agent.scheduler.dispatch",status:"succeeded",errorCode:"",schedulerReply:reply};
describe("Scheduler internal adapter",()=>{
  it("renderer cannot submit internal generation/account bindings",()=>{
    expect(sanitizeRuntimeBridgeCommand({type:"agent.scheduler.dispatch",request:{schema:"ocp.agent-scheduler-command/1",type:"scheduler-enable"},accountBinding:"a".repeat(64),sessionGeneration:1,requestId:"forged"})).toBeNull();
  });
  it("only v23 exact redacted results survive",()=>{
    expect(sanitizeCommandResult(result,23)?.schedulerReply).toEqual(reply);
    expect(sanitizeCommandResult(result,22)).toBeNull();
    expect(sanitizeCommandResult({...result,schedulerReply:{...reply,owner:"forged"}},23)).toBeNull();
    expect(sanitizeCommandResult({...result,generation:1},23)).toBeNull();
    expect(sanitizeCommandResult({...result,status:"failed"},23)).toBeNull();
  });
  it("ordinary snapshots never broadcast Scheduler results, even Character media views",()=>{
    const snapshot={commandResults:[sanitizeCommandResult(result,23)!],preview:{framePngBase64:"",clipThumbnailPngBase64:{}}} as RuntimeSnapshot;
    expect(projectRuntimeSnapshotForView(snapshot,true)?.commandResults).toEqual([]);
    expect(projectRuntimeSnapshotForView(snapshot,false)?.commandResults).toEqual([]);
    expect(snapshot.commandResults).toHaveLength(1);
  });
});
