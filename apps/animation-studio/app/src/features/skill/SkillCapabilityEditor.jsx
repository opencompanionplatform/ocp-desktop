import { useMemo, useState } from "react";
import {
  CAPABILITY_LIMITS,
  addCapabilityGrant,
  capabilityEntries,
  highestCapabilityRisk,
  removeCapabilityEntry,
  requiresPrivilegedReview,
  setBooleanCapability,
  updateExecutionLimits,
  validateCapabilityManifest,
} from "./skill-capability-model.js";

const RISK_LABELS = {
  low: "Low",
  medium: "Medium",
  high: "High",
  critical: "Critical",
};

function initialForms() {
  return {
    network: { protocol: "https", host: "", port: "443" },
    filesystem: { scope: "plugin-data", access: "read" },
    memory: { scope: "", access: "read" },
    browser: { origin: "https://", access: "open" },
    process: { command: "" },
    mcp: { server: "", tool: "" },
    credentials: { provider: "" },
  };
}

function RiskBadge({ risk }) {
  return <span className={`skill-risk-badge is-${risk}`}>{RISK_LABELS[risk] || risk}</span>;
}

function AddRow({ children, onAdd, disabled, testId }) {
  return <div className="skill-capability-add-row">
    {children}
    <button type="button" data-testid={testId || undefined} onClick={onAdd} disabled={disabled}>Add exact grant</button>
  </div>;
}

