import { app, BrowserWindow, dialog, ipcMain, net, Notification, safeStorage, screen, session, shell, type IpcMainInvokeEvent, type Session } from "electron";
import { createHash, randomBytes } from "node:crypto";
import { execFile } from "node:child_process";
import { closeSync, existsSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, rmSync, writeFileSync, writeSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { DEFAULT_SHELL_APPEARANCE, sanitizeShellAppearance, type ShellAppearance } from "../src/contracts/appearance";
import { parseShellIntentArgs, sanitizeShellIntent, shellViews, type ShellIntent, type ShellView } from "../src/contracts/shell-intent";
import { findStoreDeepLinkArg, parseStoreDeepLink, sanitizeStoreDeepLink, type StoreDeepLink } from "../src/contracts/store-deep-link";
import { findInstallHandoffArg, parseInstallHandoff, sanitizeInstallHandoff, type InstallHandoff } from "./install-handoff";
import { characterCatalogEndpoint, fetchCharacterCatalog } from "./character-catalog";
import type { CatalogCharacterVersion } from "../src/contracts/character-updates";
import { openRuntimePackageResponse } from "./cloud-download-transport";
import { CredentialBrokerClient, parseCredentialBrokerLaunch, sanitizeCredentialStoreInput } from "./credential-broker";
import { ChatGPTPlanCoordinator } from "./chatgpt-plan-coordinator";
import { summarizeProtocolInvocation } from "./protocol-invocation-diagnostic";
import { completeOnboarding, DEFAULT_ONBOARDING_STATE, installHandoffShellView, onboardingCompletionReasons, sanitizeOnboardingState, shouldRevealOnboardingShell, type OnboardingState } from "./onboarding-state";
import { startStoreLoopbackHandoffServer, type DesktopAuthHandoff, type StoreLoopbackServer, type StoreSkillUninstall } from "./store-loopback-handoff";
import { startStudioOAuthLoopback, type StudioOAuthLoopback } from "./studio-oauth-loopback";
import { meetingNotesAccountBinding, protectMeetingNotesForRuntime } from "./agent-notes-protected";
import { AgentConsentSessionFence } from "./agent-consent-session";
import { SchedulerMainFence, schedulerDiagnosticLine, type SchedulerContext } from "./agent-scheduler-main";
import { schedulerRequest } from "../src/contracts/agent-scheduler";
import { createDeferredNativeSignOut, resolveDeferredNativeSignOut, type DeferredNativeSignOut } from "./native-signout-deferred";
import {
  classifyNativeReviewDialogResponse, parseNativeApprovalPipeLaunch, runPinnedNativeApprovalLoop,
  type NativeApprovalOffer, type NativeApprovalDecision, type NativeApprovalPreview,
} from "./native-action-review";
import { FileRuntimeBridge, parseRuntimeBridgeLaunch, projectRuntimeSnapshotForView, resolveRuntimeBridgeLaunch, sanitizeRuntimeBridgeCommand, isOwnedPreviewCommand, type PreviewOwner, type RuntimeBridgeCommand, type RuntimeBridgeLaunch, type RuntimeSnapshot } from "./runtime-bridge";
import { resolveWindowPlacement, sanitizeStoredWindowState, type StoredWindowState } from "./window-state";
import { resolveNativeShellView, viewUsesRuntimePreviewMedia, windowMinimums, windowStateFileName, windowTitles, type NativeShellView } from "./window-configuration";
import { CHAT_WARM_RECLAIM_MS, isRuntimeOwnerShutdownLaunch, isWarmShellLaunch, shouldCloseCharactersWindow, shouldKeepWindowWarmOnClose, shouldQuitRuntimeOwnedShell, shouldReclaimWarmWindow, shouldRevealWindowOnAppActivate } from "./window-lifecycle";
import { ownedPreviewLease, type PreviewLease } from "./preview-command-ownership";
import { isCharacterPreviewActive, isChatPresentationActive, isCompanionSuppressionActive, isPetMiniChatActive, shouldSynchronizeChatPresentation } from "./chat-focus-policy";
import { DESKTOP_SHELL_USER_DATA_ENV, resolveDesktopShellUserDataPath } from "./user-data-root";
import {
  resolveStudioDevelopmentUrl,
  resolveStudioIndexPath,
  sanitizeStudioOAuthOpenInput,
  sanitizeStudioPackageSaveInput,
  sanitizeStudioPackageSignInput,
  sanitizeStudioProjectSaveInput,
  sanitizeStudioSigningProvisionInput,
  sanitizeStudioSkillInstallInput,
  sanitizeStudioSkillTestCancelInput,
  sanitizeStudioSkillTestConsentInput,
  sanitizeStudioSkillTestInvokeInput,
  sanitizeStudioSkillTestStartInput,
  type StudioAuthResponse,
  type StudioCloudResponse,
  type StudioDesktopHandoffResult,
  type StudioEnvironment,
  type StudioOAuthBeginResult,
  type StudioOAuthCallbackResult,
  type StudioPresignedUploadResult,
  type StudioRevealResult,
  type StudioRuntimeTestResult,
  type StudioSaveResult,
  type StudioSkillInstallResult,
  type StudioSkillTestResult,
  type StudioSignedPackageResult,
  type StudioSigningIdentity,
  type StudioWorkspaceResult,
} from "./studio-bridge";
import { StudioSkillTestManager, studioSkillTestToolPaths } from "./studio-skill-test";
import {
  createStudioSigningConfiguration,
  resolveStudioSigningConfiguration,
  sanitizeStudioSigningConfiguration,
  signStudioPackageDraft,
  studioSignerExecutablePath,
  studioSigningAvailable,
  studioSigningIdentityFromConfiguration,
} from "./studio-signing";
import {
  resolveStudioNetworkBases,
  sanitizeStudioAuthRequest,
  sanitizeStudioCloudRequest,
  sanitizeStudioPresignedUploadInput,
  studioCloudResponseBodyWithinLimit,
} from "./studio-network";

type ShellWindow = Readonly<{ window: BrowserWindow; view: NativeShellView; intent: ShellIntent; lastNormalBounds: StoredWindowState["bounds"]; createdAtMs: number; warm: boolean }>;
const STORE_LOOPBACK_PORT = 47832;
const STUDIO_OAUTH_LOOPBACK_PORT = 47833;
const GEMINI_API_KEYS_URL = "https://aistudio.google.com/api-keys";
const shellProcessStartedAtMs = Date.now();
let storeLoopbackServer: StoreLoopbackServer | null = null;
let storeBrowserPairingKey: string | null = null;
let devAuthPairingKey: string | null = null;
let devAuthProtocol: { helper: string; args: string[] } | null = null;
const DEV_AUTH_SCHEME = "ocp-dev-auth";
let studioOAuthLoopback: StudioOAuthLoopback | null = null;
const initialWarmLaunch = isWarmShellLaunch(process.argv.slice(1));
const initialRuntimeOwnerShutdown = isRuntimeOwnerShutdownLaunch(process.argv.slice(1));
let warmRevealRequested = !initialWarmLaunch;
let appQuitting = false;
const initialInstallHandoff = findInstallHandoffArg(process.argv.slice(1));
const initialStoreLink = findStoreDeepLinkArg(process.argv.slice(1));
const initialResult = parseShellIntentArgs(process.argv.slice(1));
// Feature-gated, Launcher-issued single-use pipe ONLY. Not reloaded from
// second-instance argv, renderer IPC or untrusted runtime state.
const initialNativeApprovalPipe = parseNativeApprovalPipeLaunch(process.argv.slice(1));
let currentIntent: ShellIntent = initialStoreLink
  ? { view: "characters", source: "command-line" }
  : initialInstallHandoff
    ? { view: "home", source: "command-line" }
    : initialResult.ok
      ? initialResult.value
      : { view: "home", source: "command-line" };
let pendingStoreLink: StoreDeepLink | null = initialStoreLink;
let pendingInstallHandoff: InstallHandoff | null = initialInstallHandoff;
const shellWindows = new Map<NativeShellView, ShellWindow>();
type CharacterUninstallTarget = Readonly<{ packageId: string; version: string }>;
type CharacterUninstallContext = Readonly<{
  target: CharacterUninstallTarget;
  caller: ShellWindow;
  frame: NonNullable<IpcMainInvokeEvent["senderFrame"]>;
  bridge: FileRuntimeBridge;
  epoch: number;
  account: string;
  name: string;
  active: boolean;
}>;
type CharacterUninstallGrant = CharacterUninstallContext & Readonly<{ expiresAt: number; expiresMonotonic: number }>;
let characterUninstallEpoch = 0;
let characterUninstallBusy = false;
let characterUninstallGrant: CharacterUninstallGrant | null = null;
const closingShellWindows = new WeakSet<BrowserWindow>();
const saveTimers = new Map<NativeShellView, NodeJS.Timeout>();
const warmReclaimTimers = new Map<NativeShellView, NodeJS.Timeout>();
let appearance: ShellAppearance = DEFAULT_SHELL_APPEARANCE;
let onboardingState: OnboardingState = DEFAULT_ONBOARDING_STATE;
const initialRuntimeBridge = parseRuntimeBridgeLaunch(process.argv.slice(1));
let runtimeBridgeClient = initialRuntimeBridge ? new FileRuntimeBridge(initialRuntimeBridge) : null;
let runtimeNetworkTransferActive = false;
let runtimeSnapshot: RuntimeSnapshot | null = null;
let pendingNativeSignOut: DeferredNativeSignOut | null = null;
const agentConsentSession = new AgentConsentSessionFence();
const schedulerMainFence = new SchedulerMainFence();
let lastNotifiedUpdateVersion = "";
let lastRuntimeAvailability: "connected" | "unavailable" | null = null;
let runtimeConnectionObserved = false;
let runtimeOwnerExitRequested = false;
let consecutiveRuntimeMisses = 0;
let runtimeConnectedTimingLogged = false;
let lastChatPresentationActive: boolean | null = null;
let previewLease: PreviewLease<BrowserWindow> | null = null;
let previewLeaseGeneration = 0;
// Warm windows stay mounted. Retain only their small, sanitized preview
// commands so returning to a manager reacquires its selection after Runtime
// has released all image/prefetch resources. Never retain a preview payload.
const managerPreviewIntents = new WeakMap<BrowserWindow, Map<string, RuntimeBridgeCommand>>();
let lastChatPresentationSyncAtMs = 0;
let chatPresentationRepairUntilMs = 0;
const CHAT_PRESENTATION_REPAIR_INTERVAL_MS = 100;
const CHAT_PRESENTATION_REPAIR_WINDOW_MS = 750;
let lastPetMiniChatActive: boolean | null = null;
let lastPetMiniChatSyncAtMs = 0;
let petMiniChatRepairUntilMs = 0;
const PET_MINI_CHAT_REPAIR_INTERVAL_MS = 100;
const PET_MINI_CHAT_REPAIR_WINDOW_MS = 750;
let lastCompanionSuppressionActive: boolean | null = null;
let lastCompanionSuppressionSyncAtMs = 0;
let companionSuppressionRepairUntilMs = 0;
const COMPANION_SUPPRESSION_REPAIR_INTERVAL_MS = 100;
const COMPANION_SUPPRESSION_REPAIR_WINDOW_MS = 750;
const initialCredentialBroker = parseCredentialBrokerLaunch(process.argv.slice(1));
let credentialBrokerClient = initialCredentialBroker ? new CredentialBrokerClient(initialCredentialBroker) : null;
let chatGPTPlanCoordinator: ChatGPTPlanCoordinator | null = null;
let studioWindow: BrowserWindow | null = null;
let studioWorkspacePath: string | null = null;
let studioLastOutputPath: string | null = null;
let studioSkillTestManagerInstance: StudioSkillTestManager | null = null;

// Set a stable product identity before creating the single-instance lock so
// taskbar grouping and Windows shell integration never inherit Electron's
// development defaults in the packaged application.
app.setName("คู่หูบนหน้าจอ");
const softwareRenderingRequested = ["1", "true", "yes", "on"].includes(
  String(process.env.OCP_DESKTOP_SHELL_SOFTWARE_RENDERING ?? "").trim().toLowerCase(),
);
if (softwareRenderingRequested) {
  // Godot owns the real-time animated companion. On Qualcomm/Adreno systems
  // Chromium's D3D12 GPU process can contend for the same unified memory and
  // reset while Character Manager preview media is warming. Keep the shell UI
  // on Chromium's software compositor for those devices; video/source assets
  // and Runtime animation remain unchanged.
  app.disableHardwareAcceleration();
  console.info("[DesktopShell] software rendering enabled for GPU stability");
}
// Keep the display/product name localized, but pin Electron's persistent state
// to a stable ASCII path. This avoids branding/locale changes moving user data
// and keeps scripts/tools reliable on Windows PowerShell 5.1.
const appDataRoot = app.getPath("appData");
const userDataRoot = resolveDesktopShellUserDataPath(appDataRoot, process.env[DESKTOP_SHELL_USER_DATA_ENV]);
const stableUserDataPath = userDataRoot.path;
const legacyUserDataCandidates = [
  app.getPath("userData"),
  path.join(appDataRoot, "คู่หูบนหน้าจอ"),
  path.join(appDataRoot, "OCP Desktop"),
  path.join(appDataRoot, "@ocp", "desktop-shell"),
].filter((candidate, index, values) =>
  path.resolve(candidate).toLowerCase() !== path.resolve(stableUserDataPath).toLowerCase()
  && values.findIndex((value) => path.resolve(value).toLowerCase() === path.resolve(candidate).toLowerCase()) === index
);
// A launcher-provided recovery root is deliberately isolated from a legacy
// roaming profile whose ACL or stale SingletonLock is broken.  Do not move
// any old data into it: this must remain a non-destructive recovery path.
if (userDataRoot.source === "default" && !existsSync(stableUserDataPath)) {
  const legacyUserDataPath = legacyUserDataCandidates.find((candidate) => existsSync(candidate));
  if (legacyUserDataPath) {
    try {
      renameSync(legacyUserDataPath, stableUserDataPath);
      console.info(`[DesktopShell] migrated userData ${legacyUserDataPath} -> ${stableUserDataPath}`);
    } catch (error) {
      console.warn("[DesktopShell] userData migration failed; starting with stable OCP profile", error instanceof Error ? error.message : "unknown");
    }
  }
}
// Electron requires an overridden special path to exist before setPath().
mkdirSync(stableUserDataPath, { recursive: true });
if (userDataRoot.source === "launcher") {
  console.info(`[DesktopShell] userData recovery profile=${stableUserDataPath}`);
}
app.setPath("userData", stableUserDataPath);
if (process.platform === "win32" && app.isPackaged) {
  // Packaged builds have a stable installed application identity. In development
  // there is no Start-menu shortcut registered for this explicit AppUserModelID;
  // forcing it makes Windows resolve the taskbar group through a missing app
  // identity and fall back to Electron's atom icon even though the window and
  // OCP-Desktop-Dev.exe both carry the OCP icon. Let Windows derive the dev
  // identity from the branded executable instead.
  app.setAppUserModelId("com.opencompanion.desktop");
}
// ADR-0041 / Release Hardening: protocol registration is owned by the
// installer/launcher, not Electron. The installed handler must be able to start
// Runtime first when OCP is not running, then forward the exact ocp:// URI to
// this Shell. Electron therefore receives deep links but never rewrites the
// Windows association to point directly at OCP.exe. Development registration
// remains explicit and user-scoped via register_ocp_dev_protocol.ps1 -Register.
app.on("open-url", (event, url) => {
  event.preventDefault();
  const installHandoff = parseInstallHandoff(url);
  if (installHandoff) {
    pendingInstallHandoff = installHandoff;
    // Before onboarding state is loaded, keep an install callback on Home.
    // app.whenReady() will correct this to Characters for returning users.
    currentIntent = { view: "home", source: "command-line" };
    if (app.isReady()) routeInstallHandoff(installHandoff);
    return;
  }
  const link = parseStoreDeepLink(url);
  if (!link) return;
  pendingStoreLink = link;
  currentIntent = { view: "characters", source: "command-line" };
  if (app.isReady()) routeStoreLink(link);
});
const hasLock = app.requestSingleInstanceLock({
  intent: currentIntent,
  ...(initialRuntimeBridge ? { runtimeBridge: initialRuntimeBridge } : {}),
  ...(initialInstallHandoff ? { installHandoff: initialInstallHandoff } : {}),
  ...(initialStoreLink ? { storeLink: initialStoreLink } : {}),
});
// requestSingleInstanceLock has already delivered this launch intent to the
// primary process before returning false. Exit synchronously so the secondary
// process cannot continue far enough to initialize Chromium's shared disk
// cache while the primary instance still owns it.
if (!hasLock) app.exit(0);
else if (initialRuntimeOwnerShutdown) app.exit(0);
else console.info(`[DesktopShell] runtime-bridge-launch=${initialRuntimeBridge ? "accepted" : "absent"}`);

function sendReadOnlyNativeApprovalPreview(preview: NativeApprovalPreview | null): void {
  // Display-only broadcast; NO preload/renderer decision entry point exists.
  for (const record of shellWindows.values()) {
    if (!record.window.isDestroyed()) {
      record.window.webContents.send("ocp:native-approval-preview", preview);
    }
  }
}

async function showKernelNativeApprovalDialog(offer: NativeApprovalOffer): Promise<NativeApprovalDecision> {
  if (appQuitting || process.platform !== "win32") return "deny";
  // The immutable request originated from the separately pinned Kernel pipe,
  // never an ipcMain.handle() call. Cancel/default means DENY.
  const hostWindow = shellWindows.get("home")?.window ?? shellWindows.get("chat")?.window;
  const options: Electron.MessageBoxOptions = {
    type: "warning",
    title: "OCP — Trusted Action Review (SIMULATION ONLY)",
    message: "Allow a SIMULATED email send? No email will be delivered.",
    detail: [
      `Action: ${offer.action}  |  Risk: ${offer.risk}`,
      `To: ${offer.target}`,
      `Subject: ${offer.subject}`,
      `Reason: ${offer.reason}`,
      `Task: ${offer.taskId}`,
      `Policy: ${offer.policyVersion}`,
      `Proposal: ${offer.proposalId}`,
      `SHA-256: ${offer.fingerprint}`,
      `Expires: ${offer.expiresAt}`,
    ].join("\n"),
    buttons: ["Deny", "Allow once (mock only)", "Cancel task", "Sign out & deny"],
    defaultId: 0, cancelId: 0, noLink: true,
  };
  const result = hostWindow && !hostWindow.isDestroyed()
    ? await dialog.showMessageBox(hostWindow, options)
    : await dialog.showMessageBox(options);
  // QA diagnostic only; never echo user content or impersonate user consent.
  console.info(`[NativeActionReview] dialog_response_index=${result.response} default_deny=0`);
  const intent = classifyNativeReviewDialogResponse(result.response);
  if (appQuitting) return "deny";
  if (intent.requestSignOut) {
    // Trusted native UX for revocation WHILE the parent-modal dialog is
    // open. Bind the sign-out intent to the exact Runtime owner seen at the
    // moment of the native click. If the command channel is transiently down,
    // snapshot polling retries only for that same owner; a replacement account
    // clears the deferred request instead of being signed out by stale intent.
    const deferred = createDeferredNativeSignOut(runtimeSnapshot?.account);
    agentConsentSession.invalidate();
    invalidateCharacterUninstallConsent();
    if (deferred) {
      pendingNativeSignOut = deferred;
      serviceDeferredNativeSignOut();
    } else {
      console.warn("[NativeActionReview] native-signout-owner-unavailable; consent-denied");
    }
  }
  return intent.choice;
}

function windowStatePath(view: NativeShellView): string { return path.join(app.getPath("userData"), windowStateFileName(view)); }
function appearancePath(): string { return path.join(app.getPath("userData"), "desktop-shell-appearance.json"); }
function onboardingPath(): string { return path.join(app.getPath("userData"), "desktop-shell-onboarding.json"); }
function studioDesktopStatePath(): string { return path.join(app.getPath("userData"), "desktop-studio-state.json"); }
function shellIconPath(): string {
  return app.isPackaged
    ? path.join(process.resourcesPath, "assets", "ocp.ico")
    : path.resolve(__dirname, "../../../desktop-runtime/godot/assets/icons/ocp.ico");
}
function resolveStoreUrl(): string | null {
  const raw = process.env.OCP_STORE_URL?.trim();
  if (!raw || raw.length > 2_048) return null;
  try {
    const url = new URL(raw);
    const localHttp = url.protocol === "http:" && (url.hostname === "127.0.0.1" || url.hostname === "localhost");
    if (url.protocol !== "https:" && !localHttp) return null;
    if (url.username || url.password) return null;
    return url.toString();
  } catch { return null; }
}
const storeUrl = resolveStoreUrl();
function readJson(filePath: string): unknown { try { return existsSync(filePath) ? JSON.parse(readFileSync(filePath, "utf8")) : null; } catch { return null; } }
function writeJsonAtomically(filePath: string, value: unknown): void {
  const temporaryPath = `${filePath}.tmp`;
  try { mkdirSync(path.dirname(filePath), { recursive: true }); writeFileSync(temporaryPath, JSON.stringify(value), { encoding: "utf8", mode: 0o600 }); renameSync(temporaryPath, filePath); }
  catch (error) { console.warn("[DesktopShell] state-write-failed", error instanceof Error ? error.message : "unknown"); }
}
function readStudioDesktopState(): void {
  const raw = readJson(studioDesktopStatePath());
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return;
  const source = raw as Record<string, unknown>;
  const workspace = typeof source.workspacePath === "string" && source.workspacePath.length <= 4_096 && path.isAbsolute(source.workspacePath)
    ? path.normalize(source.workspacePath)
    : null;
  studioWorkspacePath = workspace && existsSync(workspace) ? workspace : null;

  const output = typeof source.lastOutputPath === "string" && source.lastOutputPath.length <= 4_096 && path.isAbsolute(source.lastOutputPath)
    ? path.normalize(source.lastOutputPath)
    : null;
  if (!studioWorkspacePath || !output || path.extname(output).toLowerCase() !== ".ocp") {
    studioLastOutputPath = null;
    return;
  }
  const relative = path.relative(studioWorkspacePath, output);
  studioLastOutputPath = relative && !relative.startsWith("..") && !path.isAbsolute(relative) && existsSync(output)
    ? output
    : null;
}
function persistStudioDesktopState(): void {
  writeJsonAtomically(studioDesktopStatePath(), {
    workspacePath: studioWorkspacePath,
    lastOutputPath: studioLastOutputPath,
  });
}
function studioNetworkBases() {
  return resolveStudioNetworkBases(
    app.isPackaged && process.defaultApp !== true,
    process.env.OCP_STUDIO_CLOUD_API_URL,
    process.env.OCP_STUDIO_SUPABASE_URL,
  );
}
function studioCloudApiBase(): URL { return studioNetworkBases().cloud; }
function studioSupabaseAuthBase(): URL { return studioNetworkBases().auth; }
let studioCloudSessionPromise: Promise<Session> | null = null;
function studioCloudSession(): Promise<Session> {
  if (studioCloudSessionPromise !== null) return studioCloudSessionPromise;
  studioCloudSessionPromise = (async () => {
    const cloudSession = session.fromPartition("persist:ocp-studio");
    // Studio Cloud must use Chromium's system-proxy aware network stack. Node's
    // global fetch resolves DNS directly and fails on corporate networks where
    // Internet hostnames are intentionally resolved by the proxy instead.
    await cloudSession.setProxy({ mode: "system" });
    try {
      const proxy = await cloudSession.resolveProxy(studioCloudApiBase().toString());
      console.log(`[OCP Studio Cloud] network proxy: ${proxy || "DIRECT"}`);
    } catch (reason) {
      console.warn("[OCP Studio Cloud] unable to resolve system proxy", reason);
    }
    return cloudSession;
  })().catch((reason) => {
    studioCloudSessionPromise = null;
    throw reason;
  });
  return studioCloudSessionPromise;
}

async function requestStudioDesktopHandoffFromRuntime(): Promise<StudioDesktopHandoffResult> {
  if (!runtimeBridgeClient) {
    return { status: "runtime-unavailable", error: "OCP Runtime is unavailable." };
  }
  // Read the bridge directly instead of trusting only the asynchronously
  // projected global snapshot. This avoids the same startup race that once
  // affected Store -> Desktop sign-in.
  const currentSnapshot = runtimeBridgeClient.readSnapshot() ?? runtimeSnapshot;
  if (currentSnapshot?.account?.signedIn !== true) {
    return { status: "signed-out", error: "OCP Desktop account is signed out." };
  }

  let requestId: string;
  try {
    requestId = runtimeBridgeClient.submitSystemStudioAuthHandoffRequest();
  } catch {
    return { status: "failed", error: "Could not request a Studio auth handoff from OCP Runtime." };
  }

  const deadline = Date.now() + 12_000;
  while (Date.now() < deadline) {
    const handoff = runtimeBridgeClient.takeSystemStudioAuthHandoffResult(requestId);
    if (handoff) {
      // The Desktop broker forwards only the one-time grant. It never redeems
      // the grant into access/refresh tokens on behalf of the Studio renderer.
      // Animation Studio consumes this grant through Supabase Auth inside its
      // own persist:ocp-studio partition, creating an independent session.
      return { status: "succeeded", grant: handoff.grant };
    }

    const snapshot = runtimeBridgeClient.readSnapshot();
    const result = snapshot?.commandResults.find((item) => item.id === requestId);
    if (result?.status === "failed") {
      return { status: "failed", error: result.errorCode || "OCP Runtime could not create a Studio auth handoff." };
    }
    await new Promise((resolve) => setTimeout(resolve, 75));
  }
  return { status: "failed", error: "Timed out waiting for the OCP Desktop auth handoff." };
}

function uploadStudioPresignedBytes(cloudSession: Session, url: string, bytes: Uint8Array): Promise<number> {
  return new Promise((resolve, reject) => {
    const request = net.request({
      method: "PUT",
      url,
      session: cloudSession,
      redirect: "error",
    });
    request.setHeader("content-type", "application/octet-stream");
    const timeout = setTimeout(() => {
      request.abort();
      reject(new Error("Studio presigned upload timed out"));
    }, 120_000);
    let settled = false;
    const fail = (reason: unknown) => {
      if (settled) return;
      settled = true;
      clearTimeout(timeout);
      reject(reason instanceof Error ? reason : new Error(String(reason)));
    };
    request.once("error", fail);
    request.once("response", (response) => {
      response.on("data", () => undefined);
      response.once("error", fail);
      response.once("end", () => {
        if (settled) return;
        settled = true;
        clearTimeout(timeout);
        resolve(response.statusCode);
      });
    });
    // Electron forbids applications from setting Content-Length explicitly.
    // Passing the complete Buffer to end() lets Chromium frame the request while
    // avoiding the large-body reset observed with Session.fetch on R2 PUTs.
    request.end(Buffer.from(bytes));
  });
}

async function serviceRuntimeNetworkTransfer(): Promise<void> {
  const bridge = runtimeBridgeClient;
  if (!bridge || runtimeNetworkTransferActive || !bridge.isCommandChannelLive()) return;
  const request = bridge.claimNetworkTransferRequest();
  if (!request) return;
  runtimeNetworkTransferActive = true;
  const temporary = `${request.outputPath}.tmp`;
  const maxBytes = 128 * 1024 * 1024;
  let fileDescriptor: number | null = null;
  try {
    const cloudSession = await studioCloudSession();
    const { response, transport } = await openRuntimePackageResponse(
      request.url, cloudSession, AbortSignal.timeout(10 * 60_000),
    );
    console.info(`[DesktopCloudDownload] transport=${transport} id=${request.id}`);
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    if (!response.body) throw new Error("download-body-missing");
    const declaredLength = Number(response.headers.get("content-length") ?? "0");
    if (Number.isFinite(declaredLength) && declaredLength > maxBytes) throw new Error("download-size-out-of-range");

    rmSync(temporary, { force: true });
    fileDescriptor = openSync(temporary, "w", 0o600);
    const reader = response.body.getReader();
    let totalBytes = 0;
    let lastProgressAtMs = Date.now();
    let lastUiProgressAtMs = 0;
    const progressPath = `${request.outputPath}.progress.json`;
    const reportProgress = (bytes: number): void => {
      try {
        writeFileSync(`${progressPath}.tmp`, JSON.stringify({ bytes, totalBytes: Number.isSafeInteger(declaredLength) && declaredLength > 0 && !response.headers.get("content-encoding") ? declaredLength : 0 }), { encoding: "utf8", mode: 0o600 });
        renameSync(`${progressPath}.tmp`, progressPath);
      } catch { /* telemetry must never interrupt the authenticated transfer */ }
    };
    reportProgress(0);
    let nextProgressBytes = 5 * 1024 * 1024;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (!value || value.byteLength === 0) continue;
        totalBytes += value.byteLength;
        if (totalBytes > maxBytes) throw new Error("download-size-out-of-range");
        const chunk = Buffer.from(value.buffer, value.byteOffset, value.byteLength);
        let offset = 0;
        while (offset < chunk.length) {
          offset += writeSync(fileDescriptor, chunk, offset, chunk.length - offset);
        }
        const now = Date.now();
        if (now - lastUiProgressAtMs >= 500) {
          reportProgress(totalBytes);
          lastUiProgressAtMs = now;
        }
        if (totalBytes >= nextProgressBytes || now - lastProgressAtMs >= 10_000) {
          console.info(`[DesktopCloudDownload] progress id=${request.id} bytes=${totalBytes}`);
          lastProgressAtMs = now;
          nextProgressBytes = totalBytes + 5 * 1024 * 1024;
        }
      }
    } finally {
      reader.releaseLock();
    }
    if (totalBytes < 1) throw new Error("download-size-out-of-range");
    fsyncSync(fileDescriptor);
    closeSync(fileDescriptor);
    fileDescriptor = null;
    renameSync(temporary, request.outputPath);
    bridge.completeNetworkTransfer(request, { status: "succeeded", bytes: totalBytes });
    console.info(`[DesktopCloudDownload] completed id=${request.id} bytes=${totalBytes}`);
  } catch (reason) {
    if (fileDescriptor !== null) {
      try { closeSync(fileDescriptor); } catch { /* already closed */ }
      fileDescriptor = null;
    }
    rmSync(temporary, { force: true });
    rmSync(request.outputPath, { force: true });
    bridge.completeNetworkTransfer(request, {
      status: "failed",
      error: reason instanceof Error ? reason.message : "network-transfer-failed",
    });
    console.warn(`[DesktopCloudDownload] failed id=${request.id}`, reason);
  } finally {
    try { rmSync(`${request.outputPath}.progress.json`, { force: true }); rmSync(`${request.outputPath}.progress.json.tmp`, { force: true }); } catch { /* optional telemetry */ }
    runtimeNetworkTransferActive = false;
  }
}

