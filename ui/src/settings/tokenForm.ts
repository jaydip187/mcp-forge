import { ConsoleError } from "@/console/client";

/** An operator token as the API lists it (never the token itself). */
export interface OperatorTokenRow {
  id: string;
  name: string;
  prefix: string;
  scopes: string[];
  expires_at: string | null;
  created_at: string;
  last_used_at: string | null;
}

export type ExpiryChoice = "30" | "90" | "365" | "never" | "custom";

export const DEFAULT_EXPIRY: ExpiryChoice = "90";

export const EXPIRY_CHOICES: { value: ExpiryChoice; label: string }[] = [
  { value: "30", label: "30 days" },
  { value: "90", label: "90 days" },
  { value: "365", label: "1 year" },
  { value: "custom", label: "Pick a date" },
  { value: "never", label: "Never" },
];

/** The expiry to send, or null for none. Call only when {@link expiryError} is clear. */
export function expiryFrom(choice: ExpiryChoice, custom: string, now: Date): string | null {
  if (choice === "never") return null;
  if (choice === "custom") return new Date(custom).toISOString();
  return new Date(now.getTime() + Number(choice) * 86_400_000).toISOString();
}

export function expiryError(choice: ExpiryChoice, custom: string, now: Date): string | undefined {
  if (choice !== "custom") return undefined;
  const at = new Date(custom).getTime();
  if (Number.isNaN(at)) return "Pick a date and time.";
  return at <= now.getTime() ? "Pick a time in the future." : undefined;
}

export function tokenErrors(name: string, scopes: string[], choice: ExpiryChoice, custom: string, now: Date): Record<string, string> {
  const errs: Record<string, string> = {};
  if (!name) errs.name = "Give the token a name.";
  else if (!/^[A-Za-z0-9_-]+$/.test(name)) errs.name = "Use letters, digits, _ or - only.";
  if (scopes.length === 0) errs.scopes = "Choose at least one permission.";
  const expiry = expiryError(choice, custom, now);
  if (expiry) errs.expires_at = expiry;
  return errs;
}

export function isExpired(t: Pick<OperatorTokenRow, "expires_at">, now: Date): boolean {
  return t.expires_at !== null && new Date(t.expires_at).getTime() <= now.getTime();
}

/** A refused save as form field → message; `general` when no field is to blame. */
export function saveProblems(e: unknown): Record<string, string> {
  if (e instanceof ConsoleError) {
    if (e.fields.length > 0) {
      const out: Record<string, string> = {};
      for (const { field, message } of e.fields) out[field.replace(/\[.*$/, "")] = message;
      return out;
    }
    // The only conflict when creating one: the name is taken.
    if (e.status === 409) return { name: e.message };
  }
  return { general: e instanceof Error ? e.message : String(e) };
}
