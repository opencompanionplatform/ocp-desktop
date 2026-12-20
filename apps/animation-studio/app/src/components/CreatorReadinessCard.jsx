import { getCreatorReadiness } from "../features/character/creator-readiness.js";

export default function CreatorReadinessCard({ session, profile, cloudReady, cloudSessionVerified, desktopBridgeAvailable, desktopEnvironment }) {
  const readiness = getCreatorReadiness({ session, profile, cloudReady, cloudSessionVerified, desktopBridgeAvailable, desktopEnvironment });
  return <section className="studio-panel studio-readiness-panel" aria-label="Creator identity and signing readiness">
    <div className="studio-panel-heading">
      <h2>Creator publishing readiness</h2>
      <span>Read-only · no video import required</span>
    </div>
    <div className="studio-readiness-grid">
      <div className="studio-readiness-item">
        <span>Creator Account</span>
        <strong className={readiness.account.code === "signed-in" ? "is-ready" : "is-pending"}>{readiness.account.value}</strong>
        <small>Cloud session only</small>
      </div>
      <div className="studio-readiness-item">
        <span>Active Publisher</span>
        <strong className={readiness.publisher.code === "selected" ? "is-ready" : "is-pending"}>{readiness.publisher.value}</strong>
        <small>{readiness.publisher.detail || "Publisher and signer are separate identities"}</small>
      </div>
      <div className="studio-readiness-item" role="status" aria-live="polite">
        <span>PC Signer</span>
        <strong className={readiness.signer.code === "ready" ? "is-ready" : "is-pending"}>{readiness.signer.value}</strong>
        <small>{readiness.signer.detail || "Not verified as ready"}</small>
      </div>
    </div>
    <p className="studio-readiness-note">Status only. This panel does not change Publisher, create signing keys, enroll this PC or submit anything to Cloud.</p>
  </section>;
}
