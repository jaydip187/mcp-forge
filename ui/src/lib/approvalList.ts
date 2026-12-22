import type { PendingApproval } from "@/types";

/** A waiting call. Hosted servers also say who asked, and count the time left themselves. */
export interface WaitingCall extends PendingApproval {
  asked_by?: string;
  seconds_left?: number;
}

/**
 * Seconds until `call` is refused. A hosted server sends its own count, so a
 * wrong clock on this computer doesn't matter; `loadedAt` and `now` are this
 * computer's times when the list arrived and at present.
 */
export function secondsLeft(call: Pick<WaitingCall, "expires_at" | "seconds_left">, loadedAt: number, now: number): number {
  const left = call.seconds_left === undefined ? (Date.parse(call.expires_at) - now) / 1000 : call.seconds_left - (now - loadedAt) / 1000;
  return Math.max(0, Math.round(left));
}

export function countdown(s: number): string {
  const m = Math.floor(s / 60);
  return m ? `${m}:${String(s % 60).padStart(2, "0")}` : `${s}s`;
}

/** The calls to announce: none on the first load (`seen` is null), then those not seen before. */
export function newCalls<T extends { id: string }>(seen: ReadonlySet<string> | null, list: T[]): T[] {
  return seen ? list.filter((c) => !seen.has(c.id)) : [];
}

/** Why an answer wasn't taken. 404: answered elsewhere (in the agent's app) or timed out meanwhile. */
export function answerError(e: unknown): string {
  if (e instanceof Error) return (e as Error & { status?: number }).status === 404 ? "This call was already answered or timed out." : e.message;
  return String(e);
}
