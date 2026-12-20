import { createRoot } from "react-dom/client";
import { ChatView } from "../src/components/ChatView";
import type { RuntimeBridgeCommand, RuntimeSnapshot } from "../electron/runtime-bridge";
import "../src/styles.css";

const commands: RuntimeBridgeCommand[] = [];
window.ocpShell = { sendRuntimeCommand: async (command: RuntimeBridgeCommand) => { commands.push(command); return { ok: true, id: "qa-only" }; }, openView: async () => undefined } as unknown as typeof window.ocpShell;
const snapshot: RuntimeSnapshot = {
  schemaVersion: 22, status: "connected",
  appearance: { theme: "solid", locale: "en", fontFamily: "system", textScale: "standard", reduceMotion: false },
  characters: [], chat: { providerId: "offline", status: "offline", sessionId: "qa-session", revision: 0, messages: [], preparationDraft: null },
  preview: { status: "idle", errorCode: "", packageId: "", version: "", clips: [], selectedAnimation: "", isPlaying: false, loop: false, speed: 1, framePngBase64: "", frameWidth: 0, frameHeight: 0 },
  controlCenter: null, commandResults: [],
};
const root = createRoot(document.getElementById("root")!);
const render = (draft = snapshot.chat.preparationDraft, compact = true) => root.render(<ChatView runtime={{ ...snapshot, chat: { ...snapshot.chat, preparationDraft: draft } }} compact={compact} locale="en" />);
Object.assign(window, { preparationTest: { render, commands, snapshot } });
render();
