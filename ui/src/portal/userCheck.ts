import { createContext, useContext } from "react";

/** The tenant's check as the portal API shows it. */
export interface UserCheck {
  url: string | null;
  tenant_id: string;
  /** Only when it was just made. */
  secret?: string;
}

export interface TestAnswer {
  exists: boolean | null;
  reason?: string;
}

/** Whether to warn that new people aren't checked. `saved` is what this page did since it was opened. */
export function needsUserCheck(session: { user_check_missing?: boolean }, saved: boolean | null): boolean {
  return saved === null ? session.user_check_missing === true : !saved;
}

/** What a test found; `ok` when there was an answer at all. */
export function testResult(email: string, a: TestAnswer): { ok: boolean; text: string } {
  if (a.exists === null) return { ok: false, text: `No answer: ${a.reason ?? "unknown"}.` };
  return { ok: true, text: a.exists ? `${email} exists in your system.` : `${email} isn't in your system.` };
}

/** Tells the frame that an address was saved (true) or removed (false). */
export const UserCheckSaved = createContext<(saved: boolean) => void>(() => {});
export const useUserCheckSaved = () => useContext(UserCheckSaved);
