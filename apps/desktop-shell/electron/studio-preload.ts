import { contextBridge, ipcRenderer } from "electron";

import type {
  StudioAuthRequestInput,
  StudioAuthResponse,
  StudioCloudRequestInput,
  StudioCloudResponse,
  StudioEnvironment,
  StudioDesktopHandoffResult,
  StudioOAuthBeginResult,
  StudioOAuthCallbackResult,
  StudioOAuthOpenInput,
  StudioPackageSaveInput,
  StudioPackageSignInput,
  StudioSignedPackageResult,
  StudioSigningIdentity,
  StudioSigningProvisionInput,
  StudioPresignedUploadInput,
  StudioPresignedUploadResult,
  StudioProjectSaveInput,
  StudioRevealResult,
  StudioRuntimeTestResult,
  StudioSaveResult,
  StudioSkillInstallInput,
  StudioSkillInstallResult,
  StudioSkillTestCancelInput,
  StudioSkillTestConsentInput,
  StudioSkillTestInvokeInput,
  StudioSkillTestResult,
  StudioSkillTestStartInput,
  StudioWorkspaceResult,
} from "./studio-bridge";

export type OcpStudioDesktopApi = Readonly<{
  getEnvironment: () => Promise<StudioEnvironment>;
  requestDesktopHandoff: () => Promise<StudioDesktopHandoffResult>;
  beginOAuth: () => Promise<StudioOAuthBeginResult>;
  openOAuth: (input: StudioOAuthOpenInput) => Promise<void>;
  waitOAuth: () => Promise<StudioOAuthCallbackResult>;
  chooseWorkspace: () => Promise<StudioWorkspaceResult>;
  saveProject: (input: StudioProjectSaveInput) => Promise<StudioSaveResult>;
  savePackage: (input: StudioPackageSaveInput) => Promise<StudioSaveResult>;
  getSigningIdentity: () => Promise<StudioSigningIdentity>;
  provisionSigningIdentity: (input: StudioSigningProvisionInput) => Promise<StudioSigningIdentity>;
  signPackageDraft: (input: StudioPackageSignInput) => Promise<StudioSignedPackageResult>;
  authRequest: (input: StudioAuthRequestInput) => Promise<StudioAuthResponse>;
  cloudRequest: (input: StudioCloudRequestInput) => Promise<StudioCloudResponse>;
  uploadPresigned: (input: StudioPresignedUploadInput) => Promise<StudioPresignedUploadResult>;
  revealLastOutput: () => Promise<StudioRevealResult>;
  installLastBuildToRuntime: () => Promise<StudioRuntimeTestResult>;
  installLastSignedSkillToRuntime: (input: StudioSkillInstallInput) => Promise<StudioSkillInstallResult>;
  startSkillRuntimeTest: (input: StudioSkillTestStartInput) => Promise<StudioSkillTestResult>;
  invokeSkillRuntimeTest: (input: StudioSkillTestInvokeInput) => Promise<StudioSkillTestResult>;
  respondSkillRuntimeConsent: (input: StudioSkillTestConsentInput) => Promise<StudioSkillTestResult>;
  cancelSkillRuntimeTest: (input: StudioSkillTestCancelInput) => Promise<StudioSkillTestResult>;
}>;