function studioSignerPath(): string {
  // The renamed OCP development Electron executable reports app.isPackaged=true
  // even though process.defaultApp remains true. Keep the signer resolution on
  // the source-tree path in that case, matching studioIndexPath().
  return studioSignerExecutablePath({
    packaged: app.isPackaged && process.defaultApp !== true,
    resourcesPath: process.resourcesPath,
    dirname: __dirname,
    arch: process.arch,
    devCargoTargetDir: process.defaultApp === true ? process.env.CARGO_TARGET_DIR : undefined,
  });
}
function studioSigningSecretPath(): string {
  return path.join(app.getPath("userData"), "studio", "creator-signing.json");
}
type StudioSigningStore = Readonly<{
  activePublisherId: string | null;
  configurations: ReadonlyArray<ReturnType<typeof createStudioSigningConfiguration>>;
}>;
function readProtectedStudioSigningStore(): StudioSigningStore {
  const raw = readJson(studioSigningSecretPath());
  if (typeof raw !== "object" || raw === null || Array.isArray(raw) || !safeStorage.isEncryptionAvailable()) {
    return { activePublisherId: null, configurations: [] };
  }
  const source = raw as Record<string, unknown>;
  if (typeof source.ciphertext !== "string" || (source.version !== 1 && source.version !== 2)) {
    return { activePublisherId: null, configurations: [] };
  }
  try {
    const plaintext = safeStorage.decryptString(Buffer.from(source.ciphertext, "base64"));
    const parsed = JSON.parse(plaintext) as unknown;
    if (source.version === 1) {
      const configuration = sanitizeStudioSigningConfiguration(parsed);
      return configuration
        ? { activePublisherId: configuration.publisherId, configurations: [configuration] }
        : { activePublisherId: null, configurations: [] };
    }
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return { activePublisherId: null, configurations: [] };
    }
    const store = parsed as Record<string, unknown>;
    const rawConfigurations = Array.isArray(store.configurations) ? store.configurations : [];
    const configurations = rawConfigurations
      .map((candidate) => sanitizeStudioSigningConfiguration(candidate))
      .filter((candidate): candidate is ReturnType<typeof createStudioSigningConfiguration> => candidate !== null);
    const requestedActive = typeof store.activePublisherId === "string" ? store.activePublisherId.trim().toLowerCase() : "";
    const activePublisherId = configurations.some((item) => item.publisherId === requestedActive)
      ? requestedActive
      : configurations[0]?.publisherId ?? null;
    return { activePublisherId, configurations };
  } catch (error) {
    console.warn("[OCP Studio] protected signing identities could not be read", error instanceof Error ? error.message : "unknown");
    return { activePublisherId: null, configurations: [] };
  }
}
function writeProtectedStudioSigningStore(store: StudioSigningStore): void {
  if (!safeStorage.isEncryptionAvailable()) throw new Error("Windows protected storage is unavailable for Creator signing");
  const ciphertext = safeStorage.encryptString(JSON.stringify(store)).toString("base64");
  writeJsonAtomically(studioSigningSecretPath(), { version: 2, ciphertext });
}
function studioSigningConfigurationForDesktop(publisherId: string | null = null) {
  const store = readProtectedStudioSigningStore();
  const selectedPublisherId = publisherId?.trim().toLowerCase() || store.activePublisherId;
  const protectedConfiguration = selectedPublisherId
    ? store.configurations.find((item) => item.publisherId === selectedPublisherId) ?? null
    : null;
  if (protectedConfiguration) return protectedConfiguration;
  if (store.configurations.length > 0) return store.configurations[0];
  return resolveStudioSigningConfiguration(process.env, null);
}
function provisionStudioSigningIdentity(publisherId: string): StudioSigningIdentity {
  const normalizedPublisherId = publisherId.trim().toLowerCase();
  const store = readProtectedStudioSigningStore();
  const existing = store.configurations.find((item) => item.publisherId === normalizedPublisherId);
  if (existing) {
    if (store.activePublisherId !== normalizedPublisherId) {
      writeProtectedStudioSigningStore({ ...store, activePublisherId: normalizedPublisherId });
    }
    return studioSigningIdentityFromConfiguration(existing);
  }
  const configuration = createStudioSigningConfiguration(normalizedPublisherId);
  writeProtectedStudioSigningStore({
    activePublisherId: normalizedPublisherId,
    configurations: [...store.configurations, configuration],
  });
  return studioSigningIdentityFromConfiguration(configuration);
}
function studioPublicSigningIdentity(): StudioSigningIdentity | null {
  const configuration = studioSigningConfigurationForDesktop();
  const signerPath = studioSignerPath();
  if (!studioSigningAvailable(configuration, signerPath) || !configuration) return null;
  return studioSigningIdentityFromConfiguration(configuration);
}
function studioSkillTestManager(): StudioSkillTestManager {
  if (studioSkillTestManagerInstance) return studioSkillTestManagerInstance;
  const tools = studioSkillTestToolPaths({
    packaged: app.isPackaged && process.defaultApp !== true,
    resourcesPath: process.resourcesPath,
    dirname: __dirname,
    arch: process.arch,
  });
  const temporaryRoot = path.join(app.getPath("temp"), "ocp-studio-skill-tests");
  mkdirSync(temporaryRoot, { recursive: true, mode: 0o700 });
  studioSkillTestManagerInstance = new StudioSkillTestManager(temporaryRoot, tools);
  return studioSkillTestManagerInstance;
}
function studioEnvironment(): StudioEnvironment {
  const identity = studioPublicSigningIdentity();
  return {
    host: "ocp-desktop",
    workspaceName: studioWorkspacePath ? path.basename(studioWorkspacePath) : null,
    hasLastOutput: Boolean(studioLastOutputPath && existsSync(studioLastOutputPath)),
    runtimeAvailable: runtimeBridgeClient?.isCommandChannelLive() === true,
    skillTestAvailable: studioSkillTestManager().available(),
    signingAvailable: identity !== null,
    signingPublisherId: identity?.publisherId ?? null,
  };
}
function rendererDevelopmentUrl(family: "shell" | "studio"): string | null {
  // Electron's native defaultApp flag identifies the source-tree launcher even
  // when the development executable is renamed. Environment alone grants no trust.
  if (process.defaultApp !== true) return null;
  const raw = family === "shell" ? process.env.OCP_SHELL_DEV_URL : process.env.OCP_STUDIO_DEV_URL;
  const resolved = resolveStudioDevelopmentUrl(raw);
  if (!resolved) return null;
  const url = new URL(resolved);
  const port = family === "shell" ? "5173" : "5174";
  if (url.port !== port || url.pathname !== "/" || url.search || url.hash) return null;
  return url.href;
}

