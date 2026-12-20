import {renderToStaticMarkup} from "react-dom/server";
import {readFileSync} from "node:fs";
import type * as React from "react";
import {afterEach,describe,expect,it,vi} from "vitest";
import type {SchedulerMonitor} from "../contracts/scheduler-monitor";
import type {RuntimeSnapshot} from "../../electron/runtime-bridge";
import {BackgroundTasks} from "./BackgroundTasks";
const state=vi.hoisted(()=>({view:null as ReturnType<SchedulerMonitor["snapshot"]>|null}));
vi.mock("react",async importOriginal=>{
  const actual=await importOriginal<typeof React>();
  return {...actual,useSyncExternalStore:(...args:Parameters<typeof actual.useSyncExternalStore>)=>state.view??actual.useSyncExternalStore(...args)};
});
describe("Background Tasks",()=>{
  const runtime={account:{signedIn:true,userId:"test-owner",deviceId:"test-device"},schedulerContext:{generation:1,status:"unavailable"}} as RuntimeSnapshot;
  it.each([false,true])("distinguishes initial failure from a previously established session (%s)",(established)=>{
    state.view={enabled:false,sessionEstablished:established,busy:false,reading:false,actionQueued:false,fresh:false,hostHealth:"unavailable",jobs:[],nextCursor:null,error:true,denied:false,pendingStop:null};
    const html=renderToStaticMarkup(<BackgroundTasks runtime={runtime} locale="en"/>);
    expect(html).toContain(established?"Session was enabled, but is no longer available":"Could not confirm the session or command");
    expect(html).not.toContain("Session expired successfully");
    expect(html).toMatch(/<button[^>]*disabled[^>]*>Run now<\/button>/);
  });
  it("keeps ready visible during fresh read-only refresh",()=>{
    state.view={enabled:true,sessionEstablished:true,busy:true,reading:true,actionQueued:false,fresh:true,hostHealth:"ready",jobs:[],nextCursor:null,error:false,denied:false,pendingStop:null};
    const html=renderToStaticMarkup(<BackgroundTasks runtime={runtime} locale="en"/>);
    expect(html).toContain("Host: ready");
    expect(html).toContain("Refreshing status");
  });
  it("keeps page sections at intrinsic height instead of overlapping expired-session status",()=>{
    const css=readFileSync(new URL("../background-tasks.css",import.meta.url),"utf8");
    expect(css).toMatch(/\.scheduler-page\s*>\s*\*\s*\{[^}]*flex-shrink\s*:\s*0/);
  });
  it("shows stale-job recovery instructions without enabling Pause or Resume",()=>{
    state.view={enabled:false,sessionEstablished:false,busy:false,reading:false,actionQueued:false,fresh:false,hostHealth:"unavailable",nextCursor:null,error:false,denied:false,pendingStop:null,jobs:[{workerActive:false,job:{jobId:"0199f000-0000-7000-8000-000000000001",taskId:"0199f000-0000-7000-8000-000000000002",dueAt:"2026-10-16T00:00:00Z",state:"running",revision:"97",completedSteps:96,totalSteps:120,resultAvailable:false}}]};
    const html=renderToStaticMarkup(<BackgroundTasks runtime={null} locale="en"/>);
    expect(html).toContain("Enable session, wait for fresh job states, then Resume the same paused job. Run now creates a different job.");
    expect(html).toMatch(/<button[^>]*disabled[^>]*>Pause<\/button>/);
    expect(html).toMatch(/<button[^>]*disabled[^>]*>Resume<\/button>/);
  });
  afterEach(()=>{state.view=null;});
  it.each([false,true])("Run now stays usable during read-only refresh, queued=%s",(queued)=>{
    state.view={enabled:true,sessionEstablished:true,busy:true,reading:true,actionQueued:queued,fresh:true,hostHealth:"ready",jobs:[],nextCursor:null,error:false,denied:false,pendingStop:null};
    const html=renderToStaticMarkup(<BackgroundTasks runtime={null} locale="en"/>);
    const button=html.match(/<button[^>]*>Run now<\/button>/)?.[0];
    expect(button).toBeTruthy();expect(button?.includes("disabled")).toBe(queued);
  });
  it("renders honest finite no-effect preview, never activates at construction",()=>{
    const html=renderToStaticMarkup(<BackgroundTasks runtime={null} locale="en"/>);
    expect(html).toContain("Background Tasks"); expect(html).toContain("180 seconds");
    expect(html).toContain("120"); expect(html).toContain("No model"); expect(html).toContain("disabled");
    expect(html).not.toContain("worker active");
  });
  it("has Thai controls and clearly asks sign-in when unavailable",()=>{
    const html=renderToStaticMarkup(<BackgroundTasks runtime={null} locale="th"/>);
    expect(html).toContain("งานเบื้องหลัง"); expect(html).toContain("เข้าสู่ระบบ");
  });
});
