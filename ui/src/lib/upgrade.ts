import { slugify } from "./template";

/**
 * The hosted upgrade (`/api/upgrade`): the form, its checks, and the
 * server's shapes. One-way: the install becomes a tenant of hosted mode.
 */

export const STEP_IDS = ["check", "roles", "database", "keys", "tenant", "copy", "switch", "restart"] as const;
export type UpgradeStepId = (typeof STEP_IDS)[number];
export type UpgradeStepStatus = "pending" | "running" | "done" | "failed";

export interface UpgradeStep {
  id: UpgradeStepId;
  status: UpgradeStepStatus;
  message: string | null;
}

export interface UpgradeReport {
  /** Local setup command when the upgrade used only an API credential. */
  operator_setup?: string;
  /** `[project slug, mcpf_ key]`, replacing the admin token. */
  replacement_keys: [string, string][];
  /** `project/tool` turned off. */
  disabled_tools: string[];
  reconnect_apps: string[];
  portal_url: string;
  console_url: string;
}

export interface UpgradeStatus {
  state: "idle" | "running" | "failed" | "succeeded";
  steps: UpgradeStep[];
  /** Only on the first read after success. */
  report: UpgradeReport | null;
  /** The machine's name, for the default tenant. */
  hostname?: string;
}

export type ExistingRoles =
  | { mode: "create" }
  | { mode: "reset" }
  | { mode: "use"; app_password: string; operator_password: string };

export interface UpgradeRequest {
  superuser_url: string;
  database: string;
  public_scheme: "http" | "https";
  public_host: string;
  tenant_slug: string;
  tenant_name: string;
  existing_roles: ExistingRoles;
}

export interface UpgradeForm {
  superuserUrl: string;
  database: string;
  publicScheme: "http" | "https";
  publicHost: string;
  tenantSlug: string;
  tenantName: string;
  /** What to do if forge_app / forge_operator already exist. */
  roles: ExistingRoles["mode"];
  appPassword: string;
  operatorPassword: string;
}

const LABELS: Record<UpgradeStepId, string> = {
  check: "Check",
  roles: "Create roles",
  database: "Create database",
  keys: "Generate keys",
  tenant: "Create tenant",
  copy: "Copy projects",
  switch: "Switch",
  restart: "Restart",
};

export function stepLabel(id: UpgradeStepId): string {
  return LABELS[id];
}

const DATABASE = /^[a-z_][a-z0-9_]{0,62}$/;

/** Field problems, keyed by form field; `{}` when the form can be sent. */
export function upgradeFieldErrors(f: UpgradeForm): Partial<Record<keyof UpgradeForm, string>> {
  const e: Partial<Record<keyof UpgradeForm, string>> = {};
  if (!f.superuserUrl.trim()) e.superuserUrl = "Enter a Postgres superuser URL.";
  if (!DATABASE.test(f.database)) e.database = "Use lower-case letters, digits or _, not starting with a digit.";
  const host = f.publicHost.trim();
  if (!host) e.publicHost = "Enter the host name clients will use.";
  else if (host.includes("://") || host.includes("/")) e.publicHost = "Just the host name, without http:// or a path.";
  else if (host.includes(":"))
    e.publicHost = "No port: hosted mode must be reachable on port 80 or 443, directly or behind a proxy.";
  if (!f.tenantSlug || slugify(f.tenantSlug) !== f.tenantSlug)
    e.tenantSlug = "Lower-case letters and digits, separated by single dashes.";
  if (!f.tenantName.trim()) e.tenantName = "Enter a name.";
  if (f.roles === "use" && (!f.appPassword || !f.operatorPassword))
    e.appPassword = "Enter both roles' current passwords.";
  return e;
}

/** Server field names → form fields, for the API's field errors. */
export const SERVER_FIELDS: Record<string, keyof UpgradeForm> = {
  superuser_url: "superuserUrl",
  database: "database",
  public_scheme: "publicScheme",
  public_host: "publicHost",
  tenant_slug: "tenantSlug",
  tenant_name: "tenantName",
  existing_roles: "appPassword",
};

/** The form as the server takes it. */
export function toRequest(f: UpgradeForm): UpgradeRequest {
  return {
    superuser_url: f.superuserUrl.trim(),
    database: f.database,
    public_scheme: f.publicScheme,
    public_host: f.publicHost.trim().toLowerCase(),
    tenant_slug: f.tenantSlug,
    tenant_name: f.tenantName.trim(),
    existing_roles:
      f.roles === "use"
        ? { mode: "use", app_password: f.appPassword, operator_password: f.operatorPassword }
        : { mode: f.roles },
  };
}

/** Defaults: this page's scheme and host (no port), the machine's name. */
export function defaultForm(location: Pick<Location, "protocol" | "hostname">, hostname: string): UpgradeForm {
  const name = hostname.trim();
  return {
    superuserUrl: "",
    database: "mcp_forge",
    publicScheme: location.protocol === "https:" ? "https" : "http",
    publicHost: location.hostname,
    tenantSlug: slugify(name) || "default",
    tenantName: name || "Default",
    roles: "create",
    appPassword: "",
    operatorPassword: "",
  };
}

/** Whether a failed check says the roles exist (so the form asks what to do). */
export function rolesExist(steps: UpgradeStep[]): boolean {
  return steps.some((s) => s.id === "check" && s.status === "failed" && (s.message ?? "").includes("already exist"));
}
