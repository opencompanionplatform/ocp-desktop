/** Fail-closed Electron MAIN session fence for asynchronous Agent consent.
 * This is not the approval authority. Native Kernel re-verifies its own lease.
 * It prevents a dialog created for an earlier observed desktop session from
 * submitting a command after sign-out, account switch, or runtime disconnect.
 */
export type AgentConsentAccount = Readonly<{
  signedIn: boolean;
  userId: string;
  deviceId: string;
}>;

export class AgentConsentSessionFence {
  private revision = 0;
  private ownerKey = "";

  observe(account: AgentConsentAccount | null | undefined): void {
    const next = account?.signedIn && account.userId && account.deviceId
      ? JSON.stringify([account.userId, account.deviceId])
      : "";
    if (next !== this.ownerKey) {
      this.ownerKey = next;
      this.revision += 1;
    }
  }

  /** Called BEFORE an explicit logout / disable Agent command is forwarded. */
  invalidate(): void {
    this.revision += 1;
    this.ownerKey = "";
  }

  capture(): number | null {
    return this.ownerKey ? this.revision : null;
  }

  isCurrent(ticket: number | null, account: AgentConsentAccount | null | undefined): boolean {
    if (ticket === null || ticket !== this.revision || !this.ownerKey ||
        !account?.signedIn || !account.userId || !account.deviceId) return false;
    return this.ownerKey === JSON.stringify([account.userId, account.deviceId]);
  }
}
