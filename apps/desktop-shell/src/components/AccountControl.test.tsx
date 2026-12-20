import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { RuntimeSnapshot } from "../../electron/runtime-bridge";
import { AccountControl } from "./AccountControl";

function snapshot(errorCode: string, status: "failed" | "succeeded" = "failed"): RuntimeSnapshot {
  return {
    account: { signedIn: status === "succeeded", email: "", userId: "", deviceId: "" },
    commandResults: [{ id: "handoff-test", type: "account.auth-handoff", status, errorCode: status === "succeeded" ? "" : errorCode }],
  } as unknown as RuntimeSnapshot;
}

describe("Desktop account handoff error guidance", () => {
  it("describes DNS/proxy failure in Thai without dumping raw HTTP errors", () => {
    const html = renderToStaticMarkup(<AccountControl runtime={snapshot("cloud-dns-failed")} locale="th" storeAvailable />);
    expect(html).toContain("ไม่สามารถเชื่อมต่อ OCP Cloud ได้");
    expect(html).toContain("Proxy");
    expect(html).toContain("cloud-dns-failed");
    expect(html).toContain("ลองเข้าสู่ระบบอีกครั้ง");
    expect(html).not.toContain("result=3");
  });

  it("distinguishes proxy authentication and cloud sign-in failures", () => {
    const proxy = renderToStaticMarkup(<AccountControl runtime={snapshot("cloud-proxy-auth-required")} locale="en" storeAvailable />);
    expect(proxy).toContain("corporate proxy requires authentication");
    const auth = renderToStaticMarkup(<AccountControl runtime={snapshot("authentication-failed")} locale="en" storeAvailable />);
    expect(auth).toContain("request expired or was rejected");
  });

  it("does not show stale errors after sign-in succeeds", () => {
    const html = renderToStaticMarkup(<AccountControl runtime={snapshot("", "succeeded")} locale="en" storeAvailable />);
    expect(html).not.toContain("Cannot connect to OCP Cloud");
  });
});
