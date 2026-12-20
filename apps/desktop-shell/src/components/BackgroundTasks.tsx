import {useEffect,useState,useSyncExternalStore,type ReactElement} from "react";
import type {RuntimeSnapshot} from "../../electron/runtime-bridge";
import type {LocaleName} from "../contracts/appearance";
import {SCHEDULER_SCHEMA,type SchedulerRequest} from "../contracts/agent-scheduler";
import {SchedulerMonitor} from "../contracts/scheduler-monitor";
import "../background-tasks.css";

export function BackgroundTasks({runtime,locale}:Readonly<{runtime:RuntimeSnapshot|null;locale:LocaleName}>):ReactElement {
  const th=locale==="th";
  const text=(en:string,thai:string):string=>th?thai:en;
  const [monitor]=useState(()=>new SchedulerMonitor(request=>{
    const send=window.ocpShell.sendSchedulerCommand;
    return send?send(request):Promise.reject(new Error("unavailable"));
  },()=>performance.now()));
  const view=useSyncExternalStore(monitor.subscribe,monitor.snapshot,monitor.snapshot);
  const [due,setDue]=useState("");
  const [delegationTask,setDelegationTask]=useState("");
  const [delegationChild,setDelegationChild]=useState("");
  const [delegationMessage,setDelegationMessage]=useState("");
  const account=runtime?.account;
  const context=runtime?.schedulerContext;
  const owner=account?.signedIn && context && context.generation>0 ? JSON.stringify([account.userId,account.deviceId,context.generation]) : "";
  const status=context?.status??"disabled";
  useEffect(()=>{
    const visible=():void=>{monitor.configure(owner,status,document.visibilityState==="visible");void monitor.tick();};
    visible();
    document.addEventListener("visibilitychange",visible);
    const timer=window.setInterval(()=>{void monitor.tick();},1000);
    return ()=>{window.clearInterval(timer);document.removeEventListener("visibilitychange",visible);monitor.configure(owner,status,false);};
  },[monitor,owner,status]);
  // Unsubscribe/hide on cleanup, never cancel a Kernel job. Do not dispose the
  // controller here: React StrictMode replays effect cleanup/setup on mount.
  const command=(request:SchedulerRequest):void=>{void monitor.command(request);};
  const canWrite=view.enabled && view.fresh && view.hostHealth==="ready" && (!view.busy || view.reading) && !view.actionQueued;
  const busyText=view.actionQueued?text("Click received; waiting for the current read before native confirmation…","รับคลิกแล้ว กำลังรอการอ่านข้อมูลจบก่อนเปิดหน้าต่างยืนยัน…"):view.reading?text("Refreshing status; fresh ready controls remain available.","กำลังอ่านสถานะ ยังใช้ปุ่มได้เมื่อข้อมูลล่าสุดพร้อม"):text("Waiting for native confirmation / authoritative reply…","กำลังรอยืนยันบนหน้าต่าง Native / ผลจาก Kernel…");
  const currentText=text(`Host: ${view.hostHealth} · current observation`,`Host: ${view.hostHealth} · ข้อมูลล่าสุด`);
  const sessionText=!owner?text("Sign in to a preview-enabled Runtime first.","เข้าสู่ระบบใน Runtime รุ่นทดสอบก่อน")
    :view.busy?(view.reading && view.fresh && !view.actionQueued?`${currentText} · ${busyText}`:busyText)
    :view.denied?text("Command denied; no automatic retry. Wait for fresh state, then explicitly retry if appropriate.","คำสั่งถูกปฏิเสธ ไม่ลองซ้ำอัตโนมัติ รอข้อมูลใหม่แล้วกดเองอีกครั้งหากยังต้องการ")
    :!view.enabled && view.sessionEstablished?text("Session was enabled, but is no longer available. The cause is not confirmed here; the preview is limited to 180 seconds. Enable a new session to read current job states. No automatic Resume.","เปิด session สำเร็จแล้ว แต่ขณะนี้ใช้ไม่ได้ หน้านี้ยังยืนยันสาเหตุไม่ได้ รุ่นทดสอบจำกัดเวลา 180 วินาที เปิด session ใหม่เพื่ออ่านสถานะงานปัจจุบัน ระบบไม่ทำต่องานเอง")
    :view.error?text("Could not confirm the session or command. No automatic retry; no completion is claimed. Check diagnostics before trying again.","ยืนยัน session หรือคำสั่งไม่สำเร็จ ไม่ลองซ้ำอัตโนมัติ และไม่ถือว่างานเสร็จ ต้องตรวจข้อมูลวินิจฉัยก่อนลองใหม่")
    :!view.enabled?text("Session disabled / expired. Stored jobs are not live authority.","Session ปิดหรือหมดอายุ งานที่บันทึกไว้ไม่ใช่สิทธิ์ทำงานต่อ")
    :!view.fresh?text("Stale / waiting for a fresh observation. Controls are disabled.","ข้อมูลเก่าหรือกำลังรอข้อมูลใหม่ ปิดปุ่มควบคุมไว้ก่อน"):currentText;
  const create=(dueAt:string):void=>command({schema:SCHEDULER_SCHEMA,type:"scheduler-reference-create",dueAt,idempotencyKey:crypto.randomUUID()});
  const date=due?new Date(due):null;
  const validDate=date!==null && Number.isFinite(date.getTime());
  const states:Record<string,string>=th?{"scheduled":"รอเวลา","running":"บันทึกว่ากำลังทำงาน","pause-requested":"กำลังรอจุดพักที่ปลอดภัย","cancel-requested":"กำลังรอจุดยกเลิกที่ปลอดภัย","paused":"พักแล้ว — ต้อง Resume เอง","completed":"เสร็จแล้ว","cancelled":"ยกเลิกแล้ว","quarantined":"แยกกัก — ไม่รันต่ออัตโนมัติ"}:{};
  const validUuid=(s:string):boolean=>/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(s);
  const canDelegate=Boolean(account?.signedIn && validUuid(delegationTask) && validUuid(delegationChild));
  const delegationResult=runtime?.commandResults?.filter(r=>r.type==="agent.delegation.preview").at(-1);
  const agentActionResult=runtime?.commandResults?.filter(r=>r.type==="agent.delegation.preview" || r.type==="account.agent-disable").at(-1);
  const delegationPending=delegationResult?.status==="accepted";
  const createdTaskId=delegationResult?.status==="succeeded"?delegationResult.taskId:undefined;
  useEffect(()=>{
    if(!createdTaskId || !validUuid(createdTaskId))return;
    setDelegationTask(createdTaskId);
    setDelegationChild(crypto.randomUUID());
    setDelegationMessage(text("QA Task created. You can now Delegate Inspect.","สร้าง QA Task แล้ว สามารถกด Delegate Inspect ได้"));
  },[createdTaskId]);
  const delegate=(operation:"create"|"inspect"|"get"|"cancel"):void=>{
    if(delegationPending || (operation!=="create" && !canDelegate))return;
    setDelegationMessage(text("Submitted to verified Runtime; waiting for Kernel receipt.","ส่งคำขอไปยัง Runtime แล้ว รอผลยืนยันจาก Kernel"));
    void window.ocpShell.sendRuntimeCommand({type:"agent.delegation.preview",operation,taskId:operation==="create"?"00000000-0000-0000-0000-000000000000":delegationTask,childId:operation==="create"?"00000000-0000-0000-0000-000000000000":delegationChild}).catch(()=>setDelegationMessage(text("Delegation request not accepted.","ไม่สามารถส่งคำขอ Delegation ได้")));
  };
  return <section className="control-page scheduler-page">
    <article className="control-card"><h2>{text("Sprint 7 · Verified Delegation (QA)","Sprint 7 · Delegation ตรวจสิทธิ์ (QA)")}</h2>
      <p>{text("Only tasks owned by the verified Cloud session are accessible. Enter an existing Task ID and Child ID.","เข้าถึงได้เฉพาะงานของบัญชีที่ยืนยันแล้ว ระบุ Task ID และ Child ID ที่มีอยู่")}</p>
      <label>Task ID <input value={delegationTask} onChange={e=>setDelegationTask(e.target.value.trim())} placeholder="UUID" autoComplete="off" /></label>
      <label>Child ID <input value={delegationChild} onChange={e=>setDelegationChild(e.target.value.trim())} placeholder="UUID" autoComplete="off" /></label>
      <div className="scheduler-actions"><button className="button secondary" disabled={!account?.signedIn} onClick={()=>{void window.ocpShell.sendRuntimeCommand({type:"account.agent-enable"}).catch(()=>setDelegationMessage(text("Agent consent request failed.","ไม่สามารถส่งคำขอเปิด Agent Consent")));}}>{text("Enable Agent Consent","เปิดสิทธิ์ Agent")}</button><button className="button primary" disabled={!account?.signedIn || delegationPending} onClick={()=>delegate("create")}>{text("Create QA Task","สร้างงานทดสอบ")}</button><button className="button secondary" disabled={!canDelegate || delegationPending} onClick={()=>delegate("inspect")}>{text("Delegate Inspect","มอบหมายตรวจสอบ")}</button>
      <button className="button secondary" disabled={!canDelegate || delegationPending} onClick={()=>delegate("get")}>{text("Check Result","ตรวจผล")}</button>
      <button className="button secondary" disabled={!canDelegate || delegationPending} onClick={()=>delegate("cancel")}>{text("Cancel Delegation","ยกเลิกงาน")}</button>
      <button className="button secondary" disabled={!account?.signedIn} onClick={()=>{setDelegationMessage(text("Revocation requested; awaiting Runtime confirmation.","ส่งคำขอเพิกถอนแล้ว รอ Runtime ยืนยัน"));void window.ocpShell.sendRuntimeCommand({type:"account.agent-disable"}).catch(()=>setDelegationMessage(text("Revocation request failed.","ไม่สามารถส่งคำขอเพิกถอนได้")));}}>{text("Revoke Agent Session","เพิกถอน Agent Session")}</button></div>
      <div role="status">{agentActionResult?`${agentActionResult.type}: ${agentActionResult.status}${agentActionResult.errorCode?` · ${agentActionResult.errorCode}`:""}`:delegationMessage}</div>
      <p>{text("Revoke disables the Agent session, not the Sprint 4 scheduler. A new consent is required to delegate again.","Revoke จะเพิกถอนสิทธิ์ Agent ไม่ใช่ Scheduler ของ Sprint 4 และต้องอนุญาต Agent ใหม่ก่อนมอบหมายงานอีกครั้ง")}</p>
      <p>{text("If Create fails with agent-session-unavailable, enable Agent Consent in Account before retrying. Sprint 4 Enable session is a separate scheduler control.","หาก Create แจ้ง agent-session-unavailable ให้เปิด Agent Consent ที่ Account ก่อนทดลองใหม่ ปุ่ม Enable session ของ Sprint 4 เป็นคนละส่วน")}</p>
    </article>
    <header className="control-page-heading"><div><span>{text("SPRINT 4 · LOCAL REFERENCE PREVIEW","SPRINT 4 · ทดสอบงานในเครื่อง")}</span><h1>{text("Background Tasks","งานเบื้องหลัง")}</h1><p>{text("Durable progress. Explicit control. No unattended authority.","บันทึกความคืบหน้า ควบคุมเอง ไม่ให้สิทธิ์ทำงานต่อโดยอัตโนมัติ")}</p></div></header>
    <article className="control-card scheduler-session"><h2>{text("Finite session","Session อายุจำกัด")}</h2><p>{text("At most 180 seconds including verification. No automatic reconnect. Expiry or restart requires a new session and manual Resume.","ไม่เกิน 180 วินาทีรวมยืนยันตัวตน ไม่เชื่อมต่อใหม่เอง เมื่อหมดอายุหรือเปิดแอปใหม่ ต้องเปิด session และกด Resume เอง")}</p><p>{text("No model, Skill, MCP, email or automatic Chat message. Reference work only.","ไม่เรียก Model, Skill, MCP ไม่ส่งอีเมลหรือข้อความ Chat อัตโนมัติ ทำเฉพาะงานอ้างอิงทดสอบ")}</p>
      <div className="scheduler-actions"><button type="button" className="button primary" disabled={!owner || view.enabled || view.busy || status==="pending"} onClick={()=>command({schema:SCHEDULER_SCHEMA,type:"scheduler-enable"})}>{text("Enable session","เปิด session")}</button><button type="button" className="button secondary" disabled={!view.enabled || view.busy} onClick={()=>command({schema:SCHEDULER_SCHEMA,type:"scheduler-disable"})}>{text("Disable and safely stop","ปิดและหยุดอย่างปลอดภัย")}</button><button type="button" className="button secondary" disabled={!view.enabled || view.busy} onClick={()=>command({schema:SCHEDULER_SCHEMA,type:"scheduler-list",afterJobId:null,limit:32})}>{text("Refresh","รีเฟรช")}</button></div>
      <div role="status" className="scheduler-status">{sessionText}</div>
    </article>
    {view.jobs.length>0 && !view.fresh?<aside role="status" className="scheduler-status">{text("Enable session, wait for fresh job states, then Resume the same paused job. Run now creates a different job.","เปิด session รอให้สถานะงานอัปเดต แล้วกดทำต่อที่งานเดิมเมื่อขึ้นพักแล้ว ปุ่มรันทันทีจะสร้างงานใหม่ ไม่ใช่ทำงานเดิมต่อ")}</aside>:null}
    <article className="control-card"><h2>{text("Deterministic reference job · 120 steps","งานทดสอบ deterministic · 120 ขั้น")}</h2><p>{text("Nominally about 30 seconds. Progress is committed checkpoints, not a completion promise.","ประมาณ 30 วินาที ความคืบหน้ามาจาก checkpoint ที่บันทึกแล้ว ไม่รับประกันเวลาเสร็จ")}</p><div className="scheduler-actions"><button type="button" className="button primary" disabled={!canWrite} onClick={()=>create(new Date().toISOString())}>{text("Run now","รันทันที")}</button><label>{text("One-shot due time (local time)","กำหนดเวลาครั้งเดียว (เวลาท้องถิ่น)")}<input type="datetime-local" value={due} disabled={!canWrite} onChange={event=>setDue(event.target.value)}/></label><button type="button" className="button secondary" disabled={!canWrite || !validDate} onClick={()=>{if(validDate) create(date!.toISOString());}}>{text("Schedule once","ตั้งเวลาครั้งเดียว")}</button></div><small>{text("Future due times can outlive the 180-second session. No catch-up: enable again and manually Resume. Native confirmation is required for Create and Resume.","เวลาที่ตั้งอาจเกินอายุ session 180 วินาที ระบบไม่รันชดเชยเอง ต้องเปิดใหม่และ Resume ยืนยันผ่าน Native ทุกครั้งที่ Create หรือ Resume")}</small></article>
    <div className="scheduler-jobs" aria-label={text("Persisted jobs","งานที่บันทึกไว้")}>
      {view.jobs.length===0?<p>{text("No jobs in this page. Enable the session and refresh to discover persisted work.","หน้านี้ยังไม่มีงาน เปิด session และรีเฟรชเพื่อตรวจงานที่บันทึกไว้")}</p>:view.jobs.map(entry=>{
        const job=entry.job;const terminal=["completed","cancelled","quarantined"].includes(job.state);
        const control=(action:"pause"|"resume"|"cancel"):void=>command({schema:SCHEDULER_SCHEMA,type:"scheduler-control",jobId:job.jobId,command:action,expectedRevision:job.revision,idempotencyKey:crypto.randomUUID()});
        return <article className="control-card scheduler-job" key={job.jobId}><div><h3>{text("Reference job","งานอ้างอิง")}</h3><code>{job.jobId}</code></div><p>{states[job.state]??job.state} {!view.fresh?text("· stale historical record","· ข้อมูลเก่าที่บันทึกไว้"):entry.workerActive?text("· worker active (sampled)","· พบ worker ทำงาน ณ เวลาตรวจ"):text("· no active worker sampled","· ไม่พบ worker ทำงาน ณ เวลาตรวจ")}</p><progress aria-label={text("Committed steps","ขั้นที่บันทึกแล้ว")} value={job.completedSteps} max={job.totalSteps}/><span>{job.completedSteps} / {job.totalSteps} · {text("revision","revision")} {job.revision}</span><p>{text("Due","ถึงเวลา")}: {new Date(job.dueAt).toLocaleString(th?"th-TH":"en-GB")}</p>{job.resultAvailable?<p>{text("Reference result available — metadata only; nothing sent to Chat.","มีผลลัพธ์อ้างอิงแล้ว — แสดงเฉพาะ metadata ไม่ส่งเข้า Chat")}</p>:null}{view.pendingStop===job.jobId?<p role="status">{text("Stop requested; waiting for an authoritative safe-point observation.","ส่งคำขอหยุดแล้ว กำลังรอยืนยันจุดหยุดที่ปลอดภัยจาก Kernel")}</p>:null}<div className="scheduler-actions"><button type="button" className="button secondary" disabled={!canWrite || !["scheduled","running"].includes(job.state)} onClick={()=>control("pause")}>{text("Pause","พัก")}</button><button type="button" className="button secondary" disabled={!canWrite || job.state!=="paused"} onClick={()=>control("resume")}>{text("Resume","ทำต่อ")}</button><button type="button" className="button secondary" disabled={!canWrite || terminal || ["cancel-requested","pause-requested"].includes(job.state)} onClick={()=>control("cancel")}>{text("Cancel job","ยกเลิกงาน")}</button></div></article>;
      })}
    </div>{view.nextCursor?<button type="button" className="button secondary" disabled={!view.enabled || view.busy} onClick={()=>command({schema:SCHEDULER_SCHEMA,type:"scheduler-list",afterJobId:view.nextCursor,limit:32})}>{text("Next page","หน้าถัดไป")}</button>:null}
  </section>;
}
