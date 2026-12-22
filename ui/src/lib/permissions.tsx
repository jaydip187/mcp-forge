import { createContext, useContext, type ReactNode } from "react";

import type { Whoami } from "@/api";
import type { Access, User } from "@/types";

import { features, type Features } from "./nav";

interface Permissions {
  user: User | null;
  /** Admins, and servers with sign-in off, can do everything. */
  isAdmin: boolean;
  /** `write`, `read`, or null (no access) for a project. */
  access: (projectId: string) => Access | null;
  /** Signed in with an operator token, working on a tenant's projects. */
  operator: boolean;
  /** Operator mode: who the token is (its scopes and My projects' tenant). */
  who?: Whoami;
}

const Ctx = createContext<Permissions>({ user: null, isAdmin: true, access: () => "write", operator: false });

/**
 * What the signed-in account may do. The server enforces it; this only hides
 * what it would refuse. In operator mode the answer comes from `whoami`
 * (`operatorCanWrite`: the token has `projects:write`), not from a user.
 */
export function PermissionsProvider({
  user,
  access,
  operatorCanWrite,
  who,
  children,
}: {
  user: User | null;
  access: Record<string, Access> | null;
  operatorCanWrite?: boolean;
  who?: Whoami;
  children: ReactNode;
}) {
  const operator = operatorCanWrite !== undefined;
  const isAdmin = operator ? operatorCanWrite : !user || user.role === "admin";
  const value: Permissions = {
    user,
    isAdmin,
    access: operator
      ? () => (operatorCanWrite ? "write" : "read")
      : (pid) => (isAdmin ? "write" : (access?.[pid] ?? null)),
    operator,
    who,
  };
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function usePermissions(): Permissions {
  return useContext(Ctx);
}

/** Which self-hosted-only features this mode shows (none in operator mode). */
export function useFeatures(): Features {
  return features(usePermissions().operator);
}

/** Whether the signed-in account may change the project. */
export function useCanWrite(projectId: string): boolean {
  return usePermissions().access(projectId) === "write";
}

const LinkedCtx = createContext(false);

/** Marks the pages of a project linked to a shared one: its source owns the definitions. */
export function LinkedProject({ linked, children }: { linked: boolean; children: ReactNode }) {
  return <LinkedCtx.Provider value={linked}>{children}</LinkedCtx.Provider>;
}

/** Whether this project is linked to a shared one. */
export function useLinked(): boolean {
  return useContext(LinkedCtx);
}

/** Whether tools, specs, auth, databases, resources and prompts can be added, edited or removed here. */
export function useCanEditDefinitions(projectId: string): boolean {
  const canWrite = useCanWrite(projectId);
  return !useLinked() && canWrite;
}

/**
 * Disables every input and button inside for read-only users (a disabled
 * fieldset); links keep working. `display: contents` keeps layout as is.
 */
export function WriteGuard({ projectId, children }: { projectId: string; children: ReactNode }) {
  const canWrite = useCanWrite(projectId);
  return (
    <fieldset disabled={!canWrite} className="contents">
      {children}
    </fieldset>
  );
}