export default function SkillCapabilityEditor({ manifest, reasons = {}, onChange, onReasonsChange, onStatus, disabled = false }) {
  const [forms, setForms] = useState(initialForms);
  const [localError, setLocalError] = useState("");
  const validation = useMemo(() => validateCapabilityManifest(manifest, manifest?.skillId), [manifest]);
  const entries = useMemo(() => validation.valid ? capabilityEntries(validation.manifest) : [], [validation]);
  const highestRisk = validation.valid ? highestCapabilityRisk(validation.manifest) : "critical";
  const privilegedReview = validation.valid ? requiresPrivilegedReview(validation.manifest) : true;
  const capabilityCount = entries.filter((entry) => entry.domain !== "execution").length;

  function editForm(domain, field, value) {
    setForms((current) => ({ ...current, [domain]: { ...current[domain], [field]: value } }));
    setLocalError("");
  }

  function commit(nextManifest, message) {
    setLocalError("");
    onChange(nextManifest);
    onStatus?.(message);
  }

  function add(domain, grant, reset = {}) {
    try {
      const next = addCapabilityGrant(manifest, domain, grant);
      commit(next, `Added exact ${domain} capability grant.`);
      if (Object.keys(reset).length) setForms((current) => ({ ...current, [domain]: { ...current[domain], ...reset } }));
    } catch (error) {
      setLocalError(error instanceof Error ? error.message : `Unable to add ${domain} capability`);
    }
  }

  function setBoolean(domain, field, checked) {
    try {
      commit(setBooleanCapability(manifest, domain, field, checked), `Updated ${domain} capability.`);
    } catch (error) {
      setLocalError(error instanceof Error ? error.message : `Unable to update ${domain} capability`);
    }
  }

  function remove(entry) {
    try {
      const next = removeCapabilityEntry(manifest, entry.key);
      commit(next, `Removed ${entry.domain} capability grant.`);
      if (reasons[entry.key]) {
        const nextReasons = { ...reasons };
        delete nextReasons[entry.key];
        onReasonsChange(nextReasons);
      }
    } catch (error) {
      setLocalError(error instanceof Error ? error.message : "Unable to remove capability grant");
    }
  }

  function setLimit(key, value) {
    try {
      const number = Number(value);
      commit(updateExecutionLimits(manifest, { [key]: number }), `Updated execution limit ${key}.`);
    } catch (error) {
      setLocalError(error instanceof Error ? error.message : `Unable to update ${key}`);
    }
  }

  function setReason(entryKey, value) {
    onReasonsChange({ ...reasons, [entryKey]: value.slice(0, 500) });
  }

  const caps = validation.valid ? validation.manifest.capabilities : {};

  return <section className="skill-capability-editor">
    <div className="skill-capability-overview">
      <div>
        <span>Capability policy</span>
        <strong>{capabilityCount} exact grant{capabilityCount === 1 ? "" : "s"}</strong>
      </div>
      <div>
        <span>Highest risk</span>
        <strong><RiskBadge risk={highestRisk} /></strong>
      </div>
      <div>
        <span>Runtime consent</span>
        <strong>{highestRisk === "low" ? "No prompt expected" : highestRisk === "medium" ? "Allow once / session" : "Allow once every action"}</strong>
      </div>
      <div>
        <span>Store review</span>
        <strong>{privilegedReview ? "Privileged review required" : "Standard review"}</strong>
      </div>
    </div>

    {(localError || !validation.valid) && <div className="skill-capability-error" role="alert">
      {localError || validation.diagnostics[0]?.message}
    </div>}

    <div className="skill-capability-grid">
      <article className="skill-capability-card">
        <header><div><h3>Network</h3><p>Exact host + port + protocol. Wildcards are rejected.</p></div><RiskBadge risk="medium" /></header>
        <AddRow disabled={disabled} onAdd={() => add("network", { protocol: forms.network.protocol, host: forms.network.host.trim(), port: Number(forms.network.port) }, { host: "" })}>
          <select value={forms.network.protocol} onChange={(event) => editForm("network", "protocol", event.target.value)}><option value="https">https</option><option value="http">http</option></select>
          <input value={forms.network.host} onChange={(event) => editForm("network", "host", event.target.value)} placeholder="api.example.com" spellCheck="false" />
          <input type="number" min="1" max="65535" value={forms.network.port} onChange={(event) => editForm("network", "port", event.target.value)} aria-label="Network port" />
        </AddRow>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Files</h3><p>OCP broker scopes only. No raw filesystem paths.</p></div><span className="skill-risk-stack"><RiskBadge risk="low" /><RiskBadge risk="high" /></span></header>
        <AddRow disabled={disabled} testId="skill-capability-filesystem-add" onAdd={() => add("filesystem", forms.filesystem)}>
          <select value={forms.filesystem.scope} onChange={(event) => editForm("filesystem", "scope", event.target.value)}><option value="plugin-data">plugin-data</option><option value="user-selected">user-selected</option></select>
          <select value={forms.filesystem.access} onChange={(event) => editForm("filesystem", "access", event.target.value)}><option value="read">read</option><option value="read-write">read-write</option></select>
        </AddRow>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Memory</h3><p>Exact logical scope, never a free-form memory search grant.</p></div><span className="skill-risk-stack"><RiskBadge risk="medium" /><RiskBadge risk="high" /></span></header>
        <AddRow disabled={disabled} onAdd={() => add("memory", { scope: forms.memory.scope.trim(), access: forms.memory.access }, { scope: "" })}>
          <input value={forms.memory.scope} onChange={(event) => editForm("memory", "scope", event.target.value)} placeholder="companion:current" spellCheck="false" />
          <select value={forms.memory.access} onChange={(event) => editForm("memory", "access", event.target.value)}><option value="read">read</option><option value="read-write">read-write</option></select>
        </AddRow>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Clipboard</h3><p>Read and write are separate policy requests.</p></div><span className="skill-risk-stack"><RiskBadge risk="medium" /><RiskBadge risk="high" /></span></header>
        <div className="skill-capability-toggles">
          <label><input data-testid="skill-capability-clipboard-read" type="checkbox" checked={caps.clipboard?.read === true} onChange={(event) => setBoolean("clipboard", "read", event.target.checked)} disabled={disabled} />Read clipboard</label>
          <label><input type="checkbox" checked={caps.clipboard?.write === true} onChange={(event) => setBoolean("clipboard", "write", event.target.checked)} disabled={disabled} />Write clipboard</label>
        </div>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Browser</h3><p>Exact origin only. Paths, credentials and wildcard origins are rejected.</p></div><span className="skill-risk-stack"><RiskBadge risk="medium" /><RiskBadge risk="high" /></span></header>
        <AddRow disabled={disabled} onAdd={() => add("browser", { origin: forms.browser.origin.trim(), access: forms.browser.access }, { origin: "https://" })}>
          <input value={forms.browser.origin} onChange={(event) => editForm("browser", "origin", event.target.value)} placeholder="https://example.com" spellCheck="false" />
          <select value={forms.browser.access} onChange={(event) => editForm("browser", "access", event.target.value)}><option value="open">open</option><option value="automate">automate</option></select>
        </AddRow>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Computer</h3><p>Screen observation and input control are explicit high-impact requests.</p></div><span className="skill-risk-stack"><RiskBadge risk="high" /><RiskBadge risk="critical" /></span></header>
        <div className="skill-capability-toggles">
          <label><input type="checkbox" checked={caps.computer?.observeScreen === true} onChange={(event) => setBoolean("computer", "observeScreen", event.target.checked)} disabled={disabled} />Observe screen</label>
          <label><input type="checkbox" checked={caps.computer?.controlInput === true} onChange={(event) => setBoolean("computer", "controlInput", event.target.checked)} disabled={disabled} />Control input</label>
        </div>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Process</h3><p>OCP-owned logical command ID only, never a shell path or wildcard.</p></div><RiskBadge risk="critical" /></header>
        <AddRow disabled={disabled} onAdd={() => add("process", { command: forms.process.command.trim() }, { command: "" })}>
          <input value={forms.process.command} onChange={(event) => editForm("process", "command", event.target.value)} placeholder="git.status" spellCheck="false" />
        </AddRow>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>MCP</h3><p>Exact server and explicit tool name. `*` is never accepted.</p></div><RiskBadge risk="high" /></header>
        <AddRow disabled={disabled} onAdd={() => add("mcp", { server: forms.mcp.server.trim(), tool: forms.mcp.tool.trim() }, { tool: "" })}>
          <input value={forms.mcp.server} onChange={(event) => editForm("mcp", "server", event.target.value)} placeholder="serena" spellCheck="false" />
          <input value={forms.mcp.tool} onChange={(event) => editForm("mcp", "tool", event.target.value)} placeholder="find_symbol" spellCheck="false" />
        </AddRow>
      </article>

      <article className="skill-capability-card">
        <header><div><h3>Credentials</h3><p>Logical provider ID only. Skills never receive raw secrets.</p></div><RiskBadge risk="high" /></header>
        <AddRow disabled={disabled} onAdd={() => add("credentials", { provider: forms.credentials.provider.trim() }, { provider: "" })}>
          <input value={forms.credentials.provider} onChange={(event) => editForm("credentials", "provider", event.target.value)} placeholder="github" spellCheck="false" />
        </AddRow>
      </article>
    </div>

    <article className="skill-capability-limits">
      <header><div><h3>Execution limits</h3><p>Editor values cannot exceed the Phase 6 host ceilings.</p></div><span>Host-enforced ceilings</span></header>
      <div className="skill-capability-limit-grid">
        {Object.entries(CAPABILITY_LIMITS).map(([key, ceiling]) => <label key={key}>
          <span>{key}</span>
          <input type="number" min={ceiling.min} max={ceiling.max} value={manifest.limits[key]} onChange={(event) => setLimit(key, event.target.value)} disabled={disabled} />
          <small>{ceiling.min.toLocaleString()}–{ceiling.max.toLocaleString()}</small>
        </label>)}
      </div>
    </article>

    <article className="skill-capability-review">
      <header><div><h3>Requested capability review</h3><p>Risk and consent are derived from Phase 6 policy. Creators cannot select these labels.</p></div><span>{entries.length} policy entries</span></header>
      <div className="skill-capability-entry-list">
        {entries.map((entry) => <div key={entry.key} className={`skill-capability-entry is-${entry.risk}`}>
          <div className="skill-capability-entry-main">
            <span><b>{entry.title}</b><RiskBadge risk={entry.risk} /></span>
            <code>{entry.summary}</code>
            <small>{entry.consent.label}{["high", "critical"].includes(entry.risk) ? " · privileged Store review" : ""}</small>
          </div>
          {entry.domain === "execution"
            ? <div className="skill-capability-entry-reason is-fixed"><span>Binding</span><strong>{entry.backend === "prompt-only" ? "Prompt-only binding; no external worker starts while authoring." : entry.backend}</strong></div>
            : <div className="skill-capability-entry-reason">
              <label><span>Why needed</span><input value={reasons[entry.key] || ""} onChange={(event) => setReason(entry.key, event.target.value)} maxLength={500} placeholder="Explain why this exact access is needed" disabled={disabled} /></label>
              <button type="button" onClick={() => remove(entry)} disabled={disabled}>Remove</button>
            </div>}
        </div>)}
      </div>
    </article>
  </section>;
}