function shellIndexPath(): string {
  return path.join(__dirname, "../../dist-renderer/index.html");
}

function sameRendererDocument(actual: string, expected: string): boolean {
  try {
    const url = new URL(actual);
    const target = new URL(expected);
    // A fragment is same-document navigation; origin, path, credentials and
    // query must otherwise match the exact approved entry document.
    url.hash = "";
    target.hash = "";
    return url.href === target.href;
  } catch { return false; }
}

function trustedRendererFrame(event: IpcMainInvokeEvent, family: "shell" | "studio"): boolean {
  try {
    const frame = event.senderFrame;
    if (!frame || frame !== event.sender.mainFrame || frame.parent !== null) return false;
    const localIndex = family === "shell" ? shellIndexPath() : studioIndexPath();
    if (sameRendererDocument(frame.url, pathToFileURL(localIndex).href)) return true;
    const dev = rendererDevelopmentUrl(family);
    return dev !== null && sameRendererDocument(frame.url, dev);
  } catch { return false; } // Detached/destroyed frames and malformed URLs fail closed.
}

function installRendererFramingPolicy(window: BrowserWindow, family: "shell" | "studio"): void {
  const document = pathToFileURL(family === "shell" ? shellIndexPath() : studioIndexPath()).href;
  const development = rendererDevelopmentUrl(family);
  // Sessions are separate for Shell and Studio. Electron uses the most recently
  // registered listener per event; every Shell window installs the same policy.
  // Apply to the entry document even when requested as a subframe, not only to
  // the intended top-level window. Preserve all existing response CSP policies.
  window.webContents.session.webRequest.onHeadersReceived((details, callback) => {
    const headers = { ...details.responseHeaders };
    if (sameRendererDocument(details.url, document) || (development !== null && sameRendererDocument(details.url, development))) {
      const key = Object.keys(headers).find((name) => name.toLowerCase() === "content-security-policy") ?? "Content-Security-Policy";
      headers[key] = [...(headers[key] ?? []), "frame-ancestors 'none'"];
    }
    callback({ responseHeaders: headers });
  });
}

function invalidateCharacterUninstallConsent(): void {
  characterUninstallEpoch++;
  characterUninstallGrant = null;
}

function characterUninstallAccount(snapshot: RuntimeSnapshot): string {
  return JSON.stringify([snapshot.account?.signedIn === true, snapshot.account?.userId ?? "", snapshot.account?.deviceId ?? "", snapshot.schedulerContext?.generation ?? null]);
}

async function characterUninstallContext(event: IpcMainInvokeEvent, target: CharacterUninstallTarget, epoch: number): Promise<CharacterUninstallContext | null> {
  const caller = senderWindow(event);
  const frame = event.senderFrame;
  const bridge = runtimeBridgeClient;
  if (!caller || caller.view !== "characters" || !frame || !bridge || !bridge.isCommandChannelLive() || epoch !== characterUninstallEpoch) return null;
  // Unlike the renderer/UI cache, this existing bridge method reads a fresh,
  // producer-lease-verified heartbeat and never returns last-good inventory.
  const snapshot = await bridge.readSchedulerSnapshot();
  if (!snapshot || snapshot.status !== "connected" || epoch !== characterUninstallEpoch ||
      runtimeBridgeClient !== bridge || !bridge.isCommandChannelLive() ||
      senderWindow(event) !== caller || event.senderFrame !== frame || event.sender.mainFrame !== frame) return null;
  const matches = snapshot.characters.filter(row => row.packageId === target.packageId && row.version === target.version);
  if (matches.length !== 1 || !matches[0].name.trim()) return null;
  return { target, caller, frame, bridge, epoch, account: characterUninstallAccount(snapshot), name: matches[0].name, active: matches[0].active };
}

function sameCharacterUninstallContext(a: CharacterUninstallContext, b: CharacterUninstallContext | null): boolean {
  return b !== null && a.epoch === b.epoch && a.caller === b.caller && a.frame === b.frame &&
    a.bridge === b.bridge && a.account === b.account && a.target.packageId === b.target.packageId &&
    a.target.version === b.target.version && a.name === b.name && a.active === b.active;
}

function characterUninstallGrantFresh(grant: CharacterUninstallGrant): boolean {
  return grant.epoch === characterUninstallEpoch && Date.now() < grant.expiresAt && performance.now() < grant.expiresMonotonic;
}

function trustedStudioSender(event: IpcMainInvokeEvent): boolean {
  return Boolean(studioWindow && !studioWindow.isDestroyed() && studioWindow.webContents === event.sender && trustedRendererFrame(event, "studio"));
}

async function waitForRuntimeCommandResult(requestId: string, type: string, timeoutMs = 15_000): Promise<{ status: string; errorCode: string } | null> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const snapshot = runtimeBridgeClient?.readSnapshot();
    const result = snapshot?.commandResults.find((item) => item.id === requestId && item.type === type);
    if (result) return { status: result.status, errorCode: result.errorCode };
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return null;
}

async function chooseStudioWorkspace(): Promise<StudioWorkspaceResult> {
  if (!studioWindow || studioWindow.isDestroyed()) return { status: "cancelled" };
  const result = await dialog.showOpenDialog(studioWindow, {
    title: "Choose OCP Studio Workspace",
    defaultPath: studioWorkspacePath ?? undefined,
    properties: ["openDirectory"],
  });
  if (result.canceled || result.filePaths.length !== 1) return { status: "cancelled" };
  const selected = path.normalize(result.filePaths[0]);
  if (!path.isAbsolute(selected) || selected.length > 4_096 || !existsSync(selected)) return { status: "cancelled" };
  studioWorkspacePath = selected;
  if (studioLastOutputPath) {
    const relative = path.relative(selected, studioLastOutputPath);
    if (!relative || relative.startsWith("..") || path.isAbsolute(relative)) studioLastOutputPath = null;
  }
  persistStudioDesktopState();
  return { status: "selected", workspaceName: path.basename(selected) };
}
async function ensureStudioWorkspace(): Promise<string | null> {
  if (studioWorkspacePath && existsSync(studioWorkspacePath)) return studioWorkspacePath;
  const result = await chooseStudioWorkspace();
  return result.status === "selected" ? studioWorkspacePath : null;
}
function installHandoffStatusPath(): string { return path.join(app.getPath("userData"), "desktop-shell-install-handoff-status.json"); }
function protocolInvocationStatusPath(): string { return path.join(app.getPath("userData"), "desktop-shell-protocol-invocation-status.json"); }
function recordInstallHandoffStatus(stage: string, handoff: InstallHandoff, extra: Record<string, unknown> = {}): void {
  writeJsonAtomically(installHandoffStatusPath(), {
    observedAt: new Date().toISOString(),
    stage,
    packageId: handoff.packageId,
    version: handoff.version,
    runtimeBridgeAttached: runtimeBridgeClient !== null,
    ...extra,
  });
}
function readWindowState(view: NativeShellView): StoredWindowState | null { return sanitizeStoredWindowState(readJson(windowStatePath(view))); }
function flushWindowState(view: NativeShellView): void {
  const record = shellWindows.get(view); if (!record) return;
  writeJsonAtomically(windowStatePath(view), { bounds: record.lastNormalBounds, maximized: record.window.isMaximized() } satisfies StoredWindowState);
}
function isPetMiniChatIntent(intent: ShellIntent): boolean {
  return intent.view === "chat" && intent.source === "hover-menu";
}

function compactChatBounds(bounds: Readonly<{ x: number; y: number; width: number; height: number }>): Readonly<{ x: number; y: number; width: number; height: number }> {
  return { ...bounds, width: 560, height: 300 };
}

function scheduleWindowStateSave(view: NativeShellView): void {
  const record = shellWindows.get(view);
  if (!record || isPetMiniChatIntent(record.intent) || record.window.isMaximized() || record.window.isMinimized()) return;
  shellWindows.set(view, { ...record, lastNormalBounds: record.window.getBounds() });
  const existing = saveTimers.get(view); if (existing) clearTimeout(existing);
  saveTimers.set(view, setTimeout(() => flushWindowState(view), 180));
}

function clearWarmReclaim(view: NativeShellView): void {
  const existing = warmReclaimTimers.get(view);
  if (existing) clearTimeout(existing);
  warmReclaimTimers.delete(view);
}

function scheduleWarmReclaim(record: ShellWindow): void {
  clearWarmReclaim(record.view);
  if (!shouldReclaimWarmWindow(
    runtimeBridgeClient !== null,
    appQuitting,
    record.view,
    record.warm,
    record.window.isVisible(),
  )) return;

  const targetWindow = record.window;
  warmReclaimTimers.set(record.view, setTimeout(() => {
    warmReclaimTimers.delete(record.view);
    const latest = shellWindows.get(record.view);
    if (!latest || latest.window !== targetWindow || latest.window.isDestroyed()) return;
    if (!shouldReclaimWarmWindow(
      runtimeBridgeClient !== null,
      appQuitting,
      latest.view,
      latest.warm,
      latest.window.isVisible(),
    )) return;
    console.info(`[DesktopShellMemory] reclaim-warm view=${latest.view} hidden_ms=${CHAT_WARM_RECLAIM_MS}`);
    latest.window.destroy();
  }, CHAT_WARM_RECLAIM_MS));
}

