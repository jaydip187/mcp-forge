import type { LinkIssue, LinkStatus } from "@/types";

/** The tool fields a tenant may have its own value for. */
export interface OverrideValues {
  enabled: boolean;
  description: string;
  tags: string[];
  response_shape: string | null;
  require_approval: boolean;
}

export const STATUS: Record<LinkStatus, { label: string; variant: "success" | "secondary" | "warning" | "destructive" }> = {
  applied: { label: "Up to date", variant: "success" },
  pending: { label: "Updating", variant: "secondary" },
  setup_required: { label: "Needs setup", variant: "warning" },
  failed: { label: "Update failed", variant: "destructive" },
};

/** Everything a failed or incomplete update says, one line each. */
export function issueLines(issue: LinkIssue | null): string[] {
  if (!issue) return [];
  return [issue.error, ...(issue.fields ?? []).map((f) => `${f.path ?? f.field}: ${f.message}`)];
}

/** Ask the server again only while an update is on its way. */
export const needsPoll = (rows: { status: LinkStatus }[]) => rows.some((r) => r.status === "pending");

export function overridePatch(now: OverrideValues, draft: OverrideValues): Partial<OverrideValues> {
  const changed = (Object.keys(now) as (keyof OverrideValues)[]).filter((k) => JSON.stringify(now[k]) !== JSON.stringify(draft[k]));
  return Object.fromEntries(changed.map((k) => [k, draft[k]]));
}

export interface Change {
  added: string[];
  updated: string[];
  removed: string[];
}

export type Changes = Record<"tools" | "auth_configs" | "db_connections" | "resources" | "prompts", Change>;

const SECTION: Record<keyof Changes, string> = {
  tools: "Tools",
  auth_configs: "Auth",
  db_connections: "Databases",
  resources: "Resources",
  prompts: "Prompts",
};

/** The sections a release changes, in page order. */
export function publishSummary(changes: Changes): ({ label: string } & Change)[] {
  return (Object.keys(SECTION) as (keyof Changes)[])
    .map((k) => ({ label: SECTION[k], ...changes[k] }))
    .filter((c) => c.added.length + c.updated.length + c.removed.length > 0);
}
