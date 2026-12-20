import {
  AssistantRuntimeProvider,
  useExternalStoreRuntime,
  type AppendMessage,
  type DictationAdapter,
  type ThreadMessageLike,
} from "@assistant-ui/react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import type { RuntimeChatMessage, RuntimePreparationDraft } from "../../electron/runtime-bridge";
import { assistantPromptFromAppendMessage, editedRuntimeMessageId, toAssistantThreadMessages } from "../contracts/assistant-runtime";
import "../preparation-draft.css";

type OcpAssistantRuntimeProviderProps = Readonly<{
  children: ReactNode;
  isRunning: boolean;
  isSendDisabled: boolean;
  messages: readonly RuntimeChatMessage[];
  onSubmit: (prompt: string) => Promise<void>;
  onCancel?: () => Promise<void>;
  onEdit?: (messageId: string, prompt: string) => Promise<void>;
  onFeedback?: (messageId: string, feedback: "positive" | "negative") => void;
  onReload?: (messageId: string) => Promise<void>;
  dictation?: DictationAdapter;
  preparationDraft?: RuntimePreparationDraft | null;
  preparationSession?: string;
  onPreparationConsumed?: (id: string) => Promise<void>;
  locale?: string;
}>;

export function OcpAssistantRuntimeProvider({ children, isRunning, isSendDisabled, messages, onSubmit, onCancel, onEdit, onFeedback, onReload, dictation, preparationDraft, preparationSession = "", onPreparationConsumed, locale = "en" }: OcpAssistantRuntimeProviderProps) {
  const projectedMessages = useMemo(() => toAssistantThreadMessages(messages), [messages]);
  const submit = useCallback(async (message: AppendMessage): Promise<void> => {
    const prompt = assistantPromptFromAppendMessage(message);
    if (!prompt) throw new Error("OCP Chat accepts text-only messages");
    await onSubmit(prompt);
    setPreparing(false);
    setChoice(null);
  }, [onSubmit]);
  const edit = useCallback(async (message: AppendMessage): Promise<void> => {
    const prompt = assistantPromptFromAppendMessage(message);
    const messageId = editedRuntimeMessageId(message, messages);
    if (!prompt || !messageId) throw new Error("OCP Chat edit target is unavailable");
    if (!onEdit) throw new Error("OCP Chat editing is unavailable");
    await onEdit(messageId, prompt);
  }, [messages, onEdit]);
  const runtime = useExternalStoreRuntime<ThreadMessageLike>({
    messages: projectedMessages,
    convertMessage: (message) => message,
    isSendDisabled,
    isRunning,
    onNew: submit,
    onEdit: onEdit ? edit : undefined,
    onReload: onReload ? async (parentId) => {
      const fallback = [...messages].reverse().find((message) => message.role === "user")?.id;
      const messageId = parentId ?? fallback;
      if (!messageId) throw new Error("OCP Chat regenerate target is unavailable");
      await onReload(messageId);
    } : undefined,
    onCancel,
    adapters: dictation || onFeedback ? {
      ...(dictation ? { dictation } : {}),
      ...(onFeedback ? {
        feedback: {
          submit: ({ message, type }) => onFeedback(message.id, type),
        },
      } : {}),
    } : undefined,
    unstable_enableToolInvocations: false,
  });

  const sessionRef = useRef(preparationSession);
  const seen = useRef(new Set<string>());
  const acknowledged = useRef(new Set<string>());
  const [choice, setChoice] = useState<RuntimePreparationDraft | null>(null);
  const [preparing, setPreparing] = useState(false);
  useEffect(() => {
    if (sessionRef.current !== preparationSession) {
      sessionRef.current = preparationSession;
      seen.current.clear();
      acknowledged.current.clear();
      setChoice(null);
      setPreparing(false);
      runtime.thread.composer.setText("");
    }
    if (!preparationDraft || !preparationSession) return;
    if (!seen.current.has(preparationDraft.id)) {
      // Polling must never restore a cleared draft or replace user input.
      seen.current.add(preparationDraft.id);
      const composer = runtime.thread.composer.getState();
      if (composer.text.length || composer.attachments.length || isRunning) setChoice(preparationDraft);
      else runtime.thread.composer.setText(preparationDraft.text);
      setPreparing(true);
    }
    if (onPreparationConsumed && !acknowledged.current.has(preparationDraft.id)) {
      acknowledged.current.add(preparationDraft.id);
      void onPreparationConsumed(preparationDraft.id).catch(() => acknowledged.current.delete(preparationDraft.id));
    }
  }, [preparationDraft, preparationSession, onPreparationConsumed, isRunning, runtime]);

  const thai = locale.startsWith("th");
  return <AssistantRuntimeProvider runtime={runtime}>
    <div className="preparation-draft-layout">
    {preparing && <div className="preparation-draft-notice" role="status">
      <span>{thai ? "เตรียม Meeting Notes · ร่างที่แก้ไขได้ ยังไม่ส่ง" : "Meeting Notes preparation · Editable draft, not sent"}</span>
      {choice && <button disabled={isRunning} type="button" onClick={() => { runtime.thread.composer.setText(choice.text); setChoice(null); }}>
        {thai ? "แทนข้อความในช่องด้วยร่าง Meeting Notes" : "Replace composer with Meeting Notes draft"}
      </button>}
    </div>}
    {children}
    </div>
  </AssistantRuntimeProvider>;
}