function senderWindow(event: IpcMainInvokeEvent): ShellWindow | undefined { return [...shellWindows.values()].find((record) => !record.window.isDestroyed() && record.window.webContents === event.sender && trustedRendererFrame(event, "shell")); }

function shellCompanionSuppressionRequired(excludingView?: NativeShellView): boolean {
  return (["home", "characters"] as const).some((view) => {
    if (view === excludingView) return false;
    const record = shellWindows.get(view);
    return Boolean(record && isCompanionSuppressionActive({
      view: record.view,
      visible: record.window.isVisible(),
      focused: record.window.isFocused(),
      minimized: record.window.isMinimized(),
    }));
  });
}

function releaseChatPresentationFastPath(): void {
  if (!runtimeBridgeClient) return;
  const nowMs = Date.now();
  try {
    // Close must release native ownership immediately, independent of Chat turn,
    // preview, or Runtime snapshot cadence. Runtime acknowledgement/self-heal
    // still runs through syncChatPresentation().
    runtimeBridgeClient.submitSystemChatVisibility(false);
    runtimeBridgeClient.submitSystemPetMiniChat(false);
    lastChatPresentationActive = false;
    lastChatPresentationSyncAtMs = nowMs;
    chatPresentationRepairUntilMs = nowMs + CHAT_PRESENTATION_REPAIR_WINDOW_MS;
    lastPetMiniChatActive = false;
    lastPetMiniChatSyncAtMs = nowMs;
    petMiniChatRepairUntilMs = nowMs + PET_MINI_CHAT_REPAIR_WINDOW_MS;
  } catch {
    console.warn("[DesktopShell] chat-close-fast-path-failed");
  }
}

function rememberManagerPreview(window: BrowserWindow, command: RuntimeBridgeCommand, active: boolean): void {
  if (command.type === "character.preview.open") {
    managerPreviewIntents.set(window, new Map([["open", command]]));
    return;
  }
  const intent = managerPreviewIntents.get(window);
  if (!intent) return;
  const opened = intent.get("open");
  if ("packageId" in command && (!opened || !("packageId" in opened) || !("version" in command) || !("version" in opened) || command.packageId !== opened.packageId || command.version !== opened.version)) return;
  if (command.type === "character.preview.close") {
    managerPreviewIntents.delete(window);
    return;
  }
  if (!active) return;
  const key = command.type === "character.preview.play" || command.type === "character.preview.pause" ? "playback"
    : command.type === "effect-pack.preview-tune" ? command.type + ":" + command.slot : command.type;
  intent.set(key, command);
}

function syncPreviewOwner(owner: PreviewOwner, window: BrowserWindow | null): void {
  if (!runtimeBridgeClient) return;
  if (previewLease?.owner === owner && previewLease.window === window) return;
  const generation = Math.max(previewLeaseGeneration + 1, Date.now() * 1000);
  previewLeaseGeneration = generation;
  try {
    runtimeBridgeClient.submitSystemPreviewOwner(owner, generation);
    previewLease = { owner, window, generation };
    if (owner === "characters" && window) {
      const intent = managerPreviewIntents.get(window);
      if (intent) {
        for (const key of ["open", "character.preview.select", "character.preview.thumbnail-page", "character.preview.set-loop", "character.preview.set-speed", "playback", "effect-pack.preview-rank", "effect-pack.preview", "effect-pack.preview-tune:bodyAura", "effect-pack.preview-tune:groundRune", "effect-pack.preview-tune:levelUpBurst"]) {
          const command = intent.get(key);
          if (command) runtimeBridgeClient.submitSystemPreviewCommand(owner, generation, command);
        }
      }
    }
    console.info(`[DesktopShellPreviewOwner] owner=${owner} generation=${generation}`);
  } catch {
    previewLease = null;
    console.warn("[DesktopShell] preview-owner-sync-failed");
  }
}

function syncChatPresentation(): void {
  const characters = shellWindows.get("characters");
  const record = shellWindows.get("chat");
  const petMiniChatActive = Boolean(record && !record.window.isDestroyed() && isPetMiniChatActive({
    view: record.view,
    visible: record.window.isVisible(),
    focused: record.window.isFocused(),
    minimized: record.window.isMinimized(),
  }, isPetMiniChatIntent(record.intent), closingShellWindows.has(record.window)));
  // External focus changes must not destroy a visible Manager preview. Keep
  // one authenticated owner; foreground full Chat still takes the channel,
  // and retains it during external focus loss until the Manager is focused.
  const chatClaimsPreview = Boolean(record && !record.window.isDestroyed() && !petMiniChatActive
    && !closingShellWindows.has(record.window) && record.window.isVisible() && !record.window.isMinimized()
    && (record.window.isFocused() || (previewLease?.owner === "chat" && previewLease.window === record.window)));
  const characterPreviewActive = Boolean(characters && !characters.window.isDestroyed() && !closingShellWindows.has(characters.window) && isCharacterPreviewActive({
    view: characters.view,
    visible: characters.window.isVisible(),
    focused: characters.window.isFocused(),
    minimized: characters.window.isMinimized(),
  }, chatClaimsPreview));
  const active = record && !record.window.isDestroyed() && !petMiniChatActive ? isChatPresentationActive({
    view: record.view,
    visible: record.window.isVisible(),
    focused: record.window.isFocused(),
    minimized: record.window.isMinimized(),
  }, characterPreviewActive, closingShellWindows.has(record.window)) : false;
  if (!runtimeBridgeClient) return;
  // One authoritative owner, independent of the broader Settings suppression.
  syncPreviewOwner(characterPreviewActive ? "characters" : active ? "chat" : "none",
    characterPreviewActive ? characters!.window : active ? record!.window : null);
  const nowMs = Date.now();
  const runtimeOwner = runtimeSnapshot?.chat.presentation?.owner;
  const chatPresentationChanged = lastChatPresentationActive !== active;
  if (chatPresentationChanged) chatPresentationRepairUntilMs = nowMs + CHAT_PRESENTATION_REPAIR_WINDOW_MS;
  const chatRepairDue = nowMs < chatPresentationRepairUntilMs
    && shouldSynchronizeChatPresentation(
      active,
      lastChatPresentationActive,
      runtimeOwner,
      nowMs,
      lastChatPresentationSyncAtMs,
      CHAT_PRESENTATION_REPAIR_INTERVAL_MS,
    );
  if (chatPresentationChanged || chatRepairDue) {
    try {
      runtimeBridgeClient.submitSystemChatVisibility(active);
      lastChatPresentationActive = active;
      lastChatPresentationSyncAtMs = nowMs;
    } catch {
      console.warn("[DesktopShell] chat-presentation-sync-failed");
    }
  }
  if (runtimeOwner !== undefined && (runtimeOwner === "chat") === active) {
    chatPresentationRepairUntilMs = 0;
  }

  // Pet Mini Chat deliberately does not claim Chat preview ownership. The
  // native companion stays visible and remains the animation/bubble surface;
  // Runtime only pauses autonomous locomotion while the compact conversation
  // is open. Keep this separate from Full Chat's inline companion ownership.
  const petMiniChanged = lastPetMiniChatActive !== petMiniChatActive;
  if (petMiniChanged) petMiniChatRepairUntilMs = nowMs + PET_MINI_CHAT_REPAIR_WINDOW_MS;
  const petMiniRepairDue = nowMs < petMiniChatRepairUntilMs
    && nowMs - lastPetMiniChatSyncAtMs >= PET_MINI_CHAT_REPAIR_INTERVAL_MS;
  if (petMiniChanged || petMiniRepairDue) {
    try {
      runtimeBridgeClient.submitSystemPetMiniChat(petMiniChatActive);
      lastPetMiniChatActive = petMiniChatActive;
      lastPetMiniChatSyncAtMs = nowMs;
    } catch {
      console.warn("[DesktopShell] pet-mini-chat-sync-failed");
    }
  }

  // Home/Settings and Character Manager are full shell safe-zones. Character
  // Manager owns an isolated inline preview, so the native companion stays hidden
  // while the manager is visible and is restored with the newly active character
  // as soon as the surface closes or minimizes.
  const suppressCompanion = shellCompanionSuppressionRequired();
  // System visibility commands cross an atomic file bridge. Send a short,
  // bounded repair burst after each state transition so a delayed/missed write
  // cannot leave the native companion hidden for minutes. Do not keep polling
  // forever while Desktop is idle.
  const suppressionChanged = lastCompanionSuppressionActive !== suppressCompanion;
  if (suppressionChanged) companionSuppressionRepairUntilMs = nowMs + COMPANION_SUPPRESSION_REPAIR_WINDOW_MS;
  const suppressionRepairDue = nowMs < companionSuppressionRepairUntilMs
    && nowMs - lastCompanionSuppressionSyncAtMs >= COMPANION_SUPPRESSION_REPAIR_INTERVAL_MS;
  if (suppressionChanged || suppressionRepairDue) {
    try {
      runtimeBridgeClient.submitSystemCompanionSuppression(suppressCompanion);
      lastCompanionSuppressionActive = suppressCompanion;
      lastCompanionSuppressionSyncAtMs = nowMs;
    } catch {
      console.warn("[DesktopShell] companion-suppression-sync-failed");
    }
  }
}
function sendIntent(record: ShellWindow, intent: ShellIntent): void {
  const deliver = (): void => record.window.webContents.send("ocp:shell-intent", intent);
  if (record.window.webContents.isLoadingMainFrame()) record.window.webContents.once("did-finish-load", deliver); else deliver();
}
function sendStoreLink(record: ShellWindow, link: StoreDeepLink): void {
  const deliver = (): void => record.window.webContents.send("ocp:store-link", link);
  if (record.window.webContents.isLoadingMainFrame()) record.window.webContents.once("did-finish-load", deliver); else deliver();
}
function routeStoreLink(link: StoreDeepLink): void {
  pendingStoreLink = link;
  const intent: ShellIntent = { view: "characters", source: shellWindows.has("characters") ? "second-instance" : "command-line" };
  routeIntent(intent);
  const record = shellWindows.get("characters");
  if (record) sendStoreLink(record, link);
}

function trySubmitInstallHandoff(): void {
  if (!pendingInstallHandoff) return;
  if (!runtimeBridgeClient) {
    recordInstallHandoffStatus("waiting-runtime-bridge", pendingInstallHandoff);
    return;
  }
  const handoff = pendingInstallHandoff;
  const commandId = runtimeBridgeClient.submitSystemInstallHandoff(handoff);
  recordInstallHandoffStatus("submitted-runtime-bridge", handoff, { commandId });
  pendingInstallHandoff = null;
}

function routeInstallHandoff(link: InstallHandoff): void {
  pendingInstallHandoff = link;
  recordInstallHandoffStatus("received", link);
  // A Store/install callback arriving during First Run must stay inside the
  // existing Home window. Opening Characters would create a second native
  // window, and that renderer would also see the incomplete onboarding state.
  // Returning users still get the normal Character Manager route.
  const target: ShellView = installHandoffShellView(onboardingState);
  const nativeTarget = resolveNativeShellView(target);
  const intent: ShellIntent = { view: target, source: shellWindows.has(nativeTarget) ? "second-instance" : "command-line" };
  routeIntent(intent);
  trySubmitInstallHandoff();
}

function routeDesktopAuthHandoff(handoff: DesktopAuthHandoff): void {
  if (!runtimeBridgeClient || !runtimeBridgeClient.isCommandChannelLive()) throw new Error("runtime unavailable");
  // A Store login/switch may replace the same account without an intervening
  // renderer poll. Never let older Agent consent survive that handoff.
  agentConsentSession.invalidate();
    invalidateCharacterUninstallConsent();
  runtimeBridgeClient.submitSystemAuthHandoff(handoff);
  if (devCloudRequested()) routeIntent({ view: currentIntent.view, source: "shell-navigation" });
  console.info("[DesktopShell] account-auth-handoff=submitted-runtime-bridge");
}

function routeStoreSkillUninstall(request: StoreSkillUninstall): void {
  if (!runtimeBridgeClient || !runtimeBridgeClient.isCommandChannelLive()) throw new Error("runtime unavailable");
  const commandId = runtimeBridgeClient.submitSystemSkillUninstall(request);
  console.info(`[DesktopShell] store-skill-uninstall=submitted-runtime-bridge package=${request.packageId} version=${request.version} command=${commandId}`);
}

function configuredStoreLoopbackOrigins(): Set<string> {
  const origins = new Set<string>();
  if (!app.isPackaged) {
    origins.add("http://127.0.0.1:5173");
    origins.add("http://localhost:5173");
  }
  const configured = process.env.OCP_STORE_LOOPBACK_ORIGINS?.split(",") ?? [];
  for (const candidate of configured) {
    const raw = candidate.trim();
    if (!raw) continue;
    try {
      const url = new URL(raw);
      const localHttp = url.protocol === "http:" && (url.hostname === "127.0.0.1" || url.hostname === "localhost");
      if ((url.protocol !== "https:" && !localHttp) || url.username || url.password || url.search || url.hash || url.pathname !== "/") continue;
      origins.add(url.origin);
    } catch {
      continue;
    }
  }
  return origins;
}

function devCloudRequested(): boolean {
  return process.platform === "win32" && process.defaultApp === true &&
    process.env.OCP_MANAGED_DEV === "1" && process.env.OCP_DEV_CLOUD === "1";
}

function devStoreVerifier(): string | null {
  if (!devCloudRequested()) return null;
  const helper = process.env.OCP_DEV_STORE_AUTH_HELPER;
  const exe = path.basename(process.execPath).toLowerCase();
  if (!helper || !path.isAbsolute(helper) || path.basename(helper).toLowerCase() !== "ocp-launcher.exe" ||
      path.basename(path.dirname(helper)).toLowerCase() !== "debug" || !existsSync(helper) ||
      !["ocp-desktop-dev.exe", "electron.exe"].includes(exe)) return null;
  return helper;
}

