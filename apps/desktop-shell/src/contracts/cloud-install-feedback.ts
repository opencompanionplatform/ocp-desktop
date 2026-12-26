import type { RuntimeCloudState } from "../../electron/runtime-bridge";

export function cloudTransferPercent(download?: RuntimeCloudState["download"]): number | undefined {
  const f = download?.feedback;
  if (download?.status === "installed") return 100;
  if (download?.status !== "downloading" || f?.phase !== "transfer" || !f.totalBytes || f.bytes > f.totalBytes) return undefined;
  return Math.min(100, Math.floor(100 * f.bytes / f.totalBytes));
}

export function cloudInstallMessage(reason: string, thai: boolean): string {
  if (["trust-validity-rejected", "revocation-stale"].includes(reason)) return thai ? "ข้อมูลความน่าเชื่อถือของ Store หมดอายุหรือยังไม่ถูกต้อง กรุณารอการอัปเดตแล้วลองใหม่" : "Store trust information is expired or invalid. Try again after it is refreshed.";
  if (reason === "root-pin-mismatch") return thai ? "ไม่สามารถยืนยันแหล่งที่มาของแพ็กเกจได้" : "The package trust root does not match.";
  if (reason === "package-verification-failed") return thai ? "ดาวน์โหลดแล้ว แต่ตรวจสอบความปลอดภัยของแพ็กเกจไม่ผ่าน" : "Downloaded, but package security verification failed.";
  if (reason === "sign-in-required") return thai ? "กรุณาเข้าสู่ระบบก่อนติดตั้ง" : "Sign in before installing.";
  if (reason === "download-stalled" || reason === "download-timeout") return thai ? "การดาวน์โหลดหยุดตอบสนอง กรุณาลองใหม่" : "Download timed out. Please retry.";
  if (reason === "installed-activation-failed") return thai ? "ติดตั้งแล้ว แต่เปิดใช้งานตัวละครไม่สำเร็จ" : "Installed, but character activation failed.";
  return thai ? "ติดตั้งไม่สำเร็จ กรุณาลองใหม่" : "Installation failed. Please retry.";
}
