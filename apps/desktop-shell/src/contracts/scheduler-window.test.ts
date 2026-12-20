import {readFileSync} from "node:fs";
import {describe,expect,it} from "vitest";

describe("approved Scheduler window packaging",()=>{
  it("keeps current QA metadata, UI and native confirmation at 180 seconds",()=>{
    const main=readFileSync(new URL("../../electron/main.ts",import.meta.url),"utf8");
    const ui=readFileSync(new URL("../components/BackgroundTasks.tsx",import.meta.url),"utf8");
    const pack=readFileSync(new URL("../../qa/package-scheduler.cjs",import.meta.url),"utf8");
    const builder=readFileSync(new URL("../../../../release/Build-OcpSprint4Qa1.ps1",import.meta.url),"utf8");
    expect(main).toContain("at most 180 seconds including verification");
    expect(ui).toContain("At most 180 seconds including verification");
    expect(pack).toContain("includes('180 seconds')");
    expect(builder).toContain("nativeSessionSeconds=180");
    expect(builder).toContain("schedulerNativeSessionSeconds -NotePropertyValue 180");
    expect(builder).toContain("packages/ipc/src/agent_scheduler_wire.rs");
  });
});