async function startStoreLoopbackReceiver(): Promise<void> {
  const allowedOrigins = configuredStoreLoopbackOrigins();
  if (allowedOrigins.size === 0) return;
  const devRequested = devCloudRequested();
  const devVerifier = devStoreVerifier();
  const sessionScoped = process.platform === "win32" && (app.isPackaged || devRequested);
  const descriptor = devRequested ? undefined : process.env.OCP_STORE_BRIDGE_DESCRIPTOR;
  const verifier = devRequested ? devVerifier : process.env.OCP_STORE_PEER_VERIFIER;
  // Never bind a machine-wide legacy listener in packaged Windows or Cloud DEV.
  if (sessionScoped && (!verifier || !path.isAbsolute(verifier) ||
      (!devRequested && (!descriptor || !path.isAbsolute(descriptor))))) {
    console.warn("[DesktopShell] Store session bridge configuration unavailable");
    return;
  }
  const pairingKey = sessionScoped ? randomBytes(32).toString("hex") : null;
  try {
    storeLoopbackServer = await startStoreLoopbackHandoffServer({
      port: sessionScoped ? 0 : STORE_LOOPBACK_PORT,
      ...(sessionScoped && verifier && pairingKey ? {
        browserPairingKey: pairingKey,
        authorizePeer: (serverPort: number, clientPort: number, nativeOnly: boolean) => new Promise<boolean>((resolve) => {
          const args = devVerifier
            ? ["--ocp-dev-verify-store-peer", String(serverPort), String(clientPort), process.execPath, nativeOnly ? "native" : "session"]
            : ["--ocp-verify-store-peer", String(serverPort), String(clientPort), nativeOnly ? "native" : "session"];
          execFile(verifier, args,
            { windowsHide: true, timeout: 3000, maxBuffer: 1024 }, (error) => resolve(!error));
        }),
      } : {}),
      allowedOrigins,
      requireAuthPairing: devRequested,
      runtimeAvailable: () => runtimeBridgeClient?.isCommandChannelLive() === true,
      runtimeState: () => ({
        runtimeAvailable: runtimeBridgeClient?.isCommandChannelLive() === true && runtimeSnapshot !== null,
        account: { signedIn: runtimeSnapshot?.account?.signedIn === true },
        characters: runtimeSnapshot?.characters.map((character) => ({
          packageId: character.packageId,
          version: character.version,
          active: character.active,
        })) ?? [],
        effectPacks: runtimeSnapshot?.effectPacks?.installed.map((pack) => ({
          packageId: pack.packageId,
          version: pack.version,
        })) ?? [],
        skills: runtimeSnapshot?.skills?.map((skill) => ({
          packageId: skill.packageId,
          version: skill.version,
        })) ?? [],
        download: runtimeSnapshot?.cloud ? {
          status: runtimeSnapshot.cloud.download.status,
          packageId: runtimeSnapshot.cloud.download.packageId,
          version: runtimeSnapshot.cloud.download.version,
        } : null,
      }),
      onHandoff: routeInstallHandoff,
      onAuthHandoff: routeDesktopAuthHandoff,
      onSkillUninstall: routeStoreSkillUninstall,
    });
    if (devRequested) devAuthPairingKey = pairingKey;
    if (sessionScoped && descriptor) {
      // Only the non-secret port is published to the launcher rendezvous.
      const temporary = descriptor + "." + process.pid + ".tmp";
      mkdirSync(path.dirname(descriptor), { recursive: true });
      try {
        writeFileSync(temporary, JSON.stringify({ version: 1, port: storeLoopbackServer.port }), { encoding: "utf8", mode: 0o600, flag: "wx" });
        renameSync(temporary, descriptor);
      } finally {
        rmSync(temporary, { force: true });
      }
      storeBrowserPairingKey = pairingKey;
    }
    console.info(`[DesktopShell] store-loopback-ready port=${storeLoopbackServer.port}`);
  } catch {
    storeBrowserPairingKey = null;
    devAuthPairingKey = null;
    const failed = storeLoopbackServer;
    storeLoopbackServer = null;
    if (failed) await failed.close().catch(() => undefined);
    console.warn("[DesktopShell] store-loopback-unavailable");
  }
}

// The browser receives the ephemeral pairing only in the URL fragment,
// never in query parameters, renderer bootstrap, logs or persistent storage.
function pairedStoreUrl(raw: string, pairingKey = storeBrowserPairingKey): string {
  const url = new URL(raw);
  if (storeLoopbackServer && pairingKey) {
    const fragment = new URLSearchParams(url.hash.slice(1));
    fragment.set("ocp_bridge_port", String(storeLoopbackServer.port));
    fragment.set("ocp_bridge_key", pairingKey);
    url.hash = fragment.toString();
  }
  return url.toString();
}
function focusWindow(record: ShellWindow, intent: ShellIntent, requestedAtMs = Date.now()): void {
  closingShellWindows.delete(record.window);
  clearWarmReclaim(record.view);
  const wasCompactChat = isPetMiniChatIntent(record.intent);
  const compactChat = isPetMiniChatIntent(intent);
  const nextRecord = { ...record, intent, warm: false };
  // Update intent ownership before resizing. Compact Pet Chat resizes are
  // intentionally excluded from persisted full-window bounds.
  shellWindows.set(record.view, nextRecord);
  if (record.window.isMinimized()) record.window.restore();
  if (compactChat) {
    if (record.window.isMaximized()) record.window.unmaximize();
    record.window.setMinimumSize(480, 260);
    record.window.setBounds(compactChatBounds(record.window.getBounds()));
  } else {
    const minimum = windowMinimums[record.view];
    record.window.setMinimumSize(minimum.width, minimum.height);
    if (wasCompactChat) record.window.setBounds(record.lastNormalBounds);
  }
  const storedState = readWindowState(record.view);
  if (!compactChat && storedState?.maximized && !record.window.isMaximized()) record.window.maximize();
  else record.window.show();
  record.window.focus();
  syncChatPresentation();
  sendIntent(nextRecord, intent);
  sendRuntimeSnapshotToWindow(nextRecord);
  console.info(`[DesktopShellTiming] reveal view=${record.view} compact_chat=${compactChat} request_to_show_ms=${Date.now() - requestedAtMs} process_age_ms=${Date.now() - shellProcessStartedAtMs}`);
}
function createWindow(intent: ShellIntent, showWhenReady = true): ShellWindow {
  const view = resolveNativeShellView(intent.view);
  const displays = screen.getAllDisplays().map((display) => ({ id: String(display.id), workArea: display.workArea }));
  const placement = resolveWindowPlacement(readWindowState(view), displays, intent.displayPoint);
  const compactChat = isPetMiniChatIntent(intent);
  const windowBounds = compactChat ? compactChatBounds(placement.bounds) : placement.bounds;
  const minimum = compactChat ? { width: 480, height: 260 } : windowMinimums[view];
  const window = new BrowserWindow({
    ...windowBounds, minWidth: minimum.width, minHeight: minimum.height, title: windowTitles[view],
    frame: true, resizable: true, minimizable: true, maximizable: true, fullscreenable: false, transparent: false, backgroundColor: "#050a14", show: false, autoHideMenuBar: true, icon: shellIconPath(),
    webPreferences: { preload: path.join(__dirname, "preload.js"), contextIsolation: true, nodeIntegration: false, sandbox: true, webSecurity: true, allowRunningInsecureContent: false },
  });
  const createdAtMs = Date.now();
  const record: ShellWindow = { window, view, intent, lastNormalBounds: placement.bounds, createdAtMs, warm: !showWhenReady }; shellWindows.set(view, record);
  if (view === "characters") {
    window.webContents.on("did-start-navigation", () => invalidateCharacterUninstallConsent());
    window.webContents.on("render-process-gone", () => invalidateCharacterUninstallConsent());
    window.on("closed", () => invalidateCharacterUninstallConsent());
  }
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event) => event.preventDefault());
  window.on("move", () => scheduleWindowStateSave(view)); window.on("resize", () => scheduleWindowStateSave(view));
  window.on("focus", syncChatPresentation); window.on("blur", syncChatPresentation);
  window.on("show", syncChatPresentation); window.on("hide", syncChatPresentation);
  window.on("minimize", syncChatPresentation); window.on("restore", syncChatPresentation);
  window.on("maximize", () => flushWindowState(view)); window.on("unmaximize", () => scheduleWindowStateSave(view));
  window.on("close", (event) => {
    // Release Chat presentation before BrowserWindow teardown. This avoids
    // waiting for the `closed` event, Runtime snapshot polling, or an in-flight
    // chat turn before the native companion can reappear.
    if ((view === "chat" || view === "characters") && !appQuitting) {
      closingShellWindows.add(window);
      if (view === "chat") releaseChatPresentationFastPath();
      syncChatPresentation();
    }
    flushWindowState(view);
    if (shouldKeepWindowWarmOnClose(runtimeBridgeClient !== null, appQuitting, view)) {
      event.preventDefault();
      const latest = shellWindows.get(view) ?? record;
      const warmRecord = { ...latest, warm: true };
      shellWindows.set(view, warmRecord);
      window.hide();
      syncChatPresentation();
      scheduleWarmReclaim(warmRecord);
      console.info(`[DesktopShellTiming] warm-hide view=${view} process_age_ms=${Date.now() - shellProcessStartedAtMs}`);
    }
  });
  window.on("closed", () => {
    closingShellWindows.delete(window);
    if (shellWindows.get(view)?.window !== window) return;
    shellWindows.delete(view);
    const timer = saveTimers.get(view); if (timer) clearTimeout(timer);
    saveTimers.delete(view);
    clearWarmReclaim(view);
    syncChatPresentation();
  });
  window.webContents.once("did-finish-load", () => {
    console.info(`[DesktopShellTiming] renderer_ready view=${view} create_to_renderer_ms=${Date.now() - createdAtMs} process_ms=${Date.now() - shellProcessStartedAtMs}`);
  });
  window.once("ready-to-show", () => {
    console.info(`[DesktopShellTiming] window_ready view=${view} create_to_ready_ms=${Date.now() - createdAtMs} warm=${!showWhenReady}`);
    // Never maximize a warm hidden BrowserWindow. On Windows maximize() can
    // surface a show:false window, which defeated warm-up and opened Chat at
    // startup whenever the previous session had saved a maximized state.
    if (showWhenReady) {
      if (!compactChat && placement.maximized) window.maximize();
      else window.show();
    } else {
      const latest = shellWindows.get(view) ?? record;
      scheduleWarmReclaim(latest);
    }
  });
  installRendererFramingPolicy(window, "shell");
  const developmentUrl = rendererDevelopmentUrl("shell");
  if (developmentUrl) void window.loadURL(developmentUrl); else void window.loadFile(shellIndexPath());
  return record;
}
function studioIndexPath(): string {
  // The development launcher uses an OCP-branded copy of electron.exe.
  // Electron reports app.isPackaged=true for that renamed executable even
  // though process.defaultApp remains true. Use defaultApp as the source-tree
  // signal so Studio resolves to apps/animation-studio/app/dist in development,
  // while real packaged builds continue to use resources/studio.
  return resolveStudioIndexPath({
    defaultApp: process.defaultApp === true,
    resourcesPath: process.resourcesPath,
    moduleDir: __dirname,
  });
}

