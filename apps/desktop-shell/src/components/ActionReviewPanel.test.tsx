import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ActionReviewPanel, type ActionReviewPreview } from "./ActionReviewPanel";

const fixture: ActionReviewPreview = {
  proposalId: "test-proposal",
  taskId: "test-task",
  policyVersion: "ocp.action-policy/1",
  risk: "R2",
  skillId: "email-assistant",
  toolId: null,
  action: "email.send",
  resource: "mailbox:qa",
  reason: "The user requested an email preview",
  reversible: false,
  expiresAt: "2026-10-12T01:00:00Z",
  importantParameters: { to: "qa@example.invalid", subject: "Test only" },
};
describe("Sprint 2 read-only Action Review Presenter", () => {
  it("shows complete R2 review context and disables ALL decisions without trusted host", () => {
    const html = renderToStaticMarkup(<ActionReviewPanel locale="en" proposal={fixture} />);
    expect(html).toContain("email.send");
    expect(html).toContain("mailbox:qa");
    expect(html).toContain("ocp.action-policy/1");
    expect(html).toContain("qa@example.invalid");
    expect(html).toContain("This action affects external data");
    expect(html).toContain("Trusted Desktop review channel unavailable");
    expect(html.match(/disabled=""/g)).toHaveLength(3);
  });
  it("native Windows dialog hint NEVER gives renderer an approval button", () => {
    const html = renderToStaticMarkup(
      <ActionReviewPanel locale="th" proposal={fixture} nativeDialogActive />,
    );
    expect(html).toContain("โปรดยืนยันผ่านหน้าต่าง Windows เท่านั้น");
    expect(html.match(/disabled=""/g)).toHaveLength(3);
    expect(html).not.toContain("onTrustedDecision");
  });
  it("has an accessible no-proposal state and never invents pending approval", () => {
    const html = renderToStaticMarkup(<ActionReviewPanel locale="th" proposal={null} />);
    expect(html).toContain("ยังไม่มีรายการขออนุมัติ");
    expect(html).not.toContain("อนุญาตครั้งเดียว");
  });
});
