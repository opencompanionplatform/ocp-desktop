# OCP Creator Studio

OCP Creator Studio is the local-first authoring surface bundled with OCP Desktop. The implementation remains under `apps/animation-studio` for compatibility while the user-facing shell expands beyond animation authoring. Production users open it from the Electron Desktop Shell; they do **not** run a separate local API service.

## Maintained authoring modes

### Character Animation

- Character/3 package authoring.
- Standard compatibility animation set plus optional directional/interaction clips.
- Custom animations/actions such as `charge_power`, `jump_scare`, or `bomb_drop`.
- MP4 import, timing, chroma cleanup, character standardization, sprite-sheet composition, Runtime preview, QC, package build, local Desktop signing, Runtime test, Creator Cloud upload/validation, and Creator Portal handoff.
- Backward-compatible Runtime selection keeps existing Bible/Sabai packages valid when optional clips are absent. `climb_top` and `drag_release` are optional transitions; directional `climb_up_left/right` and `climb_down_left/right` are recommended for text, logos, vehicles, or asymmetric costumes that must never be mirrored.

### Sprite Sheet FX

- Builds `effect-pack/1` packages from video-derived sprite sheets.
- Canonical slots: `bodyAura`, `groundRune`, `levelUpBurst`.
- Current release status: **Admin/Beta**.
- Local compose/build/sign/Runtime validation is enabled for allowlisted beta publishers.
- Public Creator Cloud publication remains disabled until the authenticated Effect Pack creator → moderation → Store → install E2E gate passes.

### Skills

- Phase 7 creator-facing authoring mode for OCP `skill` packages.
- Current release status: **Phase 7 creator workflow complete through security/regression closeout (7.11)**.
- Skill project state is isolated under `app/src/features/skill/` and intentionally has no execution authority.
- 7.2 provides New/Open project, bounded autosave + one-generation recovery, bounded Agent Skill folder import, and export of a portable Creator workspace containing `project.json` + `skill/`.
- 7.3 adds validated Skill ID/display name/version/description fields, generated `SKILL.md` frontmatter, instruction editing, inline diagnostics, and bounded references/assets management; imported `scripts/` remain inert data.
- 7.4 mirrors the Phase 6 capability vocabulary for exact Network/Filesystem/Memory/Clipboard/Browser/Computer/Process/MCP/Credentials declarations, derives risk + Runtime consent + privileged-review status, and bounds execution limits to the host ceilings. Creator rationale stays in `project.json`; only machine-schema fields emit to `ocp.skill.json`.
- 7.5 adds strict `ocp.skill-tool/2` authoring for instruction-only/prompt, exact generic WASM module/export and exact MCP server/tool bindings. Studio validates binding ↔ backend ↔ capability consistency; Runtime independently revalidates the same contract. Generic WASM keeps the external lazy worker boundary and uses a no-host-import JSON ABI. Legacy `ocp.skill-tool/1` calculator packages remain readable for compatibility.
- 7.6 adds static preflight plus **Test in OCP** through a Desktop-owned isolated `ocp-skill-test-host` that composes the production `SkillRuntime` and Capability Broker. Consent prompts are visible and resume only the exact pending invocation; Desktop owns cancellation, timeout and staging cleanup; Runtime still enforces output ceilings and the browser never simulates authority. Exact MCP authorization/consent is tested, while actual MCP execution remains dependent on a configured host MCP executor rather than a fake Studio executor.
- 7.7 adds a deterministic `skill` package candidate, protected Desktop signing, local `ocp-package-loader` verification, signed SHA-256 visibility, and exact-byte Runtime installation. Electron recomputes the saved package digest before install; Runtime then rechecks SHA-256, publisher/key/public key, Ed25519 package signature, package type and `skill.<skillId>` identity before updating the verified `.runtime/<skillId>` projection.
- Imported `ocp.skill.json`, `provenance.json`, `SECURITY_REPORT.json`, and `STORE_METADATA.json` never become trusted authority; folder import still regenerates a prompt-only/no-capability policy and records import transformations before the creator explicitly edits capabilities.
- 7.8 adds explicit `skill` Creator Cloud upload/validation, signed Skill policy/tool/security inspection without execution, C8 risk/provenance review, moderator audit and exact-byte publication to canonical Skill storage. Cloud publication is opt-in with `VITE_SKILL_STUDIO_CLOUD=true`, and Studio uploads the exact signed 7.7 Blob after rechecking its SHA-256.
- 7.9 adds public Store Skill cards/detail, C8 trust/capability/consent display, authoritative install/update state, signed one-time Desktop install handoff and Store-managed Skill uninstall through Electron + Runtime native verification. Browser code still has no package-install or uninstall filesystem authority. Store-managed Skill changes also hot-refresh/invalidate the Kernel Skill catalog so install/update/uninstall take effect without a Desktop restart and stale executable state is dropped before uninstall.
- 7.10 is complete: a brand-new UI-created Skill passed Studio → Runtime test → deterministic signed build → Creator Cloud → C8 → Store exact-byte publication → one-time handoff → clean Runtime verified install → Character invocation with no manual package/database patching.
- 7.11 is complete: malicious Skill/capability/tamper security corpora, Phase 1–6 Runtime/performance regressions, startup isolation and a second fresh full Creator E2E all pass. Physical soak/three-monitor/audio acceptance remains a separate release gate.
- Capability authority remains in the Phase 6 Capability Broker; Studio never turns Skill text, rationale, tool descriptions or `allowed-tools` metadata into permissions.

