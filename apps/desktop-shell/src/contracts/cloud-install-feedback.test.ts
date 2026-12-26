import { describe, it, expect } from "vitest";
import { cloudTransferPercent, cloudInstallMessage } from "./cloud-install-feedback";
import type { RuntimeCloudState } from "../../electron/runtime-bridge";
const download = (status: RuntimeCloudState["download"]["status"], phase: NonNullable<RuntimeCloudState["download"]["feedback"]>["phase"], bytes: number, totalBytes: number): RuntimeCloudState["download"] => ({status, packageId:"character.nene",version:"1.0.1",feedback:{phase,bytes,totalBytes,reason:""}});
describe("Cloud install feedback", () => {
  it("uses actual received bytes and floors percentages", () => expect(cloudTransferPercent(download("downloading","transfer",25,100))).toBe(25));
  it("does not invent progress for unknown length", () => expect(cloudTransferPercent(download("downloading","transfer",25,0))).toBeUndefined());
  it("does not pretend verification has measurable progress", () => expect(cloudTransferPercent(download("downloading","verifying",100,100))).toBeUndefined());
  it("reports 100% only for completed transfer or installed result", () => {expect(cloudTransferPercent(download("downloading","transfer",100,100))).toBe(100);expect(cloudTransferPercent(download("installed","installed",0,0))).toBe(100);expect(cloudTransferPercent(download("error","error",100,100))).toBeUndefined();});
  it("explains trust validity rejection in both languages", () => {expect(cloudInstallMessage("trust-validity-rejected",true)).toContain("หมดอายุ");expect(cloudInstallMessage("trust-validity-rejected",false)).toContain("expired");});
});
