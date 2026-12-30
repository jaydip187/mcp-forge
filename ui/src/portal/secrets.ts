/** Whether a secret's previous version can still be restored. */
export function canRestore(restorableUntil: string | null | undefined, now: Date = new Date()): boolean {
  if (!restorableUntil) return false;
  const until = new Date(restorableUntil);
  return !Number.isNaN(until.getTime()) && until.getTime() > now.getTime();
}

export const WAITING = "Waiting on your provider";

/** What a tool that can't work yet waits for, or null. */
export function toolWait(t: { needs_setup: boolean; waiting_on_provider: boolean }): string | null {
  if (t.waiting_on_provider) return WAITING;
  return t.needs_setup ? "Needs a secret" : null;
}

/**
 * `provider` when tools are held but the workspace has nothing to set: what
 * they wait for is the provider's.
 */
export function serverStatus(p: { needs_setup: number; missing_secrets: string[] }): "ready" | "setup" | "provider" {
  if (p.needs_setup === 0) return "ready";
  return p.missing_secrets.length > 0 ? "setup" : "provider";
}