async function loadAnimationStudioContent(window: BrowserWindow): Promise<void> {
  const localIndex = studioIndexPath();
  const developmentUrl = rendererDevelopmentUrl("studio");

  // OCP_STUDIO_DEV_URL is intentionally optional. A stale inherited value must
  // never strand Studio on an empty BrowserWindow when the Vite dev server is
  // not running; fall back to the bundled/local production build immediately.
  if (developmentUrl) {
    try {
      await window.loadURL(developmentUrl);
      console.info("[OCP Studio] loaded development URL", developmentUrl);
      return;
    } catch (error) {
      console.warn("[OCP Studio] development URL unavailable; falling back to local build", {
        developmentUrl,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  }

  if (!existsSync(localIndex)) {
    const message = `Animation Studio UI files were not found at resolved path: ${localIndex}`;
    console.error("[OCP Studio]", message);
    const html = `<!doctype html><meta charset="utf-8"><title>OCP Animation Studio</title><style>body{margin:0;background:#07111f;color:#dcecff;font:16px system-ui;display:grid;place-items:center;height:100vh}.card{max-width:760px;padding:28px;border:1px solid #24456a;border-radius:16px;background:#0b1b2d}code{display:block;margin-top:12px;color:#7fdbff;overflow-wrap:anywhere}</style><div class="card"><h1>OCP Animation Studio</h1><p>Studio UI could not be loaded for this launcher.</p><p>Resolved path:</p><code>${localIndex.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")}</code><p>For a source checkout, rebuild with:</p><code>npm --prefix apps/animation-studio/app run build</code></div>`;
    await window.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
    return;
  }

  try {
    await window.loadFile(localIndex);
    console.info("[OCP Studio] loaded local build", localIndex);
  } catch (error) {
    console.error("[OCP Studio] failed to load local build", {
      localIndex,
      error: error instanceof Error ? error.message : String(error),
    });
    throw error;
  }
}

function openAnimationStudioWindow(): void {
  if (studioWindow && !studioWindow.isDestroyed()) {
    if (studioWindow.isMinimized()) studioWindow.restore();
    studioWindow.show();
    studioWindow.focus();
    return;
  }

  const window = new BrowserWindow({
    width: 1480,
    height: 920,
    minWidth: 1100,
    minHeight: 720,
    title: "OCP Animation Studio",
    frame: true,
    resizable: true,
    minimizable: true,
    maximizable: true,
    fullscreenable: false,
    transparent: false,
    backgroundColor: "#07111f",
    show: false,
    autoHideMenuBar: true,
    icon: shellIconPath(),
    webPreferences: {
      preload: path.join(__dirname, "studio-preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      webSecurity: true,
      allowRunningInsecureContent: false,
      partition: "persist:ocp-studio",
    },
  });
  studioWindow = window;

  window.webContents.setWindowOpenHandler(({ url }) => {
    if (url === "about:blank") {
      return {
        action: "allow",
        overrideBrowserWindowOptions: {
          autoHideMenuBar: true,
          webPreferences: {
            contextIsolation: true,
            nodeIntegration: false,
            sandbox: true,
            webSecurity: true,
            allowRunningInsecureContent: false,
            partition: "persist:ocp-studio",
          },
        },
      };
    }
    try {
      const target = new URL(url);
      if (target.protocol === "https:" || (target.protocol === "http:" && (target.hostname === "127.0.0.1" || target.hostname === "localhost"))) {
        void shell.openExternal(target.toString());
      }
    } catch {
      // Invalid/unsupported URLs remain blocked.
    }
    return { action: "deny" };
  });
  window.webContents.on("will-navigate", (event) => event.preventDefault());
  window.webContents.on("will-attach-webview", (event) => event.preventDefault());
  window.webContents.session.setPermissionRequestHandler((_webContents, _permission, callback) => callback(false));
  window.webContents.session.setPermissionCheckHandler(() => false);
  window.on("closed", () => {
    if (studioWindow === window) studioWindow = null;
  });

  installRendererFramingPolicy(window, "studio");
  void loadAnimationStudioContent(window).then(() => {
    if (window.isDestroyed()) return;
    window.show();
    window.focus();
  }).catch((error) => {
    console.error("[OCP Studio] window load failed", error);
    if (!window.isDestroyed()) window.show();
  });
}

function routeIntent(intent: ShellIntent, showWhenReady = true, requestedAtMs = Date.now()): void {
  currentIntent = intent;
  const nativeView = resolveNativeShellView(intent.view);
  const existing = shellWindows.get(nativeView);
  if (existing) {
    if (showWhenReady) focusWindow(existing, intent, requestedAtMs);
    else {
      const warmRecord = { ...existing, intent, warm: true };
      shellWindows.set(existing.view, warmRecord);
      sendIntent(warmRecord, intent);
      scheduleWarmReclaim(warmRecord);
    }
  } else createWindow(intent, showWhenReady);
}
function persistAppearance(next: ShellAppearance): void { appearance = next; writeJsonAtomically(appearancePath(), appearance); for (const record of shellWindows.values()) record.window.webContents.send("ocp:appearance-changed", appearance); }
function persistOnboarding(next: OnboardingState): void { onboardingState = next; writeJsonAtomically(onboardingPath(), onboardingState); }
function sendRuntimeSnapshotToWindow(record: ShellWindow): void {
  if (record.window.isDestroyed()) return;
  record.window.webContents.send("ocp:runtime-state", projectRuntimeSnapshotForView(runtimeSnapshot, viewUsesRuntimePreviewMedia(record.view)));
}
function notifyUpdateReady(previous: RuntimeSnapshot | null, next: RuntimeSnapshot | null): void {
  const updates = next?.controlCenter?.updates;
  if (!updates || updates.state !== "ready" || !updates.targetVersion) return;
  const previousUpdates = previous?.controlCenter?.updates;
  if (previousUpdates?.state === "ready" && previousUpdates.targetVersion === updates.targetVersion) return;
  if (lastNotifiedUpdateVersion === updates.targetVersion || !Notification.isSupported()) return;
  lastNotifiedUpdateVersion = updates.targetVersion;
  const thai = appearance.locale === "th";
  const notification = new Notification({
    title: thai ? `OCP ${updates.targetVersion} พร้อมอัปเดต` : `OCP ${updates.targetVersion} is ready`,
    body: updates.installOnRestart
      ? (thai ? "อัปเดตที่ยืนยันแล้วจะติดตั้งเมื่อ OCP ปิดตามปกติครั้งถัดไป" : "The verified update will install on the next normal OCP exit.")
      : (thai ? "ดาวน์โหลดและตรวจสอบแล้ว เลือกติดตั้งตอนนี้หรือเมื่อตอนรีสตาร์ตครั้งถัดไป" : "Downloaded and verified. Install now or on the next restart."),
  });
  notification.on("click", () => routeIntent({ view: "updates", source: "shell-navigation" }));
  notification.show();
}

function serviceDeferredNativeSignOut(): void {
  if (!pendingNativeSignOut) return;
  const decision = resolveDeferredNativeSignOut(
    pendingNativeSignOut,
    runtimeSnapshot?.account ?? null,
    runtimeBridgeClient?.isCommandChannelLive() === true,
  );
  if (decision === "clear") {
    console.info("[NativeActionReview] deferred-native-signout-cleared owner-changed-or-signed-out");
    pendingNativeSignOut = null;
    return;
  }
  if (decision !== "submit" || !runtimeBridgeClient) return;
  try {
    const commandId = runtimeBridgeClient.submit({ type: "account.sign-out" });
    console.info(`[NativeActionReview] deferred-native-signout-submitted command_id=${commandId}`);
    pendingNativeSignOut = null;
  } catch {
    console.warn("[NativeActionReview] deferred-native-signout-submit-retry");
  }
}

function refreshRuntimeSnapshot(): void {
  void serviceRuntimeNetworkTransfer();
  const previousRuntimeSnapshot = runtimeSnapshot;
  const previousRuntimeState = runtimeSnapshot ? { connected: true, characterCount: runtimeSnapshot.characters.length } : null;
  runtimeSnapshot = runtimeBridgeClient?.readSnapshot() ?? null;
  if (!runtimeSnapshot || previousRuntimeSnapshot?.schedulerContext?.generation !== runtimeSnapshot.schedulerContext?.generation
      || previousRuntimeSnapshot?.account?.userId !== runtimeSnapshot.account?.userId
      || previousRuntimeSnapshot?.account?.deviceId !== runtimeSnapshot.account?.deviceId) schedulerMainFence.invalidate();
  if (!runtimeSnapshot || !previousRuntimeSnapshot ||
      characterUninstallAccount(previousRuntimeSnapshot) !== characterUninstallAccount(runtimeSnapshot)) invalidateCharacterUninstallConsent();
  agentConsentSession.observe(runtimeSnapshot?.account);
  serviceDeferredNativeSignOut();
  notifyUpdateReady(previousRuntimeSnapshot, runtimeSnapshot);
  runtimeConnectionObserved ||= runtimeSnapshot !== null;
  consecutiveRuntimeMisses = runtimeSnapshot ? 0 : consecutiveRuntimeMisses + 1;
  const nextRuntimeState = { connected: runtimeSnapshot !== null, characterCount: runtimeSnapshot?.characters.length ?? 0 };
  if (shouldCloseCharactersWindow(previousRuntimeState, nextRuntimeState)) shellWindows.get("characters")?.window.close();
  const availability = runtimeSnapshot ? "connected" : "unavailable";
  if (availability !== lastRuntimeAvailability) {
    console.info(`[DesktopShell] runtime-state=${availability}`);
    lastRuntimeAvailability = availability;
  }
  if (runtimeSnapshot && !runtimeConnectedTimingLogged) {
    runtimeConnectedTimingLogged = true;
    console.info(`[DesktopShellTiming] runtime_connected process_ms=${Date.now() - shellProcessStartedAtMs}`);
  }
  const ownerLossConfirmed = consecutiveRuntimeMisses >= 4;
  if (!runtimeOwnerExitRequested && shouldQuitRuntimeOwnedShell(runtimeBridgeClient !== null, runtimeConnectionObserved, !ownerLossConfirmed)) {
    runtimeOwnerExitRequested = true;
    console.info("[DesktopShell] runtime-owner-lost; exiting authenticated shell");
    app.quit();
    return;
  }
  for (const record of shellWindows.values()) {
    // Warm hidden windows stay mounted for instant reopen, but pushing the
    // Runtime snapshot into them forces React to reconcile a large hidden UI
    // every poll. Skip hidden/minimized renderers and push the latest snapshot
    // synchronously from focusWindow() when the user reveals one again.
    if (!record.window.isVisible() || record.window.isMinimized()) continue;
    sendRuntimeSnapshotToWindow(record);
  }
  // Visibility events can happen before the Runtime bridge becomes writable
  // (especially the warm Chat window). Reconcile ownership on the normal
  // snapshot cadence so a visible Chat self-heals from native/paused preview
  // state instead of staying on a static frame forever.
  syncChatPresentation();
}
function scheduleRuntimeSnapshotPoll(): void {
  const charactersWindow = shellWindows.get("characters")?.window;
  const chatWindow = shellWindows.get("chat")?.window;
  const charactersVisible = Boolean(charactersWindow && !charactersWindow.isDestroyed() && charactersWindow.isVisible() && !charactersWindow.isMinimized());
  const chatVisible = Boolean(chatWindow && !chatWindow.isDestroyed() && chatWindow.isVisible() && !chatWindow.isMinimized());
  const previewVisible = charactersVisible || chatVisible;
  const previewActive = previewVisible && Boolean(runtimeSnapshot?.preview.isPlaying || runtimeSnapshot?.preview.status === "loading");
  // Character Manager keeps 20 FPS for editing. Chat only needs 10 FPS for its
  // companion card; halving its snapshot cadence reduces file/React pressure
  // while a turn is streaming and keeps close/reveal commands responsive.
  const pollMs = previewActive ? (charactersVisible ? 50 : 100) : previewVisible ? 250 : 500;
  const timer = setTimeout(() => {
    refreshRuntimeSnapshot();
    scheduleRuntimeSnapshotPoll();
  }, pollMs);
  timer.unref();
}
function setRuntimeBridgeLaunch(next: RuntimeBridgeLaunch | null): void {
  if (!next) return;
  invalidateCharacterUninstallConsent();
  runtimeBridgeClient = new FileRuntimeBridge(next);
  previewLease = null;
  lastChatPresentationActive = null;
  lastChatPresentationSyncAtMs = 0;
  lastPetMiniChatActive = null;
  lastPetMiniChatSyncAtMs = 0;
  petMiniChatRepairUntilMs = 0;
  runtimeConnectionObserved = false;
  runtimeOwnerExitRequested = false;
  consecutiveRuntimeMisses = 0;
  runtimeConnectedTimingLogged = false;
  refreshRuntimeSnapshot();
  trySubmitInstallHandoff();
  syncChatPresentation();
}
function setCredentialBroker(args: readonly string[]): void {
  const next = parseCredentialBrokerLaunch(args);
  if (next) credentialBrokerClient = new CredentialBrokerClient(next);
}

ipcMain.handle("ocp:get-bootstrap", (event) => { const record = senderWindow(event); if (!record) throw new Error("untrusted renderer"); return { intent: record.intent, platform: process.platform, runtimeBridge: runtimeSnapshot ? "connected" : "unavailable", appearance, storeUrl, storeLink: pendingStoreLink, onboarding: onboardingState } as const; });
ipcMain.handle("ocp:complete-onboarding", (event, reason: unknown) => {
  if (!senderWindow(event) || typeof reason !== "string" || !onboardingCompletionReasons.includes(reason as (typeof onboardingCompletionReasons)[number])) throw new Error("invalid onboarding completion request");
  const next = completeOnboarding(reason as (typeof onboardingCompletionReasons)[number]);
  persistOnboarding(next);
  return next;
});
ipcMain.handle("ocp:open-view", (event, view: unknown) => { if (!senderWindow(event) || !shellViews.includes(view as ShellView)) throw new Error("invalid view request"); routeIntent({ view: view as ShellView, source: "shell-navigation" }); });
ipcMain.handle("ocp:open-animation-studio", (event) => {
  if (!senderWindow(event)) throw new Error("untrusted renderer");
  openAnimationStudioWindow();
});
ipcMain.handle("ocp:studio:get-environment", (event): StudioEnvironment => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  return studioEnvironment();
});
ipcMain.handle("ocp:studio:request-desktop-handoff", async (event): Promise<StudioDesktopHandoffResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  return await requestStudioDesktopHandoffFromRuntime();
});
ipcMain.handle("ocp:studio:oauth-begin", async (event): Promise<StudioOAuthBeginResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const previous = studioOAuthLoopback;
  studioOAuthLoopback = null;
  if (previous) await previous.close().catch(() => undefined);
  const loopback = await startStudioOAuthLoopback(STUDIO_OAUTH_LOOPBACK_PORT);
  studioOAuthLoopback = loopback;
  console.info("[OCP Studio] OAuth loopback ready", loopback.redirectUrl);
  return { redirectUrl: loopback.redirectUrl };
});
ipcMain.handle("ocp:studio:oauth-open", async (event, candidate: unknown): Promise<void> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  if (!studioOAuthLoopback) throw new Error("Studio OAuth callback is not active");
  const input = sanitizeStudioOAuthOpenInput(candidate);
  if (!input || new URL(input.url).origin !== studioSupabaseAuthBase().origin) throw new Error("invalid Studio OAuth URL");
  await shell.openExternal(input.url);
});
ipcMain.handle("ocp:studio:oauth-wait", async (event): Promise<StudioOAuthCallbackResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const loopback = studioOAuthLoopback;
  if (!loopback) return { status: "error", error: "Studio OAuth callback is not active" };

  // Return the callback result to the renderer before waiting for HTTP server
  // teardown. Browser keep-alive sockets previously made server.close() wait,
  // leaving Studio stuck at "Not signed in" even though Chrome displayed the
  // successful callback page.
  const result = await loopback.waitForCallback();
  if (studioOAuthLoopback === loopback) studioOAuthLoopback = null;
  void loopback.close().catch((error) => {
    console.warn("[OCP Studio] OAuth loopback close degraded", error instanceof Error ? error.message : String(error));
  });
  return result;
});
ipcMain.handle("ocp:studio:choose-workspace", async (event): Promise<StudioWorkspaceResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  return await chooseStudioWorkspace();
});
ipcMain.handle("ocp:studio:save-project", async (event, candidate: unknown): Promise<StudioSaveResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioProjectSaveInput(candidate);
  if (!input) throw new Error("invalid Studio project save request");
  const workspace = await ensureStudioWorkspace();
  if (!workspace) return { status: "cancelled" };
  const target = path.join(workspace, input.fileName);
  writeFileSync(target, input.content, { encoding: "utf8", mode: 0o600 });
  return { status: "saved", fileName: input.fileName, workspaceName: path.basename(workspace) };
});
ipcMain.handle("ocp:studio:save-package", async (event, candidate: unknown): Promise<StudioSaveResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioPackageSaveInput(candidate);
  if (!input) throw new Error("invalid Studio package save request");
  const workspace = await ensureStudioWorkspace();
  if (!workspace) return { status: "cancelled" };
  const outputDirectory = path.join(workspace, "build");
  mkdirSync(outputDirectory, { recursive: true });
  const target = path.join(outputDirectory, input.fileName);
  writeFileSync(target, Buffer.from(input.bytes), { mode: 0o600 });
  studioLastOutputPath = target;
  persistStudioDesktopState();
  console.log(`[OCP Studio] package saved: ${target} (${input.bytes.byteLength} bytes)`);
  return { status: "saved", fileName: input.fileName, workspaceName: path.basename(workspace) };
});
ipcMain.handle("ocp:studio:get-signing-identity", (event): StudioSigningIdentity => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const identity = studioPublicSigningIdentity();
  if (!identity) throw new Error("OCP Studio signing is not configured for this Desktop");
  return identity;
});
ipcMain.handle("ocp:studio:provision-signing-identity", (event, candidate: unknown): StudioSigningIdentity => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioSigningProvisionInput(candidate);
  if (!input) throw new Error("invalid Studio signing provisioning request");
  return provisionStudioSigningIdentity(input.publisherId);
});
ipcMain.handle("ocp:studio:sign-package-draft", (event, candidate: unknown): StudioSignedPackageResult => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioPackageSignInput(candidate);
  if (!input) throw new Error("invalid Studio signing request");
  const configuration = studioSigningConfigurationForDesktop();
  const signerPath = studioSignerPath();
  if (!configuration || !studioSigningAvailable(configuration, signerPath)) {
    throw new Error("OCP Studio signing is not configured for this Desktop");
  }
  return { bytes: signStudioPackageDraft(input.bytes, configuration, signerPath) };
});
ipcMain.handle("ocp:studio:auth-request", async (event, candidate: unknown): Promise<StudioAuthResponse> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioAuthRequest(candidate, studioSupabaseAuthBase());
  if (!input) throw new Error("invalid Studio Auth request");

  const headers = new Headers({ accept: "application/json", apikey: input.apiKey });
  if (input.authorization) headers.set("authorization", input.authorization);
  if (input.contentType) headers.set("content-type", input.contentType);
  if (input.xClientInfo) headers.set("x-client-info", input.xClientInfo);

  const cloudSession = await studioCloudSession();
  const response = await cloudSession.fetch(input.url, {
    method: input.method,
    headers,
    body: input.body ?? undefined,
    redirect: "error",
    signal: AbortSignal.timeout(30_000),
  });
  const bodyText = await response.text();
  if (!studioCloudResponseBodyWithinLimit(bodyText)) {
    throw new Error("Studio Auth response exceeded the allowed size");
  }
  return {
    status: response.status,
    contentType: response.headers.get("content-type") ?? "application/json",
    bodyText,
  };
});

