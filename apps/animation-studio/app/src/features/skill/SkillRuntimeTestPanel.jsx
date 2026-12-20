import { useMemo, useRef, useState } from "react";
import {
  cancelDesktopSkillRuntimeTest,
  invokeDesktopSkillRuntimeTest,
  respondDesktopSkillRuntimeConsent,
  startDesktopSkillRuntimeTest,
} from "../../desktop-bridge.js";
import { buildSkillRuntimeTestInput, runSkillStaticPreflight } from "./skill-preflight-model.js";

function transcriptEntry(kind, message, detail = null) {
  return { id: `${Date.now()}-${Math.random().toString(16).slice(2)}`, kind, message, detail };
}

function summarizeResult(result) {
  if (!result) return "Desktop Runtime test bridge is unavailable.";
  switch (result.status) {
    case "ready": return `Production Skill Runtime ready · ${result.tools?.length || 0} reviewed tool(s).`;
    case "consent-required": return `Consent required · ${result.prompt.risk} · ${result.prompt.request}`;
    case "completed": return "Production Skill Runtime completed the reviewed invocation.";
    case "cancelled": return "Runtime test cancelled; isolated test process was stopped.";
    case "timed-out": return "Runtime test timed out; isolated test process was terminated.";
    case "runtime-unavailable": return result.reason || "Production Skill Runtime test host is unavailable.";
    default: return result.error || "Runtime test failed.";
  }
}

