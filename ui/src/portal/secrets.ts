/** Whether a secret's previous version can still be restored. */
export function canRestore(restorableUntil: string | null | undefined, now: Date = new Date()): boolean {
  if (!restorableUntil) return false;
  const until = new Date(restorableUntil);
  return !Number.isNaN(until.getTime()) && until.getTime() > now.getTime();
}