ipcMain.handle("ocp:studio:cloud-request", async (event, candidate: unknown): Promise<StudioCloudResponse> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioCloudRequest(candidate, studioCloudApiBase());
  if (!input) throw new Error("invalid Studio Cloud request");

  const headers = new Headers({ accept: "application/json" });
  headers.set("authorization", ["Bearer", input.accessToken].join(" "));
  if (input.body !== null) headers.set("content-type", "application/json");

  const cloudSession = await studioCloudSession();
  const response = await cloudSession.fetch(input.url, {
    method: input.method,
    headers,
    body: input.body ?? undefined,
    redirect: "error",
    signal: AbortSignal.timeout(30_000),
  });
  const bodyText = await response.text();
  if (!studioCloudResponseBodyWithinLimit(bodyText)) {
    throw new Error("Studio Cloud response exceeded the allowed size");
  }
  return {
    status: response.status,
    contentType: response.headers.get("content-type") ?? "application/json",
    bodyText,
  };
});
ipcMain.handle("ocp:studio:upload-presigned", async (event, candidate: unknown): Promise<StudioPresignedUploadResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioPresignedUploadInput(candidate);
  if (!input) throw new Error("invalid Studio presigned upload request");

  const cloudSession = await studioCloudSession();
  const status = await uploadStudioPresignedBytes(cloudSession, input.url, input.bytes);
  return { status };
});
ipcMain.handle("ocp:studio:skill-test-start", async (event, candidate: unknown): Promise<StudioSkillTestResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioSkillTestStartInput(candidate);
  if (!input) throw new Error("invalid Studio Skill Runtime test request");
  return await studioSkillTestManager().start(input);
});
ipcMain.handle("ocp:studio:skill-test-invoke", async (event, candidate: unknown): Promise<StudioSkillTestResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioSkillTestInvokeInput(candidate);
  if (!input) throw new Error("invalid Studio Skill Runtime invocation request");
  return await studioSkillTestManager().invoke(input);
});
ipcMain.handle("ocp:studio:skill-test-consent", async (event, candidate: unknown): Promise<StudioSkillTestResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioSkillTestConsentInput(candidate);
  if (!input) throw new Error("invalid Studio Skill Runtime consent request");
  return await studioSkillTestManager().consent(input);
});
ipcMain.handle("ocp:studio:skill-test-cancel", (event, candidate: unknown): StudioSkillTestResult => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioSkillTestCancelInput(candidate);
  if (!input) throw new Error("invalid Studio Skill Runtime cancel request");
  return studioSkillTestManager().cancel(input);
});
ipcMain.handle("ocp:studio:reveal-last-output", async (event): Promise<StudioRevealResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  if (!studioLastOutputPath || !existsSync(studioLastOutputPath)) {
    studioLastOutputPath = null;
    persistStudioDesktopState();
    return { status: "no-output" };
  }
  shell.showItemInFolder(studioLastOutputPath);
  return { status: "revealed", fileName: path.basename(studioLastOutputPath) };
});
ipcMain.handle("ocp:studio:install-last-build-to-runtime", (event): StudioRuntimeTestResult => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  if (!studioLastOutputPath || !existsSync(studioLastOutputPath)) {
    studioLastOutputPath = null;
    persistStudioDesktopState();
    return { status: "no-output" };
  }
  if (!runtimeBridgeClient || !runtimeBridgeClient.isCommandChannelLive()) return { status: "runtime-unavailable" };
  const requestId = runtimeBridgeClient.submitSystemLocalInstall(studioLastOutputPath);
  routeIntent({ view: "characters", source: "shell-navigation" });
  return { status: "submitted", requestId, fileName: path.basename(studioLastOutputPath) };
});
ipcMain.handle("ocp:studio:install-last-signed-skill", async (event, candidate: unknown): Promise<StudioSkillInstallResult> => {
  if (!trustedStudioSender(event)) throw new Error("untrusted Studio renderer");
  const input = sanitizeStudioSkillInstallInput(candidate);
  if (!input) throw new Error("invalid signed Skill install request");
  if (!studioLastOutputPath || !existsSync(studioLastOutputPath)) {
    studioLastOutputPath = null;
    persistStudioDesktopState();
    return { status: "no-signed-skill" };
  }
  if (!runtimeBridgeClient || !runtimeBridgeClient.isCommandChannelLive()) return { status: "runtime-unavailable" };
  const identity = studioPublicSigningIdentity();
  if (!identity) return { status: "failed", error: "Desktop signing identity is unavailable" };
  const bytes = readFileSync(studioLastOutputPath);
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  if (sha256 !== input.expectedSha256) return { status: "failed", error: "Signed Skill output changed after build; rebuild before installing" };
  const requestId = runtimeBridgeClient.submitSystemLocalSkillInstall({
    packagePath: studioLastOutputPath,
    sha256,
    publisherId: identity.publisherId,
    keyId: identity.keyId,
    publicKeyHex: identity.publicKeyHex,
  });
  const result = await waitForRuntimeCommandResult(requestId, "local.install-skill");
  if (!result) return { status: "failed", error: "Runtime Skill installation timed out", requestId };
  if (result.status !== "succeeded") return { status: "failed", error: result.errorCode || "Runtime rejected the signed Skill package", requestId };
  return { status: "installed", sha256, requestId };
});
let catalogCache: { checkedAt: number; items: readonly CatalogCharacterVersion[] } | null = null;
let catalogRequest: Promise<readonly CatalogCharacterVersion[]> | null = null;
ipcMain.handle("ocp:character-catalog", async (event): Promise<readonly CatalogCharacterVersion[]> => {
  if (!senderWindow(event)) throw new Error("untrusted renderer");
  const endpoint = characterCatalogEndpoint(storeUrl, studioCloudApiBase());
  if (!endpoint) throw new Error("character catalog unavailable");
  if (catalogCache && Date.now() - catalogCache.checkedAt < 60_000) return catalogCache.items;
  if (catalogRequest) return catalogRequest;
  catalogRequest = (async () => {
    const catalogSession = session.fromPartition("ocp-character-catalog");
    await catalogSession.setProxy({ mode: "system" });
    const signal = AbortSignal.timeout(30_000);
    const items = await fetchCharacterCatalog(endpoint, (url) => catalogSession.fetch(url.toString(), {
      method: "GET", headers: { accept: "application/json" }, credentials: "omit", redirect: "error", signal,
    }));
    catalogCache = { checkedAt: Date.now(), items };
    return items;
  })().finally(() => { catalogRequest = null; });
  return catalogRequest;
});
ipcMain.handle("ocp:open-store", async (event) => { if (!senderWindow(event) || !storeUrl) throw new Error("store unavailable"); await shell.openExternal(pairedStoreUrl(storeUrl)); });
ipcMain.handle("ocp:confirm-character-uninstall", async (event, candidate: unknown) => {
  const record = senderWindow(event);
  if (!record || record.view !== "characters" || !candidate || typeof candidate !== "object") return false;
  if (characterUninstallBusy) return false;
  // Any new confirmation attempt supersedes an unused prior grant.
  invalidateCharacterUninstallConsent();
  const input = candidate as { packageId?: unknown; version?: unknown; locale?: unknown };
  const command = sanitizeRuntimeBridgeCommand({ type: "character.uninstall", packageId: input.packageId, version: input.version });
  if (!command || command.type !== "character.uninstall") return false;
  const target = { packageId: command.packageId, version: command.version };
  const epoch = characterUninstallEpoch;
  characterUninstallBusy = true;
  try {
    const context = await characterUninstallContext(event, target, epoch);
    if (!context) return false;
    const name = context.name.trim().slice(0, 120) + " (" + target.packageId + " @ " + target.version + ")";
    const active = context.active;
    const locale = input.locale === "th" ? "th" : "en";
    const thai = locale === "th";
    const result = await dialog.showMessageBox(context.caller.window, {
    type: "warning",
    title: thai ? "ถอนการติดตั้งตัวละคร?" : "Uninstall character?",
    message: thai ? `นำ ${name} ออกจากเครื่องนี้หรือไม่?` : `Remove ${name} from this computer?`,
    detail: active
      ? (thai ? "ตัวละครนี้กำลังใช้งานอยู่ Runtime จะสลับไปยังตัวละครที่ติดตั้งตัวอื่นก่อนถอนการติดตั้ง" : "This is the active character. Runtime will switch to another installed character before removal.")
      : "",
    buttons: thai ? ["ยกเลิก", "ถอนการติดตั้ง"] : ["Cancel", "Uninstall"],
    defaultId: 0,
    cancelId: 0,
    noLink: true,
  });
    if (result.response !== 1) return false;
    const current = await characterUninstallContext(event, target, epoch);
    if (!sameCharacterUninstallContext(context, current)) return false;
    characterUninstallGrant = { ...context, expiresAt: Date.now() + 30_000, expiresMonotonic: performance.now() + 30_000 };
    return true;
  } finally {
    characterUninstallBusy = false;
  }
});
ipcMain.handle("ocp:open-account", async (event, connectDesktop: unknown) => {
  if (!senderWindow(event) || !storeUrl || typeof connectDesktop !== "boolean") throw new Error("store unavailable or request invalid");
  const accountUrl = new URL(storeUrl);
  if (connectDesktop && devCloudRequested()) {
    const helper = devStoreVerifier();
    const bridge = storeLoopbackServer;
    if (!helper || !bridge || !devAuthPairingKey || accountUrl.origin !== "https://ocp-store-staging.pages.dev") {
      throw new Error("DEV native Store sign-in unavailable");
    }
    const args = ["--ocp-dev-browser-auth", String(bridge.port), process.execPath];
    // A separate source-tree-only scheme never replaces the installed ocp:// handler.
    if (!app.setAsDefaultProtocolClient(DEV_AUTH_SCHEME, helper, args) ||
        !app.isDefaultProtocolClient(DEV_AUTH_SCHEME, helper, args)) {
      throw new Error("DEV Store callback registration unavailable");
    }
    devAuthProtocol = { helper, args };
    accountUrl.searchParams.set("view", "account");
    accountUrl.searchParams.set("desktop", "dev");
    await shell.openExternal(pairedStoreUrl(accountUrl.toString(), devAuthPairingKey));
    return;
  }
  accountUrl.searchParams.set("view", "account");
  if (connectDesktop) accountUrl.searchParams.set("desktop", "1");
  else accountUrl.searchParams.delete("desktop");
  await shell.openExternal(pairedStoreUrl(accountUrl.toString()));
});
ipcMain.handle("ocp:open-gemini-api-keys", async (event) => {
  if (!senderWindow(event)) throw new Error("untrusted renderer");
  await shell.openExternal(GEMINI_API_KEYS_URL);
});
ipcMain.handle("ocp:install-local-character", async (event) => {
  const record = senderWindow(event);
  if (!record || record.view !== "characters") return { status: "failed", errorCode: "invalid-window" } as const;
  if (!runtimeBridgeClient) return { status: "failed", errorCode: "runtime-unavailable" } as const;
  const selection = await dialog.showOpenDialog(record.window, {
    title: "Install OCP Character Package",
    properties: ["openFile"],
    filters: [{ name: "OCP Character Package", extensions: ["ocp"] }],
  });
  if (selection.canceled || selection.filePaths.length !== 1 || senderWindow(event) !== record) return { status: "cancelled" } as const;
  const packagePath = path.normalize(selection.filePaths[0]);
  try {
    const requestId = runtimeBridgeClient.submitSystemLocalInstall(packagePath);
    return { status: "submitted", requestId, fileName: path.basename(packagePath) } as const;
  } catch {
    return { status: "failed", errorCode: "invalid-package-path" } as const;
  }
});
ipcMain.handle("ocp:install-local-effect", async (event) => {
  const record = senderWindow(event);
  if (!record || record.view !== "characters") return { status: "failed", errorCode: "invalid-window" } as const;
  if (!runtimeBridgeClient) return { status: "failed", errorCode: "runtime-unavailable" } as const;
  const selection = await dialog.showOpenDialog(record.window, {
    title: "Upload OCP Effect Pack",
    properties: ["openFile"],
    filters: [{ name: "OCP Effect Pack", extensions: ["ocp"] }],
  });
  if (selection.canceled || selection.filePaths.length !== 1 || senderWindow(event) !== record) return { status: "cancelled" } as const;
  const packagePath = path.normalize(selection.filePaths[0]);
  try {
    const requestId = runtimeBridgeClient.submitSystemLocalEffectInstall(packagePath);
    return { status: "submitted", requestId, fileName: path.basename(packagePath) } as const;
  } catch {
    return { status: "failed", errorCode: "invalid-package-path" } as const;
  }
});
ipcMain.handle("ocp:set-appearance", (event, candidate: unknown) => { if (!senderWindow(event)) throw new Error("untrusted renderer"); const next = sanitizeShellAppearance(candidate); if (!next) throw new Error("invalid appearance preference"); persistAppearance(next); return appearance; });
ipcMain.handle("ocp:get-runtime-state", (event) => {
  const record = senderWindow(event);
  if (!record) throw new Error("untrusted renderer");
  return projectRuntimeSnapshotForView(runtimeSnapshot, viewUsesRuntimePreviewMedia(record.view));
});