export default function SkillRuntimeTestPanel({ project, disabled = false, onStatus }) {
  const preflight = useMemo(() => runSkillStaticPreflight(project), [project]);
  const [argumentsText, setArgumentsText] = useState("{}");
  const [transcript, setTranscript] = useState([]);
  const [sessionId, setSessionId] = useState("");
  const [prompt, setPrompt] = useState(null);
  const [running, setRunning] = useState(false);
  const [lastResult, setLastResult] = useState(null);
  const generationRef = useRef(0);

  function append(kind, message, detail = null) {
    setTranscript((current) => [...current.slice(-31), transcriptEntry(kind, message, detail)]);
  }

  function applyResult(result, generation) {
    if (generation !== generationRef.current) return;
    setLastResult(result);
    append(result?.status || "failed", summarizeResult(result), result?.result ?? result?.prompt ?? null);
    if (!result) {
      setSessionId("");
      setPrompt(null);
      setRunning(false);
      return;
    }
    if (result.status === "consent-required") {
      setSessionId(result.sessionId);
      setPrompt(result.prompt);
      setRunning(false);
      return;
    }
    if (result.status === "ready") {
      setSessionId(result.sessionId);
      return;
    }
    setSessionId("");
    setPrompt(null);
    setRunning(false);
  }

  async function testInOcp() {
    const generation = generationRef.current + 1;
    generationRef.current = generation;
    setRunning(true);
    setPrompt(null);
    setLastResult(null);
    setTranscript([]);
    try {
      const draft = buildSkillRuntimeTestInput(project, argumentsText);
      append("preflight", "Static preflight passed. Building an isolated unsigned Runtime test draft.");
      const ready = await startDesktopSkillRuntimeTest(draft.start);
      if (generation !== generationRef.current) return;
      applyResult(ready, generation);
      if (!ready || ready.status !== "ready") return;
      if (!draft.invocation) {
        append("completed", "Instruction-only Skill passed production Runtime metadata discovery; no executable tool was invoked.");
        await cancelDesktopSkillRuntimeTest(ready.sessionId).catch(() => null);
        if (generation === generationRef.current) {
          setSessionId("");
          setRunning(false);
        }
        return;
      }
      setRunning(true);
      append("invoke", `Invoking reviewed tool ${draft.invocation.toolName} through the production Capability Broker.`);
      const result = await invokeDesktopSkillRuntimeTest({ sessionId: ready.sessionId, ...draft.invocation });
      applyResult(result, generation);
      onStatus?.(summarizeResult(result));
    } catch (error) {
      if (generation !== generationRef.current) return;
      const message = error instanceof Error ? error.message : "Unable to run Skill Runtime test";
      append("failed", message);
      setLastResult({ status: "failed", error: message });
      setSessionId("");
      setPrompt(null);
      setRunning(false);
    }
  }

  async function respond(choice) {
    if (!sessionId || !prompt) return;
    const generation = generationRef.current;
    setRunning(true);
    append("consent", `${choice === "deny" ? "Denied" : "Granted"} consent for ${prompt.request}.`);
    try {
      const result = await respondDesktopSkillRuntimeConsent({ sessionId, promptId: prompt.id, choice });
      applyResult(result, generation);
      onStatus?.(summarizeResult(result));
    } catch (error) {
      if (generation !== generationRef.current) return;
      const message = error instanceof Error ? error.message : "Consent response failed";
      append("failed", message);
      setRunning(false);
    }
  }

  async function cancel() {
    if (!sessionId) return;
    generationRef.current += 1;
    const cancelledSession = sessionId;
    setRunning(false);
    setPrompt(null);
    setSessionId("");
    try {
      const result = await cancelDesktopSkillRuntimeTest(cancelledSession);
      append("cancelled", summarizeResult(result));
      setLastResult(result);
    } catch (error) {
      append("failed", error instanceof Error ? error.message : "Unable to cancel Runtime test");
    }
  }

  const errors = preflight.checks.filter((item) => item.status === "error").length;
  const warnings = preflight.checks.filter((item) => item.status === "warning").length;
  const descriptor = project.skill.toolDescriptor;

  return <div className="skill-runtime-test">
    <div className="skill-preflight-summary">
      <div><span>Static preflight</span><strong className={preflight.valid ? "is-pass" : "is-error"}>{preflight.valid ? "PASS" : "BLOCKED"}</strong></div>
      <div><span>Errors</span><strong>{errors}</strong></div>
      <div><span>Warnings</span><strong>{warnings}</strong></div>
      <div><span>Runtime path</span><strong>Desktop → SkillRuntime</strong></div>
    </div>

    <div className="skill-preflight-list">
      {preflight.checks.map((item) => <div key={item.id} className={`is-${item.status}`}>
        <b>{item.status}</b><span><strong>{item.label}</strong><small>{item.message}</small></span>
      </div>)}
    </div>

    {descriptor && <label className="skill-runtime-arguments">
      <span>Test arguments JSON</span>
      <textarea data-testid="skill-test-arguments" value={argumentsText} onChange={(event) => setArgumentsText(event.target.value)} rows={7} spellCheck="false" disabled={disabled || running || Boolean(prompt)} />
      <small>Arguments are test data only. They never grant capability authority.</small>
    </label>}

    <div className="skill-runtime-test-actions">
      <button type="button" data-testid="skill-test-run" onClick={() => void testInOcp()} disabled={disabled || running || Boolean(prompt) || !preflight.valid}>Test in OCP</button>
      {sessionId && <button type="button" className="is-cancel" onClick={() => void cancel()}>Cancel test</button>}
      <span>{running ? "Production Runtime test running…" : lastResult ? summarizeResult(lastResult) : "Heavy backends stay off until Test in OCP is pressed."}</span>
    </div>

    {prompt && <div className="skill-runtime-consent">
      <div><b>Runtime consent required</b><span className={`skill-risk-badge is-${prompt.risk}`}>{prompt.risk}</span></div>
      <code>{prompt.request}</code>
      <small>{prompt.requirement === "every-action" ? "This capability requires Allow once for every action." : "You may allow once, allow for this test session, or deny."}</small>
      <div>
        <button type="button" onClick={() => void respond("allow-once")} disabled={running}>Allow once</button>
        {prompt.requirement === "user-choice" && <button type="button" onClick={() => void respond("allow-session")} disabled={running}>Allow session</button>}
        <button type="button" className="is-deny" onClick={() => void respond("deny")} disabled={running}>Deny</button>
      </div>
    </div>}

    <div className="skill-runtime-transcript" data-testid="skill-test-transcript">
      <div className="skill-runtime-transcript-heading"><strong>Test transcript</strong><span>{transcript.length} events</span></div>
      {transcript.length
        ? transcript.map((entry) => <div key={entry.id} className={`is-${entry.kind}`}><b>{entry.kind}</b><span>{entry.message}</span>{entry.detail != null && <pre>{JSON.stringify(entry.detail, null, 2)}</pre>}</div>)
        : <p className="studio-note">No Runtime test events yet. Static validation above starts no WASM, MCP, browser or privileged worker.</p>}
    </div>
  </div>;
}
