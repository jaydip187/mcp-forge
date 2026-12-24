import { loginAddress } from "@/lib/operatorLogin";

import { makeConsoleClient } from "./client";

/** A project's user check as the operator API shows it. */
export interface ProjectCheck {
  url: string | null;
  /** The project's slug, sent in every request. */
  project: string;
  /** How many tenants have the project. */
  shared_with: number;
  /** Only when it was just made. */
  secret?: string;
}

export interface TestAnswer {
  exists: boolean | null;
  reason?: string;
}

export const client = makeConsoleClient({
  onSignedOut: () => window.location.replace(loginAddress(window.location.hash)),
});

export const checkPath = (projectId: string) => `/shared-projects/${encodeURIComponent(projectId)}/user-check`;

/** Whether people in tenants are given this project without its product being asked. */
export function needsUserCheck(c: ProjectCheck | null): boolean {
  return !!c && !c.url && c.shared_with > 0;
}

/** What a test found; `ok` when there was an answer at all. */
export function testResult(email: string, tenant: string, a: TestAnswer): { ok: boolean; text: string } {
  if (a.exists === null) return { ok: false, text: `No answer: ${a.reason ?? "unknown"}.` };
  return { ok: true, text: a.exists ? `${email} exists for ${tenant}.` : `${email} doesn't exist for ${tenant}.` };
}
