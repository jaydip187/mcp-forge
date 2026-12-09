const DAY_MS = 86_400_000;

/** "expires in N days" as the API's `expires_at`; blank means none asked for. */
export function expiresAt(days: string, now: Date = new Date()): string | null {
  const t = days.trim();
  if (!t) return null;
  return new Date(now.getTime() + Number(t) * DAY_MS).toISOString();
}

/** What leaving the lifetime blank does, given the provider's cap (days). */
export function expiryHint(cap: number | null): string {
  return cap === null
    ? "Leave blank for a key that doesn't expire."
    : `At most ${cap} days. Leave blank and the key lasts ${cap} days, your provider's limit.`;
}

/** A key's expiry, as lists show it: nothing is mailed, so the portal says it. */
export function inDays(iso: string | null, now: Date = new Date()): string {
  if (!iso) return "Never expires";
  const ms = new Date(iso).getTime() - now.getTime();
  if (Number.isNaN(ms)) return iso;
  if (ms <= 0) return "Expired";
  const days = Math.floor(ms / DAY_MS);
  if (days === 0) return "Expires today";
  return days === 1 ? "Expires in 1 day" : `Expires in ${days} days`;
}
