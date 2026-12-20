// No tokens or user IDs are serialized; session identity stays in memory.
function sessionIdentity(session) {
  const userId = session?.user?.id;
  const token = session?.accessToken;
  return typeof userId === "string" && userId.length && typeof token === "string" && token.length >= 8
    ? userId + "\u0000" + token : null;
}

// Generation advances on every auth transition, even for the same session.
// A response for an older generation cannot change the currently active UI.
export function createCreatorCloudRequestGuard() {
  let epoch = 0;
  let activeIdentity = null;
  const guard = {
    begin(session) {
      activeIdentity = sessionIdentity(session);
      epoch += 1;
      return Object.freeze({ epoch, identity: activeIdentity });
    },
    isCurrent(ticket) {
      return Boolean(ticket && ticket.epoch === epoch && ticket.identity === activeIdentity);
    },
    epoch() { return epoch; },
    capture(session) {
      const identity = sessionIdentity(session);
      return identity && identity === activeIdentity ? Object.freeze({epoch, identity}) : null;
    },
    invalidate() {
      epoch += 1;
      activeIdentity = null;
    },
  };
  return guard;
}

// Auth events issued by the current explicit login are deferred until the
// corresponding password/OAuth operation resolves. Different sessions fail closed.
export function createCreatorCloudExplicitAuthCoordinator(guard) {
  let operation = null;
  let accepted = null;
  let nextId = 0;
  return {
    begin() {
      guard.invalidate();
      accepted = null;
      operation = { id: ++nextId, witnessedIdentity: null, conflict: false };
      return operation;
    },
    observe(event, session) {
      if (operation && event === "SIGNED_IN") {
        const observedIdentity = sessionIdentity(session);
        if (!observedIdentity || (operation.witnessedIdentity !== null && operation.witnessedIdentity !== observedIdentity)) {
          operation.conflict = true;
        } else if (operation.witnessedIdentity === null) {
          operation.witnessedIdentity = observedIdentity;
        }
        return { deferred: true };
      }
      if (operation && event === "INITIAL_SESSION") return { deferred: true };
      if (operation) {
        operation = null;
        accepted = null;
        guard.invalidate();
      }
      if (event === "SIGNED_IN" && accepted && guard.isCurrent(accepted.ticket) &&
        sessionIdentity(session) === accepted.identity) return { deferred: true };
      return { deferred: false };
    },
    complete(op, session) {
      if (!op || op !== operation) return null;
      operation = null;
      const identity = sessionIdentity(session);
      if (!identity || op.conflict || (op.witnessedIdentity !== null && op.witnessedIdentity !== identity)) {
        guard.invalidate();
        accepted = null;
        return null;
      }
      const ticket = guard.begin(session);
      accepted = { ticket, identity };
      return ticket;
    },
    cancel(op) {
      if (!op || op !== operation) return false;
      operation = null;
      accepted = null;
      guard.invalidate();
      return true;
    },
    invalidate() {
      operation = null;
      accepted = null;
      guard.invalidate();
    },
  };
}

// Every Desktop Environment read is bound to the auth generation captured
// when it started, including generic actions and initial Studio load.
// Newer refreshes supersede older reads even within the same session.
export function createDesktopEnvironmentReadGate(getAuthGeneration) {
  let requestGeneration = 0;
  return {
    begin(extraCurrent) {
      const request = ++requestGeneration;
      const auth = getAuthGeneration();
      return () => requestGeneration === request &&
        getAuthGeneration() === auth &&
        (typeof extraCurrent !== "function" || extraCurrent() === true);
    },
    invalidate() { requestGeneration += 1; },
  };
}

// Read-only Desktop bridge state must not commit after sign-out or session change.
// This guard is used by both explicit signer finalization and onboarding.
export async function readCurrentDesktopEnvironment(read, isCurrent, commit) {
  if (typeof isCurrent !== "function" || !isCurrent()) return null;
  const environment = await read();
  if (!isCurrent()) return null;
  if (typeof commit === "function") commit(environment);
  return environment;
}

// Common guarded commit point for explicit Link PC and Creator Workspace responses.
// Remote effects may have completed; stale results are never applied to local UI.
export async function applyCurrentCreatorCloudResult(operation, isCurrent, apply) {
  if (typeof isCurrent !== "function" || !isCurrent()) return null;
  const result = await operation();
  if (!isCurrent()) return null;
  if (typeof apply === "function") apply(result);
  return result;
}

export async function readVerifiedCreatorPublishers(accessToken, lookup, {
  onVerified, onInvalidated, now = Date.now, isCurrent = () => true
} = {}) {
  const current = () => isCurrent() === true;
  if (!current()) throw new Error("STALE_CREATOR_LOOKUP");
  if (typeof onInvalidated === "function") onInvalidated();
  try {
    if (typeof accessToken !== "string" || accessToken.length < 8 || typeof lookup !== "function")
      throw new Error("CREATOR_SESSION_INVALID");
    const result = await lookup(accessToken);
    if (!current()) throw new Error("STALE_CREATOR_LOOKUP");
    if (!Array.isArray(result)) throw new Error("PUBLISHER_RESPONSE_INVALID");
    if (typeof onVerified === "function") onVerified(now());
    return result;
  } catch (error) {
    // An old request MUST NOT invalidate a newer successful session.
    if (current() && typeof onInvalidated === "function") onInvalidated();
    throw error;
  }
}
