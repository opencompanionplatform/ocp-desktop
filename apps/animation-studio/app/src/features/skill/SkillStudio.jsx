import { useEffect, useMemo, useRef, useState } from "react";
import JSZip from "jszip";
import StudioLanguageSwitch from "../../components/StudioLanguageSwitch.jsx";
import StudioModeNav from "../../components/StudioModeNav.jsx";
import SkillCapabilityEditor from "./SkillCapabilityEditor.jsx";
import SkillRuntimeTestPanel from "./SkillRuntimeTestPanel.jsx";
import SkillPackageBuildPanel from "./SkillPackageBuildPanel.jsx";
import SkillToolEditor from "./SkillToolEditor.jsx";
import {
  addSkillResourceFiles,
  addSkillWasmModule,
  createSkillProject,
  emitSkillWorkspaceFiles,
  importSkillFolder,
  loadSkillProjectAutosave,
  loadSkillProjectRecovery,
  parseSkillProjectJson,
  removeSkillResource,
  renderSkillMarkdown,
  saveSkillProjectAutosave,
  serializeSkillProject,
  updateSkillProject,
  validateSkillEditorDraft,
} from "./skill-project-model.js";

function downloadBlob(blob, name) {
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = name;
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

function safeInitialProject() {
  try {
    const restored = loadSkillProjectAutosave();
    if (restored) return { project: restored.project, source: restored.source };
  } catch {
    // Browser storage can be unavailable in hardened/private contexts.
  }
  return { project: createSkillProject(), source: "new" };
}

function base64ToBytes(value) {
  const binary = atob(value);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

function draftFromProject(project) {
  return {
    id: project.skill.id,
    name: project.skill.name,
    version: project.skill.version,
    description: project.skill.description,
    license: project.skill.license || "",
    compatibility: project.skill.compatibility || "",
    instructions: project.skill.instructions,
  };
}

function resourceKind(path) {
  if (path.startsWith("references/")) return "Reference";
  if (path.startsWith("assets/")) return "Asset";
  return "Imported script · inert";
}

function resourceSize(resource) {
  if (resource.encoding === "base64") return Math.floor(resource.content.length * 3 / 4);
  return new TextEncoder().encode(resource.content).byteLength;
}

function formatBytes(value) {
  if (value < 1024) return `${value} B`;
  return `${(value / 1024).toFixed(value < 10240 ? 1 : 0)} KB`;
}

export default function SkillStudio({
  access,
  spriteFx,
  onCharacter,
  onSpriteFx,
  creatorSession,
  creatorProfile,
  locale,
  onLocaleChange,
}) {
  const initialRef = useRef(null);
  if (!initialRef.current) initialRef.current = safeInitialProject();
  const [project, setProject] = useState(initialRef.current.project);
  const [draft, setDraft] = useState(() => draftFromProject(initialRef.current.project));
  const [status, setStatus] = useState(initialRef.current.source === "recovery"
    ? "Recovered the previous bounded autosave."
    : initialRef.current.source === "autosave"
      ? "Restored the latest autosave."
      : "New local Skill project ready.");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const openInputRef = useRef(null);
  const folderInputRef = useRef(null);
  const referenceInputRef = useRef(null);
  const assetInputRef = useRef(null);
  const validation = useMemo(() => validateSkillEditorDraft(draft), [draft]);
  const fieldErrors = useMemo(() => new Map(validation.diagnostics.map((item) => [item.field, item.message])), [validation]);
  const emittedFiles = useMemo(() => emitSkillWorkspaceFiles(project), [project]);
  const generatedSkillMarkdown = useMemo(() => {
    if (!validation.valid) return "";
    try {
      const preview = updateSkillProject(project, draft, new Date(project.updatedAt || Date.now()));
      return renderSkillMarkdown(preview);
    } catch {
      return "";
    }
  }, [draft, project, validation.valid]);
  const frontmatterPreview = useMemo(() => generatedSkillMarkdown
    ? `${generatedSkillMarkdown.split("\n---\n")[0]}\n---`
    : "", [generatedSkillMarkdown]);
  const recovery = useMemo(() => {
    try { return loadSkillProjectRecovery(); } catch { return null; }
  }, [project.updatedAt]);

  useEffect(() => {
    const timer = setTimeout(() => {
      try {
        const result = saveSkillProjectAutosave(project);
        if (result.status === "saved") setStatus(`Autosaved project.json · ${result.chars.toLocaleString()} chars`);
      } catch (autosaveError) {
        setStatus(`Autosave unavailable · ${autosaveError instanceof Error ? autosaveError.message : "storage error"}`);
      }
    }, 350);
    return () => clearTimeout(timer);
  }, [project]);

  function syncProject(nextProject, nextStatus) {
    setProject(nextProject);
    setDraft(draftFromProject(nextProject));
    setError("");
    if (nextStatus) setStatus(nextStatus);
  }

  function editDraft(field, value) {
    const nextDraft = { ...draft, [field]: value };
    setDraft(nextDraft);
    setError("");
    const nextValidation = validateSkillEditorDraft(nextDraft);
    if (!nextValidation.valid) return;
    try {
      setProject((current) => updateSkillProject(current, nextDraft));
    } catch (editError) {
      setError(editError instanceof Error ? editError.message : "Unable to apply Skill edits");
    }
  }

  function startNewProject() {
    const next = createSkillProject();
    syncProject(next, "Created a new deny-by-default Skill project.");
  }

  async function openProjectFile(file) {
    if (!file) return;
    setBusy(true);
    setError("");
    try {
      const parsed = parseSkillProjectJson(await file.text());
      parsed.source = { ...parsed.source, kind: "project", label: `Opened ${file.name}` };
      syncProject(parsed, `Opened Creator Studio project · ${parsed.skill.id}`);
    } catch (openError) {
      setError(openError instanceof Error ? openError.message : "Unable to open project.json");
    } finally {
      setBusy(false);
      if (openInputRef.current) openInputRef.current.value = "";
    }
  }

  async function importFolder(files) {
    if (!files?.length) return;
    setBusy(true);
    setError("");
    try {
      const imported = await importSkillFolder(files);
      syncProject(imported, `Imported Agent Skill folder · ${imported.skill.id} · ${imported.importReport.length} transformation notes`);
    } catch (importError) {
      setError(importError instanceof Error ? importError.message : "Unable to import Skill folder");
    } finally {
      setBusy(false);
      if (folderInputRef.current) folderInputRef.current.value = "";
    }
  }

  async function addResources(kind, files) {
    if (!files?.length) return;
    if (!validation.valid) {
      setError("Fix editor diagnostics before changing project resources.");
      return;
    }
    setBusy(true);
    setError("");
    try {
      const next = await addSkillResourceFiles(project, kind, files);
      setProject(next);
      setStatus(`Updated ${kind}/ resources · ${next.skill.resources.length} project resources`);
    } catch (resourceError) {
      setError(resourceError instanceof Error ? resourceError.message : "Unable to add Skill resources");
    } finally {
      setBusy(false);
      const targetRef = kind === "references" ? referenceInputRef : assetInputRef;
      if (targetRef.current) targetRef.current.value = "";
    }
  }

  function removeResource(path) {
    try {
      const next = removeSkillResource(project, path);
      setProject(next);
      setError("");
      setStatus(`Removed resource · ${path}`);
    } catch (resourceError) {
      setError(resourceError instanceof Error ? resourceError.message : "Unable to remove Skill resource");
    }
  }

  function updateCapabilityManifest(capabilityManifest) {
    try {
      setProject((current) => updateSkillProject(current, { capabilityManifest }));
      setError("");
    } catch (capabilityError) {
      setError(capabilityError instanceof Error ? capabilityError.message : "Unable to update capability policy");
    }
  }

  function updateCapabilityReasons(capabilityReasons) {
    try {
      setProject((current) => updateSkillProject(current, { capabilityReasons }));
      setError("");
    } catch (capabilityError) {
      setError(capabilityError instanceof Error ? capabilityError.message : "Unable to update capability rationale");
    }
  }

  function updateToolDescriptor(toolDescriptor) {
    try {
      setProject((current) => updateSkillProject(current, { toolDescriptor }));
      setError("");
    } catch (toolError) {
      setError(toolError instanceof Error ? toolError.message : "Unable to update reviewed tool descriptor");
    }
  }

  function updateToolBinding(toolDescriptor, capabilityManifest) {
    try {
      setProject((current) => updateSkillProject(current, { capabilityManifest, toolDescriptor }));
      setError("");
    } catch (toolError) {
      setError(toolError instanceof Error ? toolError.message : "Unable to update reviewed tool binding");
    }
  }

  async function addReviewedWasmModule(file) {
    if (!file) throw new TypeError("WASM module is required");
    const next = await addSkillWasmModule(project, file);
    setProject(next);
    return `scripts/${file.name}`;
  }

  function exportProjectJson() {
    if (!validation.valid) {
      setError("Fix editor diagnostics before exporting project.json.");
      return;
    }
    try {
      downloadBlob(new Blob([serializeSkillProject(project)], { type: "application/json" }), "project.json");
      setStatus("Exported project.json.");
    } catch (exportError) {
      setError(exportError instanceof Error ? exportError.message : "Unable to export project.json");
    }
  }

  async function exportPortableWorkspace() {
    if (!validation.valid) {
      setError("Fix editor diagnostics before exporting the workspace.");
      return;
    }
    setBusy(true);
    setError("");
    try {
      const zip = new JSZip();
      for (const file of emittedFiles) {
        zip.file(file.path, file.encoding === "base64" ? base64ToBytes(file.content) : file.content);
      }
      const blob = await zip.generateAsync({ type: "blob", compression: "DEFLATE", compressionOptions: { level: 6 } });
      downloadBlob(blob, `${project.skill.id}-creator-workspace.zip`);
      setStatus("Exported portable Creator workspace with project.json + skill/.");
    } catch (exportError) {
      setError(exportError instanceof Error ? exportError.message : "Unable to export workspace");
    } finally {
      setBusy(false);
    }
  }

  function restoreRecovery() {
    if (!recovery) return;
    syncProject(recovery, "Restored the previous autosave generation.");
  }

  return <div className="studio-shell skill-studio-shell" data-testid="skill-studio">
    <header className="studio-topbar">
      <div className="studio-brand"><span className="studio-orb" />OCP Creator Studio</div>
      <StudioModeNav
        activeMode="skill"
        spriteFx={spriteFx}
        skillStudio={access}
        onCharacter={onCharacter}
        onSpriteFx={onSpriteFx}
        onSkill={() => {}}
      />
      <div className="studio-topbar-right">
        <StudioLanguageSwitch locale={locale} onChange={onLocaleChange} />
        <div className="studio-meta">Skill Creator · {access?.mode === "public" ? "Public" : "Beta"} · 7.7</div>
      </div>
    </header>

    <main className="studio-main skill-project-main">
      <div className="studio-heading">
        <div>
          <h1>Guided Skill editor</h1>
          <p>Edit identity, instructions, reviewed tool bindings and the Phase 6 capability policy in one local-first workspace. Prompt, generic WASM and exact MCP bindings stay inert while editing; Runtime revalidates them before any execution.</p>
        </div>
        <span className="studio-badge">Phase 7 · 7.7</span>
      </div>

      <section className="skill-project-actions">
        <button type="button" data-testid="skill-new" onClick={startNewProject} disabled={busy}>New Skill</button>
        <button type="button" onClick={() => openInputRef.current?.click()} disabled={busy}>Open project.json</button>
        <button type="button" onClick={() => folderInputRef.current?.click()} disabled={busy}>Import Skill folder</button>
        <button type="button" onClick={exportProjectJson} disabled={busy || !validation.valid}>Export project.json</button>
        <button type="button" onClick={() => void exportPortableWorkspace()} disabled={busy || !validation.valid}>Export workspace ZIP</button>
        {recovery && <button type="button" onClick={restoreRecovery} disabled={busy}>Restore previous autosave</button>}
        <input ref={openInputRef} className="skill-project-hidden-input" type="file" accept="application/json,.json" onChange={(event) => void openProjectFile(event.target.files?.[0])} />
        <input ref={folderInputRef} className="skill-project-hidden-input" type="file" webkitdirectory="" directory="" multiple onChange={(event) => void importFolder(event.target.files)} />
      </section>

      {(status || error) && <div className={`skill-project-status ${error ? "is-error" : ""}`} role="status">
        {error || status}
      </div>}

      <section className="studio-grid skill-project-grid">
        <article className="studio-panel studio-span-7">
          <div className="studio-panel-heading"><h2>Skill metadata</h2><span>{project.schema}</span></div>
          <div className="skill-editor-form">
            <label className={fieldErrors.has("id") ? "has-error" : ""}>
              <span>Skill ID</span>
              <input data-testid="skill-id" value={draft.id} onChange={(event) => editDraft("id", event.target.value)} autoComplete="off" spellCheck="false" aria-invalid={fieldErrors.has("id")} />
              <small>{fieldErrors.get("id") || "Portable Agent Skills name: lowercase letters, numbers and single hyphens."}</small>
            </label>
            <label className={fieldErrors.has("name") ? "has-error" : ""}>
              <span>Display name</span>
              <input data-testid="skill-name" value={draft.name} onChange={(event) => editDraft("name", event.target.value)} maxLength={120} />
              <small>{fieldErrors.get("name") || "Human-readable Creator Studio name."}</small>
            </label>
            <label className={fieldErrors.has("version") ? "has-error" : ""}>
              <span>Version</span>
              <input data-testid="skill-version" value={draft.version} onChange={(event) => editDraft("version", event.target.value)} autoComplete="off" spellCheck="false" aria-invalid={fieldErrors.has("version")} />
              <small>{fieldErrors.get("version") || "SemVer, for example 1.0.0 or 1.0.0-beta.1."}</small>
            </label>
            <label className="span-two">
              <span>Description</span>
              <textarea data-testid="skill-description" value={draft.description} onChange={(event) => editDraft("description", event.target.value)} maxLength={1024} rows={3} aria-invalid={fieldErrors.has("description")} />
              <small>{fieldErrors.get("description") || `${draft.description.length}/1024 · emitted into SKILL.md frontmatter.`}</small>
            </label>
            <label className={fieldErrors.has("license") ? "has-error" : ""}>
              <span>License</span>
              <input data-testid="skill-license" value={draft.license} onChange={(event) => editDraft("license", event.target.value)} maxLength={160} placeholder="Optional · e.g. MIT" />
              <small>{fieldErrors.get("license") || "Optional frontmatter field."}</small>
            </label>
            <label className={fieldErrors.has("compatibility") ? "has-error" : ""}>
              <span>Compatibility</span>
              <input value={draft.compatibility} onChange={(event) => editDraft("compatibility", event.target.value)} maxLength={500} placeholder="Optional compatibility note" />
              <small>{fieldErrors.get("compatibility") || "Optional frontmatter field; no capability is granted here."}</small>
            </label>
          </div>
          <div className="skill-editor-source-note">
            <span>Source</span><strong>{project.source.kind}</strong>
            <span>Snapshot SHA-256</span><code>{project.source.snapshotSha256 || "created locally · not imported"}</code>
          </div>
        </article>

        <article className="studio-panel studio-span-5">
          <div className="studio-panel-heading"><h2>Schema diagnostics</h2><span>{validation.valid ? "Ready" : `${validation.diagnostics.length} issue(s)`}</span></div>
          {validation.valid
            ? <div className="skill-editor-diagnostics is-ok"><b>Metadata + instructions valid</b><span>Autosave and export use the current guided editor values.</span></div>
            : <div className="skill-editor-diagnostics">{validation.diagnostics.map((item) => <div key={`${item.field}-${item.code}`}><b>{item.field}</b><span>{item.message}</span></div>)}</div>}
          <div className="skill-editor-preview-heading"><b>Generated SKILL.md frontmatter</b><span>No hand-authored YAML required</span></div>
          {frontmatterPreview
            ? <pre className="skill-editor-frontmatter">{frontmatterPreview}</pre>
            : <p className="studio-note">Fix the diagnostics to refresh the generated frontmatter preview.</p>}
          <p className="studio-note">Display name and package version stay in project.json; Agent Skills `name`, description, license and compatibility are generated safely in SKILL.md.</p>
        </article>

        <article className="studio-panel studio-span-7">
          <div className="studio-panel-heading"><h2>Instructions</h2><span>{draft.instructions.length.toLocaleString()} / 131,072</span></div>
          <textarea
            data-testid="skill-instructions"
            className={`skill-editor-instructions ${fieldErrors.has("instructions") ? "has-error" : ""}`}
            value={draft.instructions}
            onChange={(event) => editDraft("instructions", event.target.value)}
            rows={18}
            spellCheck="true"
            aria-invalid={fieldErrors.has("instructions")}
          />
          <div className="skill-editor-help">
            <span>{fieldErrors.get("instructions") || "Write the Skill behavior here. Creator Studio owns the YAML frontmatter and keeps capability policy separate."}</span>
            <b>Prompt-only · no Runtime backend started while editing</b>
          </div>
        </article>

        <article className="studio-panel studio-span-5">
          <div className="studio-panel-heading"><h2>References & assets</h2><span>{project.skill.resources.length} resources</span></div>
          <div className="skill-resource-actions">
            <button type="button" onClick={() => referenceInputRef.current?.click()} disabled={busy || !validation.valid}>Add references</button>
            <button type="button" onClick={() => assetInputRef.current?.click()} disabled={busy || !validation.valid}>Add assets</button>
            <input ref={referenceInputRef} className="skill-project-hidden-input" type="file" multiple onChange={(event) => void addResources("references", event.target.files)} />
            <input ref={assetInputRef} className="skill-project-hidden-input" type="file" multiple onChange={(event) => void addResources("assets", event.target.files)} />
          </div>
          {project.skill.resources.length
            ? <div className="skill-resource-list">{project.skill.resources.map((resource) => <div key={resource.path} className={resource.path.startsWith("scripts/") ? "is-inert" : ""}>
              <span><b>{resourceKind(resource.path)}</b><code>{resource.path}</code><small>{resource.mediaType} · {formatBytes(resourceSize(resource))}</small></span>
              <button type="button" onClick={() => removeResource(resource.path)} disabled={busy}>Remove</button>
            </div>)}</div>
            : <p className="studio-note">No references or assets yet. Added files stay inside the bounded portable workspace.</p>}
          <p className="studio-note">Imported `scripts/` stay inert unless a reviewed 7.5 binding names an exact resource. Capability declarations alone never activate scripts.</p>
        </article>

        <article className="studio-panel studio-span-12">
          <div className="studio-panel-heading"><h2>Reviewed tool binding</h2><span>ocp.skill-tool/2</span></div>
          <SkillToolEditor
            skillId={project.skill.id}
            descriptor={project.skill.toolDescriptor}
            manifest={project.skill.capabilityManifest}
            resources={project.skill.resources}
            onDescriptorChange={updateToolDescriptor}
            onBindingChange={updateToolBinding}
            onAddWasm={addReviewedWasmModule}
            onStatus={setStatus}
            disabled={busy || !validation.valid}
          />
        </article>

        <article className="studio-panel studio-span-12">
          <div className="studio-panel-heading"><h2>Capabilities & risk</h2><span>Phase 6 policy vocabulary</span></div>
          <SkillCapabilityEditor
            manifest={project.skill.capabilityManifest}
            reasons={project.editor.capabilityReasons}
            onChange={updateCapabilityManifest}
            onReasonsChange={updateCapabilityReasons}
            onStatus={setStatus}
            disabled={busy || !validation.valid}
          />
        </article>

        <article className="studio-panel studio-span-12">
          <div className="studio-panel-heading"><h2>Local validation & Runtime test</h2><span>Production SkillRuntime</span></div>
          <SkillRuntimeTestPanel project={project} disabled={busy || !validation.valid} onStatus={setStatus} />
        </article>

        <article className="studio-panel studio-span-12">
          <div className="studio-panel-heading"><h2>Build, sign, install & Cloud</h2><span>Exact signed bytes · 7.8</span></div>
          <SkillPackageBuildPanel project={project} access={access} creatorSession={creatorSession} creatorProfile={creatorProfile} disabled={busy || !validation.valid} onStatus={setStatus} />
        </article>

        <article className="studio-panel studio-span-5">
          <div className="studio-panel-heading"><h2>Portable output</h2><span>{emittedFiles.length} files</span></div>
          <div className="skill-project-file-tree">
            {emittedFiles.map((file) => <code key={file.path}>{file.path}</code>)}
          </div>
          <p className="studio-note">`ocp.skill.json` remains the authority ceiling; `ocp.tool.json` only describes the reviewed binding. Tool text or binding metadata cannot expand capabilities.</p>
        </article>

        <article className="studio-panel studio-span-7">
          <div className="studio-panel-heading"><h2>Import transformations</h2><span>{project.importReport.length}</span></div>
          {project.importReport.length
            ? <div className="skill-project-report">{project.importReport.map((item, index) => <div key={`${item.code}-${index}`} className={item.level === "warning" ? "is-warning" : ""}><b>{item.code || item.level}</b><span>{item.message}</span></div>)}</div>
            : <p className="studio-note">No imported transformations. New projects are generated from OCP-owned defaults.</p>}
        </article>
      </section>
    </main>
  </div>;
}