The legacy procedural **Effect Studio** has been removed. Sprite Sheet FX is the maintained Effect Pack authoring workflow.

## Production architecture

```text
OCP Desktop Installer
  └─ Electron Desktop Shell
      └─ resources/studio/
          └─ bundled React/Vite Animation Studio
```

Privileged desktop operations are exposed through the narrow Electron preload bridge:

- choose/save workspace
- save project/package
- provision protected Creator signing identity
- sign package with the bundled OCP signer
- OAuth loopback
- allowlisted Creator Cloud / R2 requests
- reveal build output
- install the last build into Runtime

There is no `apps/animation-studio/api` service in the current architecture. Browser development supports OCP Account authentication and Creator Cloud profile/session work, but package signing remains desktop-only because protected signing material is exposed only through the Electron bridge.

For browser OAuth development, Supabase Auth must allow the exact callback URL used by Vite. The default local callback is `http://localhost:5184/oauth/callback`; add that exact URL to the Auth redirect allowlist. The web flow exchanges the PKCE authorization code explicitly in the popup and then refreshes the opener session without reloading Studio work.

## Source layout

```text
apps/animation-studio/
├─ app/
│  ├─ src/
│  │  ├─ components/              # shared shell/account/navigation components
│  │  ├─ config/                  # feature gates
│  │  ├─ features/
│  │  │  ├─ character/            # catalog, subject fit, Store preview contract
│  │  │  └─ sprite-fx/            # Sprite Sheet FX UI + effect-pack model
│  │  ├─ creator-cloud.js         # Creator Cloud/auth workflow
│  │  ├─ desktop-bridge.js        # Electron preload adapter
│  │  ├─ main.jsx                 # Character authoring orchestration + processing core
│  │  └─ styles.css
│  └─ test/
└─ tools/
```

`main.jsx` intentionally retains the tightly coupled image-processing/chroma pipeline. Shared shell UI and independent features are split into components/features so normal UI changes do not require editing the processing core.

## Development

Browser preview:

```powershell
cd D:\ocp-platform\apps\animation-studio\app
npm install
npm run dev
```

The browser build can import/process/preview/export local artifacts, but production package signing is an OCP Desktop capability.

For the real packaged experience, build/run the Desktop Shell. It bundles `apps/animation-studio/app/dist` into Electron resources.

## Creator signing

End users do not configure `OCP_SIGNING_KEY_HEX`, `KEY_ID`, or `PUBLISHER_ID` manually.

The intended flow is:

1. Sign in with the user's OCP Account.
2. Reuse the existing Creator publisher identity, or create one once.
3. Electron creates a local Ed25519 signing identity for that PC.
4. The private seed is protected by Electron `safeStorage` / Windows DPAPI.
5. Only the public key is registered with Creator Cloud.
6. Packages are signed locally before private Cloud upload.

Private signing material never needs to be sent to Supabase, R2, Creator Portal, Operations, or browser JavaScript.

## Quality gates

Before release, run:

```powershell
cd D:\ocp-platform\apps\animation-studio\app
npm test
npm run lint
npm run build
```

Also run the Desktop Shell typecheck/tests/build whenever the Electron Studio bridge or packaged resource integration changes.