ipcMain.handle("ocp:scheduler-command", async (event, candidate:unknown) => {
  const caller=senderWindow(event);
  const request=schedulerRequest(candidate);
  const snapshotContext=(snapshot:RuntimeSnapshot|null):SchedulerContext|null => {
    return snapshot?.account && snapshot.schedulerContext ? {account:snapshot.account,generation:snapshot.schedulerContext.generation} : null;
  };
  const readCurrentSnapshot=async ():Promise<RuntimeSnapshot|null> => runtimeBridgeClient?.readSchedulerSnapshot() ?? null;
  if (!caller || caller.view!=="home" || !request) throw new Error("Scheduler unavailable");
  const trace=(stage:string):void=>{
    const line=schedulerDiagnosticLine(request.type==="scheduler-enable"?"enable":request.type==="scheduler-disable"?"disable":"read",stage);
    if(line) console.info(line);
  };
  trace("received");
  const context=snapshotContext(await readCurrentSnapshot());
  if (!context?.account.signedIn) {trace("context-rejected");throw new Error("Scheduler unavailable");}
  const ticket=schedulerMainFence.begin(context,performance.now());
  if (!ticket) {trace("busy");throw new Error("Scheduler busy");}
  try {
    const confirm=request.type==="scheduler-enable" || request.type==="scheduler-reference-create"
      || (request.type==="scheduler-control" && request.command==="resume");
    if (confirm) {
      trace("confirming");
      const action=request.type==="scheduler-enable" ? "Enable finite Scheduler session" : request.type==="scheduler-reference-create" ? "Create reference job" : "Resume reference job";
      const approved=await dialog.showMessageBox(caller.window, {
        type:"warning",title:"OCP Background Tasks — explicit consent",message:action + "?",
        detail:"Experimental local reference work only: fixed 120 deterministic steps, no model, Skill, MCP, email or automatic Chat message. The Native session lasts at most 180 seconds including verification; it does not reconnect automatically. Expired or restarted jobs require a new explicit session and manual Resume. A future due time may outlive this session. Your Cloud token travels only in private Native→Kernel identity verification.",
        buttons:["Cancel",action],defaultId:0,cancelId:0,noLink:true,
      });
      if (approved.response!==1) {trace("consent-rejected");throw new Error("Scheduler consent not granted");}
      trace("confirmed");
    }
    const dispatchContext=snapshotContext(await readCurrentSnapshot());
    if (!senderWindow(event) || !schedulerMainFence.arm(ticket,dispatchContext,performance.now())) {trace("fence-rejected");throw new Error("Scheduler unavailable");}
    const accountBinding=createHash("sha256").update(`ocp-scheduler/1|${context.account.userId}|${context.account.deviceId}`,"utf8").digest("hex");
    trace("dispatching");
    const id=runtimeBridgeClient!.submitSystemScheduler({request,accountBinding,sessionGeneration:context.generation,requestId:ticket.id});
    trace("dispatched");
    while (true) {
      const snapshot=await readCurrentSnapshot();
      const replyContext=snapshotContext(snapshot);
      if (!schedulerMainFence.current(ticket,replyContext,performance.now()) || !senderWindow(event)) break;
      const result=snapshot?.commandResults.find(item=>item.id===id && item.type==="agent.scheduler.dispatch" && item.status!=="accepted");
      if (result) {
        if (result.status==="failed" && result.errorCode==="scheduler-denied" && snapshot?.schedulerContext?.status==="live") throw new Error("Scheduler command denied");
        if (result.status!=="succeeded" || (request.type!=="scheduler-disable" && snapshot?.schedulerContext?.status!=="live")) {trace("reply-rejected");throw new Error("Scheduler unavailable");}
        const reply=schedulerMainFence.accept(ticket,replyContext,performance.now(),request,result.schedulerReply);
        if (!reply) {trace("reply-rejected");throw new Error("Scheduler unavailable");}
        trace("reply-accepted");
        return reply;
      }
      await new Promise(resolve=>setTimeout(resolve,20));
    }
    trace("wait-ended");
    throw new Error("Scheduler unavailable");
  } catch(error) {trace("exception");throw error;} finally { schedulerMainFence.finish(ticket); }
});
ipcMain.handle("ocp:runtime-command", async (event, candidate: unknown) => {
  const caller = senderWindow(event);
  if (!caller) throw new Error("untrusted renderer");
  const command = sanitizeRuntimeBridgeCommand(candidate);
  if (!command) throw new Error("invalid runtime command");
  if (!runtimeBridgeClient || !runtimeBridgeClient.isCommandChannelLive()) throw new Error("runtime adapter unavailable");
  if (command.type === "character.uninstall") {
    // Consume before the asynchronous fresh inventory read. No renderer token
    // or boolean is authority, and concurrent attempts cannot reuse a grant.
    const grant = characterUninstallGrant;
    characterUninstallGrant = null;
    if (characterUninstallBusy || !grant || !characterUninstallGrantFresh(grant) ||
        command.packageId !== grant.target.packageId || command.version !== grant.target.version) throw new Error("character uninstall consent required");
    characterUninstallBusy = true;
    try {
      const current = await characterUninstallContext(event, grant.target, grant.epoch);
      if (!sameCharacterUninstallContext(grant, current) || !characterUninstallGrantFresh(grant)) throw new Error("character uninstall consent expired or context changed");
      return grant.bridge.submit(command);
    } finally {
      characterUninstallBusy = false;
    }
  }
  if (isOwnedPreviewCommand(command.type)) {
    syncChatPresentation();
    const lease = ownedPreviewLease(previewLease, caller);
    if (caller.view === "characters") rememberManagerPreview(caller.window, command, lease !== null);
    // Inactive Preview is an expected cancellation during focus handoff.
    // Never submit a command without a matching trusted Main-side lease.
    // Null is deliberately not a successful command receipt.
    if (!lease) {
      if (process.env.OCP_QA_BRIDGE_TRACE === "1") console.info(`[DesktopShellPreviewOwner] inactive-command-discarded view=${caller.view} type=${command.type}`);
      return null;
    }
    return runtimeBridgeClient.submitSystemPreviewCommand(lease.owner, lease.generation, command);
  }
  // Invalidate any in-flight Agent consent BEFORE a sign-out command queues.
  if (command.type === "account.sign-out" || command.type === "account.agent-disable") {
    agentConsentSession.invalidate();
    invalidateCharacterUninstallConsent();
    schedulerMainFence.invalidate();
  }
  // Capture the actual Runtime account BEFORE presenting any asynchronous
  // consent dialog. The renderer cannot claim an owner or SID. A switch to a
  // different account while the dialog is open invalidates consent.
  const agentConsentCommand = command.type === "account.agent-enable" || command.type === "agent.meeting-notes.prepare" || command.type === "agent.email-mock.propose";
  const consentAccount = agentConsentCommand && runtimeSnapshot?.account?.signedIn
    ? { userId: runtimeSnapshot.account.userId, deviceId: runtimeSnapshot.account.deviceId }
    : null;
  const consentSessionTicket = agentConsentCommand ? agentConsentSession.capture() : null;
  if (agentConsentCommand && (!consentAccount || !consentAccount.userId)) {
    throw new Error("agent consent requires a signed-in Runtime account");
  }
  if (command.type === "account.agent-enable") {
    // The browser/renderer cannot assert user consent with a boolean. Only an
    // Electron-main-owned native confirmation enables the private Agent proof.
    // Reconfirm the sender and Runtime heartbeat AFTER the asynchronous modal.
    const approved = await dialog.showMessageBox(caller.window, {
      type: "warning",
      title: "OCP Agent Cloud — explicit consent",
      message: "Allow a one-time private Cloud identity verification?",
      detail: "OCP will send your current Cloud access token directly from the trusted Native Runtime to the Kernel for HTTPS identity verification. No Agent tasks, file access or email actions will be enabled by this experimental proof. The proof expires automatically.",
      buttons: ["Cancel", "Verify identity once"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    });
    if (approved.response !== 1) throw new Error("agent consent not granted");
    if (!senderWindow(event) || !runtimeBridgeClient?.isCommandChannelLive()) {
      throw new Error("runtime adapter unavailable after consent");
    }
  }
  if (command.type === "agent.email-mock.propose") {
    const approved = await dialog.showMessageBox(caller.window, {
      type: "warning",
      title: "OCP Agent — QA-only mock email",
      message: "Request a simulated email approval to qa@example.invalid?",
      detail: "Testing only. Cloud identity is verified via SEC-040 private IPC. A SECOND independent native consent dialog will be required before any simulated effect. Real email sending is disabled. Do not use production account data.",
      buttons: ["Cancel", "Continue mock QA"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    });
    if (approved.response !== 1) throw new Error("mock QA consent denied");
    if (!senderWindow(event) || !runtimeBridgeClient?.isCommandChannelLive()) {
      throw new Error("runtime adapter unavailable after QA consent");
    }
  }
  if (command.type === "agent.meeting-notes.prepare") {
    const approved = await dialog.showMessageBox(caller.window, {
      type: "warning",
      title: "OCP Meeting Notes — preview permission",
      message: "Prepare and save these meeting notes locally?",
      detail: "Preview only: avoid confidential plant data until physical acceptance. The authenticated Native Credential Broker encrypts queued notes using Windows user-scoped DPAPI before Electron writes any command file; the trusted Native Runtime decrypts only within its process and the Kernel persists results using per-account encrypted SQLCipher. Cloud identity is verified privately by Kernel; no email or external Agent tools run. A preview-enabled build and reviewed Skill are required.",
      buttons: ["Cancel", "Prepare notes"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    });
    if (approved.response !== 1) throw new Error("Agent Task preview consent not granted");
    if (!senderWindow(event) || !runtimeBridgeClient?.isCommandChannelLive()) {
      throw new Error("runtime adapter unavailable after consent");
    }
  }
  if (agentConsentCommand && (
    !runtimeBridgeClient?.isCommandChannelLive()
    || !agentConsentSession.isCurrent(consentSessionTicket, runtimeBridgeClient?.readSnapshot()?.account)
    || !runtimeSnapshot?.account?.signedIn
    || runtimeSnapshot.account.userId !== consentAccount?.userId
    || runtimeSnapshot.account.deviceId !== consentAccount?.deviceId
  )) {
    throw new Error("Agent account changed while requesting consent");
  }
  // The command bridge is a file-backed queue. Never serialize private
  // meeting notes as plaintext: encrypt using the current Windows user's
  // DPAPI identity in Electron Main before writing the command file.
  // A forged protected command from the renderer is never accepted by the
  // command sanitizer; only this Electron-main branch constructs it.
  let forwardedCommand = command;
  if (command.type === "agent.meeting-notes.prepare") {
    if (!credentialBrokerClient) {
      throw new Error("Native credential broker unavailable");
    }
    const binding = meetingNotesAccountBinding(consentAccount!.userId, consentAccount!.deviceId);
    forwardedCommand = await protectMeetingNotesForRuntime(
      command.notes, process.platform,
      (value) => credentialBrokerClient!.sealAgentNotes(value, binding),
      binding,
      command.useLocalModel === true,
    );
    if (!senderWindow(event) || !runtimeBridgeClient?.isCommandChannelLive()
        || !agentConsentSession.isCurrent(consentSessionTicket, runtimeBridgeClient?.readSnapshot()?.account)
        || !runtimeSnapshot?.account?.signedIn
        || runtimeSnapshot.account.userId !== consentAccount?.userId
        || runtimeSnapshot.account.deviceId !== consentAccount?.deviceId) {
      throw new Error("Agent account changed during DPAPI sealing");
    }
  }
  const id = runtimeBridgeClient.submit(forwardedCommand);
  return id;
});
ipcMain.handle("ocp:store-provider-credential", async (event, candidate: unknown) => {
  const record = senderWindow(event);
  const input = sanitizeCredentialStoreInput(candidate);
  // The first-run wizard can be rendered above any trusted native Shell view.
  // Credentials still cross only the narrow sanitized IPC boundary into the OS
  // keystore broker; they are never persisted in renderer/onboarding state.
  if (!record || !input) return { ok: false, code: "invalid-request" } as const;
  if (!credentialBrokerClient) return { ok: false, code: "broker-unavailable" } as const;
  return credentialBrokerClient.store(input);
});
ipcMain.handle("ocp:chatgpt-plan:list", (event) => {
  if (!senderWindow(event) || !chatGPTPlanCoordinator) return [];
  return chatGPTPlanCoordinator.list();
});
ipcMain.handle("ocp:chatgpt-plan:active", (event) => {
  if (!senderWindow(event) || !chatGPTPlanCoordinator) return null;
  return chatGPTPlanCoordinator.active();
});
ipcMain.handle("ocp:chatgpt-plan:sign-in", async (event, profileId: unknown) => {
  if (!senderWindow(event) || !chatGPTPlanCoordinator) return { ok: false, code: "unavailable" } as const;
  const selected = typeof profileId === "string" && profileId.length <= 64 ? profileId : "";
  return chatGPTPlanCoordinator.signIn(selected);
});
ipcMain.handle("ocp:chatgpt-plan:select", async (event, profileId: unknown) => {
  if (!senderWindow(event) || !chatGPTPlanCoordinator || typeof profileId !== "string" || profileId.length > 64) return null;
  return chatGPTPlanCoordinator.select(profileId);
});
ipcMain.handle("ocp:chatgpt-plan:sign-out", async (event, profileId: unknown) => {
  if (!senderWindow(event) || !chatGPTPlanCoordinator || typeof profileId !== "string" || profileId.length > 64) return false;
  return chatGPTPlanCoordinator.signOut(profileId);
});
ipcMain.handle("ocp:chatgpt-plan:models", async (event) => {
  if (!senderWindow(event) || !chatGPTPlanCoordinator) return [];
  return chatGPTPlanCoordinator.listModels();
});
app.on("second-instance", (_event, argv, _workingDirectory, additionalData) => {
  if (isRuntimeOwnerShutdownLaunch(argv)) {
    runtimeOwnerExitRequested = true;
    console.info("[DesktopShell] runtime-owner-shutdown-requested; exiting authenticated shell");
    app.quit();
    return;
  }
  const requestedAtMs = Date.now();
  writeJsonAtomically(protocolInvocationStatusPath(), {
    observedAt: new Date(requestedAtMs).toISOString(),
    ...summarizeProtocolInvocation(argv, additionalData),
  });
  // Electron does not guarantee that second-instance argv is byte-for-byte the
  // same as the launched process argv. Scan the full array (rather than
  // dropping argv[0]) and prefer validated additionalData for one-time install
  // handoffs; this is the channel Electron recommends when exact arguments
  // matter.
  const args = argv;
  const warmRequest = isWarmShellLaunch(args);
  if (!warmRequest) warmRevealRequested = true;
  const nextRuntimeBridge = resolveRuntimeBridgeLaunch(args, additionalData);
  if (nextRuntimeBridge) {
    const source = typeof additionalData === "object" && additionalData !== null && Object.prototype.hasOwnProperty.call(additionalData, "runtimeBridge")
      ? "single-instance-additional-data"
      : "argv";
    console.info(`[DesktopShell] runtime-bridge-rebound source=${source}`);
    setRuntimeBridgeLaunch(nextRuntimeBridge);
  }
  setCredentialBroker(args);
  const additionalInstallHandoff = typeof additionalData === "object" && additionalData !== null
    ? sanitizeInstallHandoff((additionalData as Record<string, unknown>).installHandoff)
    : null;
  const additionalStoreLink = typeof additionalData === "object" && additionalData !== null
    ? sanitizeStoreDeepLink((additionalData as Record<string, unknown>).storeLink)
    : null;
  const installHandoff = additionalInstallHandoff ?? findInstallHandoffArg(args);
  if (installHandoff) { routeInstallHandoff(installHandoff); return; }
  const storeLink = additionalStoreLink ?? findStoreDeepLinkArg(args);
  if (storeLink) { routeStoreLink(storeLink); return; }
  const candidate = typeof additionalData === "object" && additionalData !== null && Object.prototype.hasOwnProperty.call(additionalData, "intent") ? sanitizeShellIntent((additionalData as { intent: unknown }).intent) : parseShellIntentArgs(args);
  if (!candidate.ok) return;
  currentIntent = candidate.value;
  if (app.isReady()) routeIntent(candidate.value, !warmRequest, requestedAtMs);
});
app.whenReady().then(() => {
  console.info(`[DesktopShellTiming] app_ready process_ms=${Date.now() - shellProcessStartedAtMs} warm=${initialWarmLaunch}`);
  chatGPTPlanCoordinator = new ChatGPTPlanCoordinator({
    userDataPath: stableUserDataPath,
    encryptionAvailable: () => safeStorage.isEncryptionAvailable(),
    encryptString: (plainText) => safeStorage.encryptString(plainText),
    decryptString: (encrypted) => safeStorage.decryptString(encrypted),
    openExternal: async (url) => { await shell.openExternal(url); },
    broker: () => credentialBrokerClient,
  });
  appearance = sanitizeShellAppearance(readJson(appearancePath())) ?? DEFAULT_SHELL_APPEARANCE;
  onboardingState = sanitizeOnboardingState(readJson(onboardingPath())) ?? DEFAULT_ONBOARDING_STATE;
  readStudioDesktopState();
  if (pendingInstallHandoff) {
    currentIntent = { view: installHandoffShellView(onboardingState), source: "command-line" };
  }
  void startStoreLoopbackReceiver();
  refreshRuntimeSnapshot();
  // On a clean profile the Runtime opens the Shell in warm/hidden mode first.
  // Explicitly reveal Home for incomplete onboarding instead of waiting for
  // the Launcher to round-trip the localhost readiness check. The wizard
  // renders automatically once the Runtime snapshot becomes available.
  const firstRunPending = !onboardingState.completed;
  if (firstRunPending && !pendingInstallHandoff && !pendingStoreLink) {
    currentIntent = { view: "home", source: "command-line" };
  }
  const revealOnboardingShell = shouldRevealOnboardingShell(onboardingState, warmRevealRequested);
  console.info(`[DesktopShellTiming] first_run_pending=${firstRunPending} warm=${initialWarmLaunch} reveal=${revealOnboardingShell}`);
  routeIntent(currentIntent, revealOnboardingShell);
  if (initialNativeApprovalPipe && process.platform === "win32"
    && process.env.OCP_AGENT_NATIVE_APPROVAL_EXPERIMENTAL === "1") {
    // This is a one-shot experimental receiver. The Kernel independently
    // rejects any unpinned Desktop process before sending request data.
    void runPinnedNativeApprovalLoop(
      initialNativeApprovalPipe,
      showKernelNativeApprovalDialog,
      sendReadOnlyNativeApprovalPreview,
      () => !appQuitting,
    ).catch(() => console.warn("[NativeActionReview] receiver denied; real_email=disabled"));
  }
  scheduleRuntimeSnapshotPoll();
  trySubmitInstallHandoff();
  syncChatPresentation();
  app.on("activate", () => {
    if (shellWindows.size === 0) {
      if (!runtimeBridgeClient) routeIntent({ view: "home", source: "command-line" });
      return;
    }
    const record = shellWindows.get(resolveNativeShellView(currentIntent.view));
    if (record && shouldRevealWindowOnAppActivate(runtimeBridgeClient !== null, record.warm)) focusWindow(record, currentIntent);
  });
});
app.on("before-quit", () => {
  appQuitting = true;
  const registration = devAuthProtocol;
  devAuthProtocol = null;
  devAuthPairingKey = null;
  if (registration && app.isDefaultProtocolClient(DEV_AUTH_SCHEME, registration.helper, registration.args)) {
    app.removeAsDefaultProtocolClient(DEV_AUTH_SCHEME, registration.helper, registration.args);
  }
  for (const view of shellWindows.keys()) flushWindowState(view);
  const server = storeLoopbackServer;
  storeLoopbackServer = null;
  if (server) void server.close();
  const studioOAuth = studioOAuthLoopback;
  studioOAuthLoopback = null;
  if (studioOAuth) void studioOAuth.close();
  studioSkillTestManagerInstance?.shutdown();
  studioSkillTestManagerInstance = null;
});
app.on("window-all-closed", () => { if (!runtimeBridgeClient) app.quit(); });
