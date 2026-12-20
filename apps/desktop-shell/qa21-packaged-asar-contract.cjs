// QA21 offline packaged verification. Extracts CODE from a verified ASAR and
// calls its actual compiled Electron sanitizeCommandResult with synthetic data.
// No app launch, renderer IPC, credentials, Cloud, Windows process or email.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const asar = require("@electron/asar");
const archive = process.argv[2];
if (!archive || !fs.statSync(archive).isFile()) throw Error("QA21_ASAR_MISSING");
function file(name) {
  return asar.extractFile(archive, path.join("dist-electron", "electron", name)).toString("utf8");
}
function check(cond, label) {
  if (!cond) throw Error("QA21_PACKAGED_FAIL_" + label);
}
const main = file("main.js");
const native = file("native-action-review.js");
const bridge = file("runtime-bridge.js");
check(main.includes("Sign out & deny"), "NATIVE_MODAL_SIGNOUT");
check(main.includes("agentConsentSession.invalidate()"), "NATIVE_REVOKE");
check(main.includes('type: "account.sign-out"'), "NATIVE_SIGNOUT_ACTION");
check(native.includes("requestSignOut") && native.includes("allow-once"), "NATIVE_REVIEW_DENY");
check(!/ipcMain\.handle\(["']ocp:(?:approve|allow-once|native-choice|send-real-email)/i.test(main),
  "NO_DIRECT_APPROVAL_IPC");
check(!/["']agent\.email\.send["']/.test(main), "NO_REAL_MAIL_PATH");
check(bridge.includes("sqlcipherAuditSequenceVerified") && bridge.includes("allowsMockAudit"),
  "COMPILED_ELECTRON_QA_AUDIT");

// Isolated CJS module: local contract dependencies are deliberately inert.
// The actual packaged sanitizer and its internal validation helpers execute,
// not an independently rewritten approximation or source file import.
const compiledModule = { exports: {} };
const runtime = {
  module: compiledModule,
  exports: compiledModule.exports,
  require(name) {
    if (name === "node:crypto") return require(name);
    if (name === "node:fs") return require(name);
    if (name === "node:path") return require(name);
    if (name.startsWith("../src/contracts/")) return Object.freeze({});
    throw Error("QA21_UNEXPECTED_COMPILED_DEPENDENCY_" + name);
  },
};
vm.runInNewContext(bridge, runtime, { timeout: 5000, filename: "qa21-sealed-runtime-bridge.js" });
const sanitizer = compiledModule.exports.sanitizeCommandResult;
check(typeof sanitizer === "function", "SANITIZER_EXPORT");
const qaAudit = {
  schema: "ocp.sprint2.qa19.mock-ledger-attestation/1",
  proposalId: "cb20ea54-92b2-452b-a05d-b42c2effa09e",
  bindingSha256: "a".repeat(64),
  sqlcipherAuditSequenceVerified: true,
  sqlcipherAuditEventCount: 4,
  sqlcipherClaimCount: 1,
  sqlcipherEffectCount: 1,
  canResumeExecutionAfterRestart: false,
  externalDelivery: false,
};
const valid = { id: "qa21-mock-1", type: "agent.email-mock.propose", status: "succeeded",
  errorCode: "", qaAudit };
const accepted = sanitizer(valid, 21);
check(accepted && accepted.qaAudit &&
  accepted.qaAudit.sqlcipherClaimCount === 1 &&
  accepted.qaAudit.externalDelivery === false, "REAL_COMPILED_SANITIZER_ACCEPT");
for (const mutation of [
  { ...valid, qaAudit: { ...qaAudit, sqlcipherClaimCount: 2 } },
  { ...valid, qaAudit: { ...qaAudit, externalDelivery: true } },
  { ...valid, qaAudit: { ...qaAudit, receipt: "untrusted" } },
  { ...valid, type: "control.settings.update" },
  { ...valid, status: "failed" },
]) {
  check(sanitizer(mutation, 21) === null, "REAL_COMPILED_SANITIZER_FAIL_CLOSED");
}
check(sanitizer(valid, 20) === null, "REJECT_LEGACY_SCHEMA");
console.log("SPRINT2_QA21_PACKAGED_ASAR_NATIVE=PASS");
console.log("SPRINT2_QA21_PACKAGED_ELECTRON_REAL_SANITIZER=PASS");
console.log("SPRINT2_QA21_PACKAGED_NEGATIVE_MUTATIONS=PASS_6_OF_6");
console.log("SPRINT2_QA21_PACKAGED_REAL_EMAIL=DISABLED");
