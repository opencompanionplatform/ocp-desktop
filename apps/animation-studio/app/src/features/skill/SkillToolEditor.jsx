import { useEffect, useMemo, useRef, useState } from "react";
import {
  createDefaultToolDescriptor,
  normalizeToolDescriptor,
  parseInputSchemaText,
  toolBindingReadiness,
} from "./skill-tool-model.js";

function pretty(value) {
  return JSON.stringify(value, null, 2);
}

export default function SkillToolEditor({
  skillId,
  descriptor,
  manifest,
  resources,
  onDescriptorChange,
  onBindingChange,
  onAddWasm,
  onStatus,
  disabled = false,
}) {
  const moduleInputRef = useRef(null);
  const [draft, setDraft] = useState(() => descriptor || createDefaultToolDescriptor(skillId));
  const [schemaText, setSchemaText] = useState(() => pretty((descriptor || createDefaultToolDescriptor(skillId)).inputSchema));
  const [error, setError] = useState("");
  const readiness = useMemo(() => descriptor ? toolBindingReadiness(descriptor, manifest, resources) : null, [descriptor, manifest, resources]);

  useEffect(() => {
    const next = descriptor || createDefaultToolDescriptor(skillId);
    setDraft(next);
    setSchemaText(pretty(next.inputSchema));
  }, [descriptor, skillId]);

  function commit(nextDraft, nextManifest = manifest, message = "Updated reviewed tool binding.") {
    try {
      const normalized = normalizeToolDescriptor(nextDraft, skillId, nextManifest, resources);
      setDraft(normalized);
      setError("");
      onDescriptorChange(normalized);
      onStatus?.(message);
    } catch (commitError) {
      setDraft(nextDraft);
      setError(commitError instanceof Error ? commitError.message : "Invalid tool binding");
    }
  }

  function enableTool() {
    const next = createDefaultToolDescriptor(skillId);
    setDraft(next);
    setSchemaText(pretty(next.inputSchema));
    commit(next, manifest, "Enabled a reviewed prompt binding.");
  }

  function disableTool() {
    onDescriptorChange(null);
    setError("");
    onStatus?.("Removed ocp.tool.json; this Skill remains instruction-only.");
  }

  function edit(field, value) {
    const next = { ...draft, [field]: value };
    setDraft(next);
    commit(next);
  }

  function editSchema(value) {
    setSchemaText(value);
    try {
      const inputSchema = parseInputSchemaText(value);
      commit({ ...draft, inputSchema }, manifest, "Updated reviewed tool input schema.");
    } catch (schemaError) {
      setError(schemaError instanceof Error ? schemaError.message : "Invalid input schema");
    }
  }

  function selectBinding(kind) {
    const nextManifest = JSON.parse(JSON.stringify(manifest));
    if (kind === "wasm") nextManifest.execution.backend = "wasm";
    else nextManifest.execution.backend = "prompt-only";

    let binding;
    if (kind === "wasm") {
      const module = resources.find((resource) => resource.path.startsWith("scripts/") && resource.path.toLowerCase().endsWith(".wasm"))?.path || "scripts/tool.wasm";
      binding = { kind: "wasm", module, export: "ocp_tool_call" };
    } else if (kind === "mcp") {
      const grant = nextManifest.capabilities?.mcp?.[0];
      binding = { kind: "mcp", server: grant?.server || "", tool: grant?.tools?.[0] || "" };
    } else {
      binding = { kind: "prompt" };
    }
    const next = { ...draft, binding };
    setDraft(next);
    setError("");
    onBindingChange(next, nextManifest);
    onStatus?.(`Selected ${kind} reviewed binding.`);
  }

  function editBinding(field, value) {
    commit({ ...draft, binding: { ...draft.binding, [field]: value } });
  }

  async function addWasm(file) {
    if (!file) return;
    try {
      const path = await onAddWasm(file);
      const nextManifest = JSON.parse(JSON.stringify(manifest));
      nextManifest.execution.backend = "wasm";
      const next = { ...draft, binding: { kind: "wasm", module: path, export: draft.binding?.export || "ocp_tool_call" } };
      setDraft(next);
      setError("");
      onBindingChange(next, nextManifest);
      onStatus?.(`Added reviewed WASM module · ${path}`);
    } catch (uploadError) {
      setError(uploadError instanceof Error ? uploadError.message : "Unable to add WASM module");
    } finally {
      if (moduleInputRef.current) moduleInputRef.current.value = "";
    }
  }

  if (!descriptor) {
    return <div className="skill-tool-empty">
      <div><strong>Instruction-only Skill</strong><span>No `ocp.tool.json` is emitted. The Skill can still provide prompt/instruction behavior without an executable tool.</span></div>
      <button type="button" data-testid="skill-add-tool" onClick={enableTool} disabled={disabled}>Add reviewed tool</button>
    </div>;
  }

  return <div className="skill-tool-editor">
    <div className="skill-tool-summary">
      <div><span>Contract</span><strong>ocp.skill-tool/2</strong></div>
      <div><span>Binding</span><strong>{descriptor.binding.kind}</strong></div>
      <div><span>Runtime</span><strong>{readiness?.valid ? readiness.runtime : "Needs review"}</strong></div>
      <div><span>Authorization</span><strong>{readiness?.valid ? readiness.authorization : "Fail closed"}</strong></div>
    </div>

    <div className="skill-tool-mode">
      {[["prompt", "Prompt"], ["wasm", "WASM"], ["mcp", "MCP"]].map(([kind, label]) => <button type="button" key={kind} data-testid={`skill-binding-${kind}`} className={draft.binding.kind === kind ? "is-active" : ""} onClick={() => selectBinding(kind)} disabled={disabled}>{label}</button>)}
      <button type="button" className="is-remove" onClick={disableTool} disabled={disabled}>Remove tool</button>
    </div>

    {(error || (readiness && !readiness.valid)) && <div className="skill-tool-error" role="status">{error || readiness.error}</div>}

    <div className="skill-tool-fields">
      <label><span>Tool name</span><input data-testid="skill-tool-name" value={draft.toolName} onChange={(event) => edit("toolName", event.target.value)} maxLength={64} disabled={disabled} /><small>Reviewed model-visible name; exact ASCII letters, digits, `_` or `-`.</small></label>
      <label className="span-two"><span>Description</span><textarea data-testid="skill-tool-description" value={draft.description} onChange={(event) => edit("description", event.target.value)} rows={3} maxLength={2048} disabled={disabled} /><small>Describes the tool to the model. Maximum 2 KiB UTF-8; this text never grants capabilities.</small></label>
      <label className="span-two"><span>Input schema</span><textarea data-testid="skill-tool-schema" className="skill-tool-schema" value={schemaText} onChange={(event) => editSchema(event.target.value)} rows={10} spellCheck="false" disabled={disabled} /><small>JSON Schema object, max 32 KiB. Runtime revalidates the descriptor before exposure.</small></label>
    </div>

    {draft.binding.kind === "prompt" && <div className="skill-tool-binding-note"><b>Prompt workflow</b><span>No external execution backend starts. `execution.backend` remains `prompt-only`.</span></div>}

    {draft.binding.kind === "wasm" && <div className="skill-tool-binding-box">
      <div className="skill-tool-fields">
        <label><span>Module</span><input value={draft.binding.module || ""} readOnly disabled /><small>Exact bounded `scripts/*.wasm` project resource.</small></label>
        <label><span>Export</span><input value={draft.binding.export || ""} onChange={(event) => editBinding("export", event.target.value)} disabled={disabled} /><small>Generic OCP JSON ABI export. Default: `ocp_tool_call`.</small></label>
      </div>
      <button type="button" onClick={() => moduleInputRef.current?.click()} disabled={disabled}>Add / replace WASM module</button>
      <input ref={moduleInputRef} className="skill-project-hidden-input" type="file" accept="application/wasm,.wasm" onChange={(event) => void addWasm(event.target.files?.[0])} />
      <p className="studio-note">WASM stays inert while editing. Runtime starts the external Skill worker only after a one-shot execution permit. The module may import nothing and must implement the reviewed JSON memory ABI.</p>
    </div>}

    {draft.binding.kind === "mcp" && <div className="skill-tool-binding-box">
      <div className="skill-tool-fields">
        <label><span>MCP server</span><input value={draft.binding.server || ""} onChange={(event) => editBinding("server", event.target.value)} disabled={disabled} /><small>Must exactly match a server declared in the Capability editor.</small></label>
        <label><span>MCP tool</span><input value={draft.binding.tool || ""} onChange={(event) => editBinding("tool", event.target.value)} disabled={disabled} /><small>No wildcard. Must exactly match an explicitly declared MCP tool capability.</small></label>
      </div>
      <p className="studio-note">MCP descriptions/results remain untrusted. The binding cannot expand the capability ceiling and Runtime performs exact server + tool authorization again.</p>
    </div>}
  </div>;
}
