/// <reference types="vite/client" />

import type { LocalCharacterInstallResult, LocalEffectInstallResult, ShellBootstrap } from "../electron/preload";
import type { CatalogCharacterVersion } from "./contracts/character-updates";
import type { ShellAppearance } from "./contracts/appearance";
import type { ShellIntent, ShellView } from "./contracts/shell-intent";
import type { StoreDeepLink } from "./contracts/store-deep-link";
import type { RuntimeBridgeCommand, RuntimeSnapshot } from "../electron/runtime-bridge";
import type { SchedulerRequest, SchedulerReply } from "./contracts/agent-scheduler";
import type { NativeApprovalPreview } from "../electron/native-action-review";
import type { CredentialProviderId, CredentialStoreResult } from "../electron/credential-broker";
import type { ChatGPTPlanConnectionSummary } from "../electron/chatgpt-plan-auth";
import type { ChatGPTPlanCoordinatorResult, ChatGPTPlanModel } from "../electron/chatgpt-plan-coordinator";
import type { OnboardingCompletionReason, OnboardingState } from "../electron/onboarding-state";

declare global {
  interface Window {
    ocpShell: Readonly<{
      getBootstrap: () => Promise<ShellBootstrap>;
      completeOnboarding: (reason: OnboardingCompletionReason) => Promise<OnboardingState>;
      openView: (view: ShellView) => Promise<void>;
      openAnimationStudio: () => Promise<void>;
      getCharacterCatalog: () => Promise<readonly CatalogCharacterVersion[]>;
      openStore: () => Promise<void>;
      confirmCharacterUninstall: (packageId: string, version: string, locale: "en" | "th") => Promise<boolean>;
      openAccount: (connectDesktop?: boolean) => Promise<void>;
      openGeminiApiKeys: () => Promise<void>;
      installLocalCharacter: () => Promise<LocalCharacterInstallResult>;
      installLocalEffect: () => Promise<LocalEffectInstallResult>;
      saveAppearance: (appearance: ShellAppearance) => Promise<ShellAppearance>;
      getRuntimeState: () => Promise<RuntimeSnapshot | null>;
      sendRuntimeCommand: (command: RuntimeBridgeCommand) => Promise<string>;
      sendSchedulerCommand?: (request:SchedulerRequest) => Promise<SchedulerReply>;
      storeProviderCredential: (providerId: CredentialProviderId, credential: string) => Promise<CredentialStoreResult>;
      listChatGPTPlanAccounts: () => Promise<readonly ChatGPTPlanConnectionSummary[]>;
      getActiveChatGPTPlanAccount: () => Promise<ChatGPTPlanConnectionSummary | null>;
      signInChatGPTPlan: (profileId?: string) => Promise<ChatGPTPlanCoordinatorResult>;
      selectChatGPTPlanAccount: (profileId: string) => Promise<ChatGPTPlanConnectionSummary | null>;
      signOutChatGPTPlan: (profileId: string) => Promise<boolean>;
      listChatGPTPlanModels: () => Promise<readonly ChatGPTPlanModel[]>;
      onIntent: (listener: (intent: ShellIntent) => void) => () => void;
      onStoreLink: (listener: (link: StoreDeepLink) => void) => () => void;
      onAppearance: (listener: (appearance: ShellAppearance) => void) => () => void;
      onRuntimeState: (listener: (state: RuntimeSnapshot | null) => void) => () => void;
      onNativeApprovalPreview: (listener: (preview: NativeApprovalPreview | null) => void) => () => void;
    }>;
  }
}

export {};
