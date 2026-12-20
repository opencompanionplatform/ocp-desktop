// QA20 sealed, nonpublishable ASAR inspection. Static only: source and
// packaged strings must agree; not a substitute for real hostile IPC probes.
const asar = require("@electron/asar");
const fs = require("node:fs");
const path = require("node:path");
const archive=process.argv[2];
if (!archive || !fs.existsSync(archive)) throw new Error("QA20_PACKAGE_MISSING");
const main=asar.extractFile(archive,path.join("dist-electron","electron","main.js")).toString("utf8");
const native=asar.extractFile(archive,path.join("dist-electron","electron","native-action-review.js")).toString("utf8");
const bridge=asar.extractFile(archive,path.join("dist-electron","electron","runtime-bridge.js")).toString("utf8");
function must(condition,name) {
  if (!condition) throw new Error("QA20_PACKAGE_"+name+"_MISSING");
}
must(main.includes("Sign out & deny"),"OS_MODAL_DENY_OPTION");
must(main.includes("agentConsentSession.invalidate()"),"SESSION_INVALIDATION");
must(main.includes('type: "account.sign-out"'),"NATIVE_ONLY_SIGNOUT_QUEUE");
must(main.includes("Agent account changed while requesting consent"),"STALE_ACCOUNT_REJECTION");
must(main.includes("invalid runtime command"),"RENDERER_SANITIZER");
must(native.includes("requestSignOut") && native.includes("allow-once") && native.includes("cancel-task"),"NONFORGEABLE_NATIVE_DECISION");
must(native.includes("nonce") && native.includes("expiresAt"),"CONSENT_CHALLENGE");
must(bridge.includes("sanitizeRuntimeBridgeCommand"),"CAPABILITY_BRIDGE");
must(!/ipcMain\.handle\(["']ocp:(?:approve|allow-once|native-choice|send-real-email)/i.test(main),"NO_DIRECT_APPROVAL_IPC");
must(!/["']agent\.email\.send["']/.test(main),"NO_REAL_EMAIL_ACTION");
console.log("SPRINT2_QA20_PACKAGED_NATIVE_SIGNOUT_DENY=PASS_ASAR_STATIC");
console.log("SPRINT2_QA20_PACKAGED_CONSENT_FENCE=PASS_ASAR_STATIC");
console.log("SPRINT2_QA20_PACKAGED_NO_DIRECT_APPROVAL=PASS_ASAR_STATIC");
