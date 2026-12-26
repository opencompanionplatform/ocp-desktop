// Wizard V2 defaults only in DEV or the isolated Staging configuration.
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export function studioWizardAvailable(env = {}, portalUrl = "") {
  return env.DEV === true || env.VITE_OCP_STUDIO_WIZARD_PREVIEW === "true" || studioWizardDefaultsToV2(env, portalUrl);
}
const STUDIO_WIZARD_PREFERENCE_KEY = "ocp.studio.workflow.v2";
export function studioWizardDefaultsToV2(env = {}, portalUrl = "") {
  if (env.DEV === true) return true;
  // Only the managed DEV runner can set the isolated Staging default flag.
  // Bind that flag to its configured HTTPS portal, without embedding a
  // Staging endpoint in a Production asset or switching Production UX.
  if (env.VITE_OCP_STUDIO_WIZARD_DEFAULT !== "true") return false;
  try {
    const url = new URL(portalUrl);
    const configured = new URL(env.VITE_OCP_CREATOR_PORTAL_URL);
    return url.protocol === "https:" && configured.protocol === "https:" &&
      !url.username && !url.password && !configured.username && !configured.password &&
      url.pathname === "/" && configured.pathname === "/" &&
      !url.search && !url.hash && !configured.search && !configured.hash &&
      url.origin === configured.origin;
  } catch { return false; }
}
export function studioWizardInitial(env, portalUrl, search = "", storage) {
  if (!studioWizardAvailable(env, portalUrl)) return false;
  if (studioWizardDefaultsToV2(env, portalUrl)) {
    try {
      const saved = (storage ?? globalThis.localStorage)?.getItem(STUDIO_WIZARD_PREFERENCE_KEY);
      if (saved === "classic" || saved === "wizard") return saved === "wizard";
    } catch { /* A blocked preference store must never prevent startup. */ }
  }
  const requested = new URLSearchParams(search).get("ux");
  if (requested === "classic") return false;
  if (requested === "wizard") return true;
  return studioWizardDefaultsToV2(env, portalUrl);
}
export function rememberStudioWizardPreference(enabled, env, portalUrl, storage) {
  if (!studioWizardDefaultsToV2(env, portalUrl)) return;
  try { (storage ?? globalThis.localStorage)?.setItem(STUDIO_WIZARD_PREFERENCE_KEY, enabled ? "wizard" : "classic"); }
  catch { /* Explicit selection still applies to the current session. */ }
}
export function creatorPortalWizardUrl(base, submissionId) {
  if (!UUID.test(String(submissionId ?? ""))) return null;
  try {
    const url = new URL(base);
    if (url.username || url.password || !(url.protocol === "https:" || (url.protocol === "http:" && ["localhost", "127.0.0.1"].includes(url.hostname)))) return null;
    url.search = "";
    url.searchParams.set("wizard", "1");
    url.searchParams.set("submission", submissionId);
    url.hash = "";
    return url.href;
  } catch { return null; }
}
export function wizardProjectKey(project, session, profile) {
  return JSON.stringify([session?.user?.id ?? "", profile?.publisherId ?? "", project?.id ?? "", project?.version ?? "", project?.name ?? ""]);
}
export function matchingProjectSubmission(items, project, publisherId) {
  if (!Array.isArray(items) || !publisherId) return null;
  return items.find(item => item?.packageId === project?.id && item?.version === project?.version &&
    (!item.publisherId || item.publisherId === publisherId) && UUID.test(String(item.submissionId ?? ""))) ?? null;
}
// The account bootstrap may legitimately return "online" after finding no pending
// uploads. The V2 preflight has a separate, current-project Cloud receipt, which
// must keep a published or review-ready submission available for navigation.
export function wizardProjectCloudState({check,projectKey,project,publisherId,cloudState}) {
  if (!check || check.key !== projectKey || check.session !== "verified") return cloudState;
  const submission = matchingProjectSubmission([check.submission],project,publisherId);
  if (!submission || !["uploaded","validated","review-ready","published","rejected"].includes(submission.status)) return cloudState;
  const busy = ["identity","version","building","signing","hashing","authorizing","uploading","completing","validating","submitting-review"];
  if (busy.includes(cloudState?.status)) return cloudState;
  const ranks = {uploaded:1,validated:2,"review-ready":3,published:4,rejected:4};
  const same = cloudState?.submissionId === submission.submissionId && cloudState?.packageId === submission.packageId && cloudState?.version === submission.version;
  if (same && !["published","rejected"].includes(submission.status) &&
      (cloudState.status === "error" || (ranks[cloudState.status] ?? 0) > ranks[submission.status])) return cloudState;
  return {status:submission.status,stage:submission.status,
    percent:["published","review-ready"].includes(submission.status)?100:submission.status==="validated"?96:submission.status==="uploaded"?86:0,
    submissionId:submission.submissionId,packageId:submission.packageId,version:submission.version,
    message:"Creator Cloud · "+submission.status+" · "+submission.packageId+" v"+submission.version};
}
export function wizardQcTarget(issue, names, labelFor) {
  const text = String(issue);
  const entries = names.map(name => ({name,label:labelFor(name)})).sort((a,b)=>b.label.length-a.label.length);
  const match = entries.find(({label}) => text.startsWith(label + " "));
  const name = match?.name;
  if (text.startsWith("Standard source")) return {step:1,name:null};
  if (text.startsWith("Locked Idle") || text.startsWith("Character master")) return {step:3,name:"idle"};
  if (/directional artwork/.test(text)) return {step:1,name:name ?? null};
  if (!name) return null;
  const suffix=text.slice(match.label.length);
  if (/source is missing/.test(suffix)) return {step:1,name};
  if (/sheet (?:has not|grid)/.test(suffix)) return {step:4,name};
  if (/locked canvas|locked reference|master scale|cleanup/.test(suffix)) return {step:3,name};
  if (/sampled|sampling|FPS|64-frame|frame count|loop window|ready pose/.test(suffix)) return {step:2,name};
  return null;
}
export function wizardIdentityState(identity, project, now = Date.now()) {
  const name = String(project?.name ?? "").trim().replace(/\s+/g," ");
  if (identity?.packageId !== String(project?.id ?? "").trim().toLowerCase() || identity?.displayName !== name) return "unchecked";
  if (identity.decision === "owned-published") return "ready";
  if (identity.decision === "reserved-by-you") {
    const expires = Date.parse(identity.reservationExpiresAt ?? "");
    return Number.isFinite(expires) && expires > now ? "ready" : "expired";
  }
  return identity.decision || "unchecked";
}
export function wizardPublishingChecks({project, session, profile, desktopBridgeAvailable, desktopEnvironment, cloudReady, identity, check, projectKey, qcIssues = [], now = Date.now()}) {
  const account=Boolean(cloudReady && session?.accessToken && session?.user?.id);
  const publisher=account && Boolean(profile?.publisherId);
  const current=check?.key === projectKey ? check : null;
  const idState=wizardIdentityState(identity,project,now);
  const signer=publisher && desktopBridgeAvailable && desktopEnvironment?.signingAvailable === true && desktopEnvironment?.signingPublisherId === profile.publisherId;
  const ver=current?.version;
  const validLocal=/^character\.[a-z0-9]+(?:-[a-z0-9]+)*$/.test(project?.id ?? "") && /^\d+\.\d+\.\d+$/.test(project?.version ?? "") && String(project?.name ?? "").trim().length>=2;
  const identityReady=publisher && idState==="ready" && current?.identity==="checked";
  const accountReady=account && current?.session==="verified";
  return [
    {id:"account",label:"Creator Account",ready:accountReady,detail:account?(accountReady?"Cloud session verified":"Recheck Cloud session"):"Sign in using the top bar",action:account?"check":null},
    {id:"publisher",label:"Active Publisher",ready:publisher && accountReady,detail:profile?.publisherId || "Select or create Publisher in the top bar"},
    {id:"signer",label:"PC Signer",ready:signer,detail:signer?"Protected signer matches Publisher; signed key and endorsement verified by Cloud":"Link or select the correct PC signing identity",action:!signer&&publisher&&desktopBridgeAvailable?"link":null},
    {id:"identity",label:"Marketplace identity",ready:identityReady,detail:!validLocal?"Complete package ID, version and name":idState==="ready"?"Reservation / publisher ownership":idState==="available"?"Available — reserve before upload":idState==="expired"?"Reservation expired":idState==="unchecked"?"Check Marketplace":idState,action:publisher&&validLocal?(["available","expired","owned-submission"].includes(idState)?"reserve":"check"):null},
    {id:"version",label:"Package version",ready:publisher&&ver?.status==="available",detail:ver?.status==="available"?"Available":ver?.status==="conflict"?"Version already "+ver.conflict.status:ver?.status==="error"?"Could not verify version":"Check version availability",action:publisher?(ver?.status==="conflict"&&ver.conflict.suggestedVersion?"suggest":"check"):null},
    {id:"qa",label:"Local QUALITY / QA",ready:qcIssues.length===0,detail:qcIssues.length?qcIssues.length+" local QA issue(s)":"QC checks complete",action:qcIssues.length?"qa":null},
  ];
}
