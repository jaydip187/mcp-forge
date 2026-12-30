// Who manages each secret of a shared project, when sharing it and afterwards.
// Typed values are held in component state only.
import { canRestore } from "@/portal/secrets";
import type { LinkIssue, ProjectSecret, SecretChoiceBody, SecretOwner } from "@/types";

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

/** Only a linked project turns its tools on by itself once their secret is set. */
export const ALLOW_LATER = "Tools whose secret isn't set yet came in turned off. Once it is set, allow them on the tenant's page.";

/** What to say after adding a project with operator choices, or null when there is nothing to add. */
export function addedMessage(f: OwnerForm, names: string[], linked: boolean): string | null {
  if (f.mode === "tenant") return null;
  const left = toSet(f, names);
  const parts = [
    left.operator.length > 0 && `You still have to set ${left.operator.join(", ")} on the tenant's page.`,
    left.tenant.length > 0 && `The tenant manages ${left.tenant.join(", ")}.`,
  ].filter(Boolean);
  if (parts.length === 0) return null;
  return ["Added.", ...parts, ...(linked ? [] : [ALLOW_LATER])].join(" ");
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

// ---- managing, on the tenant's page -----------------------------------------

const UNTIL_THEN = " They turn off until then.";

/** What changing the owner of a secret to `to` does, said before it happens. */
export function ownerWarning(row: Pick<ProjectSecret, "name" | "set" | "used">, to: SecretOwner, linked: boolean): string {
  const { name, set, used } = row;
  // A value that was never set is neither deleted nor left behind.
  const value = !set
    ? []
    : [to === "tenant" ? `Your value of ${name} is deleted.` : "The tenant's own value stays with them, but this project stops using it."];
  const until = to === "tenant" ? "the tenant sets their own" : `you set ${name}`;
  const tools = used ? `Tools that use it won't work until ${until}.${linked ? UNTIL_THEN : ""}` : "No tool uses it now.";
  return [...value, tools].join(" ");
}

export function removeWarning(row: ProjectSecret, linked: boolean): string {
  const gone = `Your value of ${row.name} and its previous version are deleted and can't be recovered.`;
  if (!row.used) return `${gone} No tool uses it now.`;
  return `${gone} Tools that use it won't work until you set it again.${linked ? UNTIL_THEN : ""}`;
}

/** Why nothing in a project the tenant changed can become the operator's. */
export const TENANT_CHANGED_NOTE =
  "The tenant has added its own tools to this MCP server, so its secrets can't be yours. Share a new one instead.";

/** When a value was set is told for the operator's own only. */
export function secretState(row: ProjectSecret, when: (iso: string) => string): string {
  if (!row.set) return "Not set";
  return row.set_at ? `Set ${when(row.set_at)} (v${row.version})` : "Set";
}

export type SecretAction = "set" | "replace" | "remove" | "restore" | "to-tenant" | "to-operator";

const DONE: Record<SecretAction, (name: string) => string> = {
  set: (n) => `${n} saved`,
  replace: (n) => `${n} saved`,
  remove: (n) => `${n} removed`,
  restore: (n) => `${n} restored`,
  "to-tenant": (n) => `The tenant manages ${n}`,
  "to-operator": (n) => `You manage ${n}`,
};

/** What to say once an action is done. `toolsOff`: some tool of the project is off. */
export function doneMessage(
  action: SecretAction,
  name: string,
  { linked, toolsOff, value }: { linked: boolean; toolsOff: boolean; value: string },
): string {
  const done = DONE[action](name);
  const nowSet = action === "restore" || (action !== "remove" && action !== "to-tenant" && value !== "");
  return nowSet && toolsOff && !linked ? `${done}. Allow the tools that need it: ones that are off stay off.` : done;
}

/** Saves one choice at a time, and of those made meanwhile only the last. `idle` runs when none is left. */
export function lastOnly<T>(save: (choice: T) => Promise<void>, idle: () => void): (choice: T) => Promise<void> {
  let next: { choice: T } | null = null;
  let busy = false;
  return async (choice) => {
    next = { choice };
    if (busy) return;
    busy = true;
    try {
      while (next) {
        const now: { choice: T } = next;
        next = null;
        await save(now.choice);
      }
    } finally {
      busy = false;
      idle();
    }
  };
}

export const HEADING_ID = "project-secrets";
export const moreId = (name: string) => `secret-more-${name}`;
export const buttonId = (action: SecretAction, name: string) => `secret-${action}-${name}`;

/**
 * Where focus goes when an action's dialog closes, first one on the page wins.
 * A set or remove that worked replaces its button, so it goes to the row's menu.
 * An unused secret given to the tenant is no longer listed, so it goes to `next`,
 * the row after it, or to the heading.
 */
export function focusOrder(action: SecretAction, { name, used }: Pick<ProjectSecret, "name" | "used">, done: boolean, next?: string): string[] {
  if (done && action === "to-tenant" && !used) return next === undefined ? [HEADING_ID] : [moreId(next), HEADING_ID];
  const replaced = done && (action === "set" || action === "remove");
  return replaced ? [moreId(name)] : [buttonId(action, name), moreId(name)];
}

export const ACTION_LABEL: Record<SecretAction, string> = {
  set: "Set",
  replace: "Replace",
  remove: "Remove",
  restore: "Restore previous",
  "to-tenant": "Let the tenant manage it",
  "to-operator": "Manage it myself",
};

/** The buttons and menu entries of one row. Without `secrets:write` there are none. */
export function rowActions(
  row: ProjectSecret,
  { canWrite, tenantChanged, now = new Date() }: { canWrite: boolean; tenantChanged: boolean; now?: Date },
): { buttons: SecretAction[]; menu: { action: SecretAction; disabled: boolean }[] } {
  if (!canWrite) return { buttons: [], menu: [] };
  if (row.owner === "tenant") return { buttons: [], menu: [{ action: "to-operator", disabled: tenantChanged }] };
  const menu: SecretAction[] = canRestore(row.restorable_until, now) ? ["restore", "to-tenant"] : ["to-tenant"];
  return {
    buttons: row.set ? ["replace", "remove"] : ["set"],
    menu: menu.map((action) => ({ action, disabled: false })),
  };
}

/** The request of one action; `path` follows the project's `/secrets`. */
export function secretRequest(
  action: SecretAction,
  name: string,
  value: string,
): { method: "PUT" | "DELETE" | "POST" | "PATCH"; path: string; body?: unknown } {
  const own = `/${encodeURIComponent(name)}`;
  const choose = (pick: { owner: SecretOwner; value?: string }) => ({ method: "PATCH" as const, path: "", body: { secrets: { [name]: pick } } });
  switch (action) {
    case "set":
    case "replace":
      return { method: "PUT", path: own, body: { value } };
    case "remove":
      return { method: "DELETE", path: own };
    case "restore":
      return { method: "POST", path: `${own}/restore` };
    case "to-tenant":
      return choose({ owner: "tenant" });
    case "to-operator":
      return choose(value ? { owner: "operator", value } : { owner: "operator" });
  }
}

/** Under "Needs setup": who has to set which. Only such an issue names the operator's. */
export function setupSections(issue: LinkIssue | null): { title: string; names: string[] }[] {
  if (!issue?.operator_secrets) return [];
  return [
    { title: "You need to set", names: issue.operator_secrets },
    { title: "The tenant needs to set", names: issue.secrets ?? [] },
  ].filter((s) => s.names.length > 0);
}

/** An issue's lines. Where the sections name the secrets, only the held tools are named. */
export function setupLines(issue: LinkIssue | null): string[] {
  if (!issue?.tools?.length || setupSections(issue).length === 0) return issueLines(issue);
  return issueLines({ ...issue, error: `Turned off until set: ${issue.tools.join(", ")}` });
}
