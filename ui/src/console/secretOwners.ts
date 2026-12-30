// Who manages each secret of a project being shared. Typed values are held in
// component state only.
import type { SecretChoiceBody, SecretOwner } from "@/types";

import { issueLines } from "./shared";

export type { SecretOwner };
export type OwnerMode = "tenant" | "operator" | "each";

export interface OwnerForm {
  mode: OwnerMode;
  picks: Record<string, { owner: SecretOwner; value: string }>;
}

/** The default: the tenant manages every secret. */
export const noOwners: OwnerForm = { mode: "tenant", picks: {} };

/** A new mode starts over, so nothing typed in one mode is sent by another. */
export const setMode = (f: OwnerForm, mode: OwnerMode): OwnerForm => (mode === f.mode ? f : { mode, picks: {} });

export const clearPicks = (f: OwnerForm): OwnerForm => ({ mode: f.mode, picks: {} });

/** The owner and typed value of `name`, as the form's mode has it. */
export function pickOf(f: OwnerForm, name: string): { owner: SecretOwner; value: string } {
  const pick = Object.hasOwn(f.picks, name) ? f.picks[name] : undefined;
  if (f.mode === "operator") return { owner: "operator", value: pick?.value ?? "" };
  if (f.mode === "each" && pick) return pick;
  return { owner: "tenant", value: "" };
}

const withPick = (f: OwnerForm, name: string, owner: SecretOwner, value: string): OwnerForm => ({
  mode: f.mode,
  picks: { ...f.picks, [name]: { owner, value } },
});

/** A name given back to the tenant loses its typed value. */
export const setOwner = (f: OwnerForm, name: string, owner: SecretOwner) =>
  withPick(f, name, owner, owner === "operator" ? pickOf(f, name).value : "");

export const setValue = (f: OwnerForm, name: string, value: string) => withPick(f, name, pickOf(f, name).owner, value);

/** The request fields for `names`, the secrets the project uses now. Nothing for Tenant. */
export function ownerFields(f: OwnerForm, names: string[]): SecretChoiceBody {
  if (f.mode === "tenant") return {};
  const secrets = names.map((name) => {
    const { owner, value } = pickOf(f, name);
    return [name, owner === "operator" && value ? { owner, value } : { owner }] as const;
  });
  return { secrets: Object.fromEntries(secrets), new_secret_owner: "operator" };
}

/** Why the form can't be sent yet, or null. Without the names, "each" would give them all to the operator. */
export function ownersProblem(f: OwnerForm, names: string[] | null): string | null {
  return f.mode === "each" && names === null ? "Get the secret names first, or choose Tenant." : null;
}

/** The values the operator still has to set, and the names the tenant manages. */
export function toSet(f: OwnerForm, names: string[]): { operator: string[]; tenant: string[] } {
  return {
    operator: names.filter((n) => pickOf(f, n).owner === "operator" && !pickOf(f, n).value),
    tenant: names.filter((n) => pickOf(f, n).owner === "tenant"),
  };
}

/** What to say after adding a project with operator choices, or null when there is nothing to add. */
export function addedMessage(f: OwnerForm, names: string[]): string | null {
  if (f.mode === "tenant") return null;
  const left = toSet(f, names);
  const parts = [
    left.operator.length > 0 && `You still have to set ${left.operator.join(", ")} on the tenant's page.`,
    left.tenant.length > 0 && `The tenant manages ${left.tenant.join(", ")}.`,
  ].filter(Boolean);
  return parts.length > 0 ? ["Added.", ...parts].join(" ") : null;
}

export interface LoadedNames {
  names: string[] | null;
  /** Why they couldn't be loaded, one line each. */
  error: string[] | null;
}

/** A failed request's message, and each field problem it lists. */
export function errorLines(e: unknown): string[] {
  if (!(e instanceof Error)) return [String(e)];
  const { fields } = e as Error & { fields?: { field: string; message: string }[] };
  return issueLines({ error: e.message, fields });
}

/** Loads names after `delay` ms. The returned cancel drops the request, or its late answer. */
export function loadNames(load: () => Promise<string[]>, done: (r: LoadedNames) => void, delay: number): () => void {
  let live = true;
  const timer = setTimeout(() => {
    load().then(
      (names) => live && done({ names, error: null }),
      (e: unknown) => live && done({ names: null, error: errorLines(e) }),
    );
  }, delay);
  return () => {
    live = false;
    clearTimeout(timer);
  };
}
