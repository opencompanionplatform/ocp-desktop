import { useMemo, useState } from "react";
import {
  getDesktopSigningIdentity,
  installDesktopSignedSkillToRuntime,
  revealDesktopStudioOutput,
  savePackageToDesktop,
  signPackageWithDesktop,
} from "../../desktop-bridge.js";
import {
  checkCreatorCloudPackageIdentity,
  reserveCreatorCloudPackageIdentity,
  resolveCreatorCloudSubmission,
  submitCreatorCloudForReview,
  uploadSignedArchiveToCreatorCloud,
  validateCreatorCloudSubmission,
} from "../../creator-cloud.js";
import { buildUnsignedSkillPackage, signedSkillPackageDigest } from "./skill-package-model.js";
import { runSkillStaticPreflight } from "./skill-preflight-model.js";

function formatBytes(bytes) {
  if (!Number.isFinite(bytes)) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / 1024 / 1024).toFixed(2)} MiB`;
}







export default function SkillPackageBuildPanel({ project, access, creatorSession, creatorProfile, disabled = false, onStatus = () => {} }) {
  const [busy, setBusy] = useState(false);
  const [cloudBusy, setCloudBusy] = useState(false);
  const [error, setError] = useState("");
  const [build, setBuild] = useState(null);
  const [install, setInstall] = useState(null);
  const [cloud, setCloud] = useState({ stage: "idle", percent: 0, message: "", submissionId: null });
  const preflight = useMemo(() => runSkillStaticPreflight(project), [project]);
  const projectKey = `${project?.skill?.id || ""}|${project?.skill?.version || ""}|${project?.updatedAt || ""}`;
  const currentBuild = build?.projectKey === projectKey ? build : null;

  async function buildSignedPackage() {
    if (!preflight.valid) {
      setError("Static preflight must pass before build + sign.");
      return;
    }
    setBusy(true);
    setError("");
    setInstall(null);
    try {
      const identity = await getDesktopSigningIdentity();
      if (!identity) throw new Error("Open this Creator Studio inside OCP Desktop and configure a signing identity first.");
      const unsigned = await buildUnsignedSkillPackage(project, identity);
      const signed = await signPackageWithDesktop(unsigned.blob);
      if (!signed) throw new Error("Desktop protected signer is unavailable.");
      const sha256 = await signedSkillPackageDigest(signed);
      const saved = await savePackageToDesktop(signed, unsigned.fileName);
      if (!saved || saved.status !== "saved") throw new Error("Choose a Desktop Studio workspace before saving the signed package.");
      const next = {
        projectKey,
        packageId: unsigned.packageId,
        skillId: unsigned.skillId,
        version: unsigned.version,
        fileName: unsigned.fileName,
        publisherId: identity.publisherId,
        keyId: identity.keyId,
        sha256,
        bytes: signed.size,
        unsignedSha256: unsigned.unsignedSha256,
        signedBlob: signed,
      };
      setBuild(next);
      onStatus(`Built, signed and locally verified ${next.packageId}@${next.version}.`);
    } catch (buildError) {
      setBuild(null);
      setError(buildError instanceof Error ? buildError.message : "Unable to build signed Skill package.");
    } finally {
      setBusy(false);
    }
  }





  async function installSignedPackage() {
    if (!currentBuild) return;
    setBusy(true);
    setError("");
    try {
      const result = await installDesktopSignedSkillToRuntime(currentBuild.sha256);
      if (!result) throw new Error("Desktop signed-Skill install bridge is unavailable.");
      if (result.status === "runtime-unavailable") throw new Error("OCP Runtime is unavailable.");
      if (result.status === "no-signed-skill") throw new Error("The Desktop workspace no longer has the signed Skill build.");
      if (result.status !== "installed") throw new Error(result.error || "Runtime rejected the signed Skill package.");
      if (result.sha256 !== currentBuild.sha256) throw new Error("Installed package digest does not match the signed build shown in Creator Studio.");
      setInstall({ status: "installed", requestId: result.requestId, sha256: result.sha256 });
      onStatus(`Installed exact signed bytes for ${currentBuild.packageId}@${currentBuild.version}.`);
    } catch (installError) {
      setInstall(null);
      setError(installError instanceof Error ? installError.message : "Unable to install signed Skill package.");
    } finally {
      setBusy(false);
    }
  }

  async function publishSignedPackage() {
    if (!currentBuild?.signedBlob || !access?.cloudPublishEnabled) return;
    const accessToken = creatorSession?.accessToken;
    const publisherId = creatorProfile?.publisherId;
    if (!accessToken || !publisherId) {
      setError("Sign in to Creator Cloud before publishing this Skill.");
      return;
    }
    if (currentBuild.publisherId !== publisherId) {
      setError("Desktop signer publisher does not match the Creator Cloud profile.");
      return;
    }
    const activeKey = Array.isArray(creatorProfile?.keys) && creatorProfile.keys.some((key) => key?.status === "active" && key?.keyId === currentBuild.keyId);
    if (!activeKey) {
      setError("The Desktop signing key is not active in Creator Cloud.");
      return;
    }

    setCloudBusy(true);
    setError("");
    setCloud({ stage: "preflight", percent: 2, message: "Verifying exact signed bytes before Cloud upload…", submissionId: null });
    try {
      const digest = await signedSkillPackageDigest(currentBuild.signedBlob);
      if (digest !== currentBuild.sha256) throw new Error("Signed Skill bytes changed after local verification.");
      const displayName = String(project?.skill?.name || project?.skill?.id || "Skill").trim();
      let identity = await checkCreatorCloudPackageIdentity(accessToken, currentBuild.packageId, displayName, publisherId);
      if (["available", "reserved-by-you", "owned-submission"].includes(identity.decision)) {
        identity = await reserveCreatorCloudPackageIdentity(accessToken, currentBuild.packageId, displayName, publisherId);
      }
      if (!["reserved-by-you", "owned-published"].includes(identity.decision)) throw new Error(`Marketplace Package ID is not publishable: ${identity.decision}.`);

      const progress = (item) => setCloud({
        stage: item.stage || "publishing",
        percent: Number(item.percent || 0),
        message: item.message || "Creator Cloud operation in progress…",
        submissionId: item.submissionId || null,
      });
      const recovery = await resolveCreatorCloudSubmission(accessToken, {
        packageId: currentBuild.packageId,
        version: currentBuild.version,
        archiveSha256: currentBuild.sha256,
        sizeBytes: currentBuild.bytes,
      }, publisherId);
      if (recovery.decision === "conflict") {
        throw new Error(`${currentBuild.packageId} v${currentBuild.version} already exists with different package bytes. Increment the Skill version before publishing a different build.`);
      }

      let submission = recovery.submission;
      if (recovery.decision === "new") {
        submission = await uploadSignedArchiveToCreatorCloud(accessToken, {
          blob: currentBuild.signedBlob,
          packageId: currentBuild.packageId,
          version: currentBuild.version,
          publisherId,
          onProgress: progress,
        });
      } else {
        progress({
          stage: `resuming-${submission.status}`,
          percent: submission.status === "review-ready" || submission.status === "published" ? 100 : 76,
          message: `Resuming matching submission · ${submission.packageId} v${submission.version}`,
          submissionId: submission.submissionId,
        });
      }
      if (submission.status === "published") {
        setCloud({ stage: "published", percent: 100, message: `Already published · ${submission.packageId} v${submission.version}`, submissionId: submission.submissionId });
        onStatus(`Matching Skill submission is already published: ${submission.submissionId}.`);
        return;
      }
      if (submission.status === "uploaded") {
        submission = await validateCreatorCloudSubmission(accessToken, submission.submissionId, progress);
      }
      const review = submission.status === "review-ready"
        ? submission
        : await submitCreatorCloudForReview(accessToken, submission.submissionId, progress);
      setCloud({ stage: "review-ready", percent: 100, message: `C8 review ready · ${review.packageId} v${review.version}`, submissionId: review.submissionId });
      onStatus(`Submitted exact signed Skill bytes for C8 review: ${review.submissionId}.`);
    } catch (cloudError) {
      setCloud((current) => ({ ...current, stage: "failed", message: cloudError instanceof Error ? cloudError.message : "Creator Cloud submission failed." }));
      setError(cloudError instanceof Error ? cloudError.message : "Creator Cloud submission failed.");
    } finally {
      setCloudBusy(false);
    }
  }

  return <div className="skill-package-build">
    <ol className="skill-package-use-flow" aria-label="Skill activation steps">
      <li><strong>1 · Test</strong><span>Run Test in OCP above with the production SkillRuntime.</span></li>
      <li><strong>2 · Build + sign</strong><span>Create the exact reviewed .ocp package with your protected Desktop key.</span></li>
      <li><strong>3 · Install & use</strong><span>Install into this Runtime; the Skill catalog refreshes without restarting OCP.</span></li>
      <li><strong>4 · Ask the Pet</strong><span>Use Pet Mini Chat, Voice, or full Chat. OCP selects the reviewed Skill when the request matches; permissions still require consent.</span></li>
    </ol>
    <div className="skill-package-build-actions">
      <button type="button" data-testid="skill-build-sign" onClick={() => void buildSignedPackage()} disabled={disabled || busy || !preflight.valid}>
        {busy && !currentBuild ? "Building…" : "Build + sign Skill"}
      </button>
      <button type="button" data-testid="skill-install-local" onClick={() => void installSignedPackage()} disabled={disabled || busy || !currentBuild}>
        Install & use in OCP
      </button>
      <button type="button" onClick={() => void revealDesktopStudioOutput()} disabled={busy || cloudBusy || !currentBuild}>
        Reveal signed package
      </button>
      {access?.cloudPublishEnabled && <button type="button" data-testid="skill-publish-cloud" onClick={() => void publishSignedPackage()} disabled={disabled || busy || cloudBusy || !currentBuild || !creatorSession?.accessToken || !creatorProfile}>
        {cloudBusy ? `Publishing… ${cloud.percent}%` : "Publish exact build to Creator Cloud"}
      </button>}
    </div>

    {!preflight.valid && <div className="skill-package-build-warning">Static preflight has blocking issues. Fix them before signing.</div>}
    {error && <div className="skill-package-build-error" role="alert">{error}</div>}

    {currentBuild ? <div className="skill-package-build-summary">
      <div><span>Package</span><strong>{currentBuild.packageId}@{currentBuild.version}</strong></div>
      <div><span>Publisher</span><strong>{currentBuild.publisherId}</strong><code data-testid="skill-signing-key-id">{currentBuild.keyId}</code></div>
      <div><span>Signed bytes</span><strong>{formatBytes(currentBuild.bytes)}</strong><small>Desktop signer + package-loader verified</small></div>
      <div className="span-two"><span>Signed package SHA-256</span><code data-testid="skill-signed-sha256">{currentBuild.sha256}</code></div>
      <div className="span-two"><span>Unsigned deterministic candidate SHA-256</span><code>{currentBuild.unsignedSha256}</code></div>
    </div> : <p className="studio-note">The deterministic unsigned candidate is built from normalized `skill/` files. Desktop signs it with the protected Publisher key and locally re-verifies the signed package before returning bytes.</p>}

    {install?.status === "installed" && <div className="skill-package-install-ok">
      <strong>Skill is active in this Runtime.</strong> Runtime installed the exact SHA-256 shown above. Request <code>{install.requestId}</code> completed successfully. You can now use Pet Mini Chat, Voice, or full Chat; OCP exposes only the reviewed ToolSpec and will ask for consent before protected capabilities run.
    </div>}
    {access?.cloudPublishEnabled && <div className="skill-package-install-ok" data-testid="skill-cloud-status">
      Creator Cloud · {cloud.stage} · {cloud.message || `Ready for ${creatorProfile?.publisherId || "signed-in creator"}`}{cloud.submissionId ? <> · <code>{cloud.submissionId}</code></> : null}
    </div>}
    {!access?.cloudPublishEnabled && <p className="studio-note">Creator Cloud Skill publication is disabled for this account. Local build/sign/install remains available.</p>}
  </div>;
}