const studioApi: OcpStudioDesktopApi = Object.freeze({
  getEnvironment: (): Promise<StudioEnvironment> =>
    ipcRenderer.invoke("ocp:studio:get-environment") as Promise<StudioEnvironment>,
  requestDesktopHandoff: (): Promise<StudioDesktopHandoffResult> =>
    ipcRenderer.invoke("ocp:studio:request-desktop-handoff") as Promise<StudioDesktopHandoffResult>,
  beginOAuth: (): Promise<StudioOAuthBeginResult> =>
    ipcRenderer.invoke("ocp:studio:oauth-begin") as Promise<StudioOAuthBeginResult>,
  openOAuth: (input: StudioOAuthOpenInput): Promise<void> =>
    ipcRenderer.invoke("ocp:studio:oauth-open", input) as Promise<void>,
  waitOAuth: (): Promise<StudioOAuthCallbackResult> =>
    ipcRenderer.invoke("ocp:studio:oauth-wait") as Promise<StudioOAuthCallbackResult>,
  chooseWorkspace: (): Promise<StudioWorkspaceResult> =>
    ipcRenderer.invoke("ocp:studio:choose-workspace") as Promise<StudioWorkspaceResult>,
  saveProject: (input: StudioProjectSaveInput): Promise<StudioSaveResult> =>
    ipcRenderer.invoke("ocp:studio:save-project", input) as Promise<StudioSaveResult>,
  savePackage: (input: StudioPackageSaveInput): Promise<StudioSaveResult> =>
    ipcRenderer.invoke("ocp:studio:save-package", input) as Promise<StudioSaveResult>,
  getSigningIdentity: (): Promise<StudioSigningIdentity> =>
    ipcRenderer.invoke("ocp:studio:get-signing-identity") as Promise<StudioSigningIdentity>,
  provisionSigningIdentity: (input: StudioSigningProvisionInput): Promise<StudioSigningIdentity> =>
    ipcRenderer.invoke("ocp:studio:provision-signing-identity", input) as Promise<StudioSigningIdentity>,
  signPackageDraft: (input: StudioPackageSignInput): Promise<StudioSignedPackageResult> =>
    ipcRenderer.invoke("ocp:studio:sign-package-draft", input) as Promise<StudioSignedPackageResult>,
  authRequest: (input: StudioAuthRequestInput): Promise<StudioAuthResponse> =>
    ipcRenderer.invoke("ocp:studio:auth-request", input) as Promise<StudioAuthResponse>,
  cloudRequest: (input: StudioCloudRequestInput): Promise<StudioCloudResponse> =>
    ipcRenderer.invoke("ocp:studio:cloud-request", input) as Promise<StudioCloudResponse>,
  uploadPresigned: (input: StudioPresignedUploadInput): Promise<StudioPresignedUploadResult> =>
    ipcRenderer.invoke("ocp:studio:upload-presigned", input) as Promise<StudioPresignedUploadResult>,
  revealLastOutput: (): Promise<StudioRevealResult> =>
    ipcRenderer.invoke("ocp:studio:reveal-last-output") as Promise<StudioRevealResult>,
  installLastBuildToRuntime: (): Promise<StudioRuntimeTestResult> =>
    ipcRenderer.invoke("ocp:studio:install-last-build-to-runtime") as Promise<StudioRuntimeTestResult>,
  installLastSignedSkillToRuntime: (input: StudioSkillInstallInput): Promise<StudioSkillInstallResult> =>
    ipcRenderer.invoke("ocp:studio:install-last-signed-skill", input) as Promise<StudioSkillInstallResult>,
  startSkillRuntimeTest: (input: StudioSkillTestStartInput): Promise<StudioSkillTestResult> =>
    ipcRenderer.invoke("ocp:studio:skill-test-start", input) as Promise<StudioSkillTestResult>,
  invokeSkillRuntimeTest: (input: StudioSkillTestInvokeInput): Promise<StudioSkillTestResult> =>
    ipcRenderer.invoke("ocp:studio:skill-test-invoke", input) as Promise<StudioSkillTestResult>,
  respondSkillRuntimeConsent: (input: StudioSkillTestConsentInput): Promise<StudioSkillTestResult> =>
    ipcRenderer.invoke("ocp:studio:skill-test-consent", input) as Promise<StudioSkillTestResult>,
  cancelSkillRuntimeTest: (input: StudioSkillTestCancelInput): Promise<StudioSkillTestResult> =>
    ipcRenderer.invoke("ocp:studio:skill-test-cancel", input) as Promise<StudioSkillTestResult>,
});

contextBridge.exposeInMainWorld("ocpStudio", studioApi);
