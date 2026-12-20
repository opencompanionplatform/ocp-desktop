import type { ReactNode } from "react";

/**
 * Sprint 2 source-only view. The renderer displays verified Kernel proposal
 * metadata; a future Electron MAIN permission broker MUST authenticate each
 * decision and bind it to a native OS user gesture before any effect.
 * This component grants NO capability and performs NO execution.
 */
export type ActionReviewRisk = "R0" | "R1" | "R2" | "R3";
export type ActionReviewDecision = "allow-once" | "deny" | "cancel-task";

export type ActionReviewPreview = Readonly<{
  proposalId: string;
  policyVersion: string;
  taskId: string;
  skillId?: string | null;
  toolId?: string | null;
  action: string;
  resource: string;
  reason: string;
  risk: ActionReviewRisk;
  reversible: boolean;
  expiresAt: string;
  importantParameters: Readonly<Record<string, string>>;
}>;

export type ActionReviewPanelProps = Readonly<{
  proposal: ActionReviewPreview | null;
  locale: "th" | "en";
  /** ONLY supply from a trusted, separately authorized host review channel. */
  onTrustedDecision?: (proposalId: string, decision: ActionReviewDecision) => void;
  isSubmitting?: boolean;
  /** Presentation only; the OS dialog owns the decision, not this renderer. */
  nativeDialogActive?: boolean;
}>;

export function ActionReviewPanel({
  proposal, locale, onTrustedDecision, isSubmitting = false, nativeDialogActive = false,
}: ActionReviewPanelProps): ReactNode {
  const th = locale === "th";
  if (!proposal) {
    return <section aria-label="Action Review" className="ocp-action-review" role="region">
      <strong>{th ? "ตรวจสอบก่อนดำเนินการ" : "Action Review"}</strong>
      <p>{th ? "ยังไม่มีรายการขออนุมัติ" : "No pending action proposals"}</p>
    </section>;
  }
  const high = proposal.risk === "R2" || proposal.risk === "R3";
  const disabled = !onTrustedDecision || isSubmitting;
  return <section aria-label="Action Review" className="ocp-action-review" role="region"
    style={{ display: "grid", gap: 8, padding: 12 }}>
    <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
      <strong>{th ? "ตรวจสอบการกระทำของ Agent" : "Review Agent action"}</strong>
      <span aria-label="Risk level">{proposal.risk}</span>
    </div>
    {high && <p role="alert">{th
      ? "มีผลต่อข้อมูลหรือบุคคลอื่น ต้องได้รับอนุมัติจากผู้ใช้"
      : "This action affects external data or people and requires explicit approval."}</p>}
    <dl style={{ display: "grid", gridTemplateColumns: "max-content 1fr", gap: 8 }}>
      <dt>{th ? "งาน" : "Task"}</dt><dd>{proposal.taskId}</dd>
      <dt>{th ? "สกิล" : "Skill"}</dt><dd>{proposal.skillId || "—"}</dd>
      <dt>{th ? "เครื่องมือ" : "Tool/MCP"}</dt><dd>{proposal.toolId || "—"}</dd>
      <dt>{th ? "การกระทำ" : "Action"}</dt><dd>{proposal.action}</dd>
      <dt>{th ? "เป้าหมาย" : "Resource"}</dt><dd>{proposal.resource}</dd>
      <dt>{th ? "เหตุผล" : "Reason"}</dt><dd>{proposal.reason}</dd>
      <dt>{th ? "ย้อนกลับได้" : "Reversible"}</dt>
      <dd>{proposal.reversible ? (th ? "ได้" : "Yes") : (th ? "ไม่ได้" : "No")}</dd>
      <dt>{th ? "หมดอายุ" : "Expires"}</dt><dd>{proposal.expiresAt}</dd>
      <dt>{th ? "นโยบาย" : "Policy"}</dt><dd>{proposal.policyVersion}</dd>
    </dl>
    <details>
      <summary>{th ? "ดูพารามิเตอร์ทั้งหมดที่อนุญาตให้แสดง" : "Inspect review-safe parameters"}</summary>
      <dl>
        {Object.entries(proposal.importantParameters).map(([k, v]) =>
          <div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}
      </dl>
    </details>
    {!onTrustedDecision && <p role="status">{nativeDialogActive
      ? (th ? "โปรดยืนยันผ่านหน้าต่าง Windows เท่านั้น — ปุ่มในหน้านี้ใช้อนุมัติไม่ได้"
        : "Use the Windows native dialog to decide. Renderer buttons cannot approve.")
      : (th ? "รอช่องยืนยันตัวตนผู้ใช้จาก Desktop — ยังไม่สามารถอนุมัติได้"
        : "Trusted Desktop review channel unavailable — approval disabled.")}</p>}
    <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
      <button type="button" disabled={disabled}
        onClick={() => onTrustedDecision?.(proposal.proposalId, "allow-once")}>
        {th ? "อนุญาตครั้งเดียว" : "Allow once"}
      </button>
      <button type="button" disabled={disabled}
        onClick={() => onTrustedDecision?.(proposal.proposalId, "deny")}>
        {th ? "ปฏิเสธ" : "Deny"}
      </button>
      <button type="button" disabled={disabled}
        onClick={() => onTrustedDecision?.(proposal.proposalId, "cancel-task")}>
        {th ? "ยกเลิกงาน" : "Cancel task"}
      </button>
    </div>
  </section>;
}
