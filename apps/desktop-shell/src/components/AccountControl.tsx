import { ChevronDown, Cloud, Library, LogOut, MonitorSmartphone, ShieldCheck, ShieldOff, UserRound } from "lucide-react";
import { useEffect, useRef, useState, type ReactElement } from "react";

import type { RuntimeSnapshot } from "../../electron/runtime-bridge";
import type { LocaleName } from "../contracts/appearance";
import { translate } from "../i18n";

type Props = Readonly<{
  runtime: RuntimeSnapshot | null;
  locale: LocaleName;
  storeAvailable: boolean;
  compact?: boolean;
}>;

export function AccountControl({ runtime, locale, storeAvailable, compact = false }: Props): ReactElement {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [meetingNotesDraft, setMeetingNotesDraft] = useState("");
  const [useLocalModel, setUseLocalModel] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  // Sign-out is a safety action: pending native consent must never trap the
  // session behind the renderer's ordinary in-flight command busy state.
  const signingOutRef = useRef(false);
  const releaseActionBusy = (): void => {
    if (!signingOutRef.current) setBusy(false);
  };
  const account = runtime?.account;
  const signedIn = account?.signedIn === true;
  const latestAccountResult = [...(runtime?.commandResults ?? [])].reverse().find(
    (result) => result.type === "account.auth-handoff" || result.type === "account.sign-out",
  );
  const agentSessionResult = [...(runtime?.commandResults ?? [])].reverse().find(
    (result) => ["account.agent-enable", "account.agent-disable", "account.sign-out", "account.auth-handoff"].includes(result.type),
  );
  const agentResult = agentSessionResult?.type === "account.agent-enable" || agentSessionResult?.type === "account.agent-disable"
    ? agentSessionResult : undefined;
  // A prior account/Cloud generation is NEVER a current proof. Shell result
  // is just UX context; actual Native/Kernel authorization is independent.
  const agentRequested = agentResult?.type === "account.agent-enable" && agentResult.status === "accepted";
  const loginError = !signedIn && latestAccountResult?.type === "account.auth-handoff" && latestAccountResult.status === "failed"
    ? latestAccountResult.errorCode
    : "";
  const errorMessageKey = loginError === "cloud-dns-failed" ? "dns"
    : loginError === "cloud-network-unreachable" ? "network"
      : loginError === "cloud-tls-failed" ? "tls"
        : loginError === "cloud-timeout" ? "timeout"
          : loginError === "cloud-proxy-auth-required" ? "proxy"
            : loginError === "authentication-failed" ? "auth"
              : loginError === "cloud-server-unavailable" ? "server"
                : "generic";
  const label = account?.email || account?.userId || translate(locale, "account.account", "Account");
  const initial = label.trim().slice(0, 1).toUpperCase() || "U";
  const cloudSyncStatus = runtime?.cloud?.sync.status;
  const cloudSyncLabel = cloudSyncStatus === "syncing"
    ? translate(locale, "library.syncing", "Syncing…")
    : cloudSyncStatus === "synced"
      ? translate(locale, "library.sync.synced", "Synced")
      : cloudSyncStatus === "error"
        ? translate(locale, "library.sync.error", "Sync error")
        : account?.deviceId
          ? translate(locale, "account.sync_ready", "Ready")
          : translate(locale, "account.device_pending", "Device registration pending");

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent): void => {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent): void => { if (event.key === "Escape") setOpen(false); };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => { document.removeEventListener("pointerdown", onPointer); document.removeEventListener("keydown", onKey); };
  }, [open]);

  const openAccount = (): void => {
    setOpen(false);
    void window.ocpShell.openAccount(false).catch(() => undefined);
  };
  const openSignIn = (): void => {
    setOpen(false);
    void window.ocpShell.openAccount(true).catch(() => undefined);
  };
  const toggleAgentCloudProof = (): void => {
    if (!signedIn || busy) return;
    // Consent is enforced by a native dialog in Electron MAIN, not by a
    // renderer-owned boolean or browser confirm that could be bypassed.
    setBusy(true);
    const type = agentRequested ? "account.agent-disable" : "account.agent-enable";
    void window.ocpShell.sendRuntimeCommand({ type })
      .catch(() => undefined).finally(releaseActionBusy);
  };
  const prepareMeetingNotes = (): void => {
    if (!signedIn || !agentRequested || busy) return;
    const notes = meetingNotesDraft.trim();
    if (!notes || new TextEncoder().encode(notes).length > 6000) return;
    setBusy(true);
    void window.ocpShell.sendRuntimeCommand({ type: "agent.meeting-notes.prepare", notes, useLocalModel })
      .then(() => { setMeetingNotesDraft(""); setOpen(false); })
      .catch(() => undefined).finally(releaseActionBusy);
  };
  const runMockEmailQA = (): void => {
    if (!signedIn || !agentRequested || busy) return;
    setBusy(true);
    void window.ocpShell.sendRuntimeCommand({ type: "agent.email-mock.propose" })
      .catch(() => undefined).finally(releaseActionBusy);
  };
  const mockEmailResult = [...(runtime?.commandResults ?? [])].reverse().find(
    (item) => item.type === "agent.email-mock.propose",
  );
  const signOut = (): void => {
    // This must be able to preempt an outstanding native Agent consent.
    // Electron MAIN invalidates the consent ticket BEFORE queuing sign-out.
    if (!signedIn || signingOutRef.current) return;
    signingOutRef.current = true;
    setBusy(true);
    setOpen(false);
    void window.ocpShell.sendRuntimeCommand({ type: "account.sign-out" })
      .catch(() => undefined)
      .finally(() => { signingOutRef.current = false; setBusy(false); });
  };

  if (!signedIn) {
    return <div className="account-sign-in-control">
      <button className={`account-sign-in ${compact ? "is-compact" : ""}`} disabled={!storeAvailable || busy} onClick={openSignIn} title={!storeAvailable ? translate(locale, "account.store_unavailable", "OCP Store is unavailable") : undefined} type="button">
        <UserRound size={16} />
        {!compact && translate(locale, "account.sign_in", "Sign in")}
      </button>
      {loginError && <div className="account-login-error" role="alert">
        <strong>{translate(locale, "account.cloud_connection_failed", "Cannot connect to OCP Cloud")}</strong>
        <p>{translate(locale, `account.cloud_error.${errorMessageKey}`, "Desktop sign-in failed. Please check your connection and try again.")}</p>
        <small>{loginError}</small>
        <button disabled={!storeAvailable || busy} onClick={openSignIn} type="button">
          {translate(locale, "account.retry_desktop_sign_in", "Try signing in again")}
        </button>
      </div>}
    </div>;
  }

  return <div className={`account-control ${compact ? "is-compact" : ""}`} ref={rootRef}>
    <button aria-expanded={open} aria-haspopup="menu" className="account-trigger" onClick={() => setOpen((value) => !value)} type="button">
      <span className="account-avatar">{initial}</span>
      {!compact && <span className="account-label">{label}</span>}
      <ChevronDown className={open ? "is-open" : ""} size={14} />
    </button>
    {open && <div className="account-menu" role="menu">
      <div className="account-menu-identity"><span className="account-avatar">{initial}</span><div><strong>{label}</strong><small>{translate(locale, "account.cloud_connected", "OCP Cloud account")}</small></div></div>
      <button onClick={openAccount} role="menuitem" type="button"><UserRound size={16} />{translate(locale, "account.my_account", "My Account")}</button>
      <button onClick={() => { setOpen(false); void window.ocpShell.openView("library"); }} role="menuitem" type="button"><Library size={16} />{translate(locale, "account.my_library", "My Library")}</button>
      <div className="account-menu-status"><Cloud size={16} /><span>{translate(locale, "account.cloud_sync", "Cloud Sync")}<small>{cloudSyncLabel}</small></span></div>
      <button onClick={openAccount} role="menuitem" type="button"><MonitorSmartphone size={16} />{translate(locale, "account.devices", "Devices")}</button>
      <button disabled={busy} onClick={toggleAgentCloudProof} role="menuitem" type="button">
        {agentRequested ? <ShieldOff size={16} /> : <ShieldCheck size={16} />}
        {agentRequested
          ? (locale === "th" ? "หยุดทดลอง Agent Cloud" : "Stop Agent Cloud proof")
          : (locale === "th" ? "ทดลองยืนยัน Agent Cloud…" : "Try Agent Cloud proof…")}
      </button>
      {agentRequested && <div className="account-agent-notes-preview" style={{ padding: "8px 12px" }}>
        <label htmlFor="ocp-agent-meeting-notes" style={{ display: "block", marginBottom: 5, fontSize: 12 }}>
          {locale === "th" ? "Meeting Notes (ทดลอง)" : "Meeting Notes (preview)"}
        </label>
        <textarea
          id="ocp-agent-meeting-notes"
          aria-label={locale === "th" ? "บันทึกการประชุม" : "Meeting notes"}
          value={meetingNotesDraft}
          onChange={(event) => setMeetingNotesDraft(event.target.value)}
          placeholder={locale === "th" ? "สรุป: ...\nมติ: ...\nงาน: ... | ผู้รับผิดชอบ: ..." : "Summary: ...\nDecision: ...\nAction: ... | owner: ..."}
          rows={4}
          maxLength={6000}
          style={{ width: "100%", maxWidth: "100%", boxSizing: "border-box", resize: "vertical" }}
        />
        <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, marginBottom: 8 }}>
          <input type="checkbox" checked={useLocalModel} onChange={(event) => setUseLocalModel(event.target.checked)} />
          {locale === "th" ? "ใช้ Ollama ในเครื่อง (ทดลอง — ต้องติดตั้งโมเดล)" : "Use local Ollama (preview; model required)"}
        </label>
        <button type="button" disabled={busy || !meetingNotesDraft.trim() || new TextEncoder().encode(meetingNotesDraft).length > 6000} onClick={prepareMeetingNotes}>
          {locale === "th" ? "เตรียมบันทึก (ต้องยืนยันสิทธิ์)" : "Prepare notes (confirm)"}
        </button>
      </div>}
      {agentRequested && <div className="account-agent-mock-qa" style={{ padding: "8px 12px" }}>
        <button type="button" disabled={busy} onClick={runMockEmailQA}>
          {locale === "th" ? "ทดสอบอนุมัติ Mock Email (ไม่ส่งจริง)" : "Test Mock Email Approval (no send)"}
        </button>
        {mockEmailResult && <small role="status">{mockEmailResult.status}{mockEmailResult.errorCode ? ` · ${mockEmailResult.errorCode}` : ""}</small>}
      </div>}
      {agentResult?.status === "failed" && <small role="status">{locale === "th" ? "Agent ยังไม่พร้อมใช้งาน" : "Agent proof unavailable"} · {agentResult.errorCode}</small>}
      {agentRequested && <small>{locale === "th" ? "ส่งคำขอยืนยันแล้ว · ยังไม่เปิดสิทธิ์ทำงาน" : "Proof requested · no action permission"}</small>}
      <div className="account-menu-separator" />
      <button className="danger" onClick={signOut} role="menuitem" type="button"><LogOut size={16} />{translate(locale, "account.sign_out", "Sign out")}</button>
    </div>}
  </div>;
}
