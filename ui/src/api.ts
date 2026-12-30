import type {
  Assignment,
  Access,
  ProjectPerson,
  Role,
  UserView,
  ApiKey,
  ConnectedApp,
  ConsentInfo,
  ApiKeyInput,
  AuditEntry,
  CallEntry,
  CallFilter,
  CallSummary,
  CallWindow,
  OAuthStatus,
  PendingApproval,
  AuthConfig,
  AuthStatus,
  AuthConfigInput,
  BundleReport,
  ConnectionReport,
  DbConnection,
  DbConnectionInput,
  ExplorationMode,
  FieldError,
  ImportPreview,
  Improvement,
  JsonObject,
  LintReport,
  McpResourceView,
  PromptDef,
  PromptInput,
  ResourceDef,
  ResourceInput,
  McpToolView,
  Project,
  ProjectSettings,
  ReimportPreview,
  ServerInfo,
  SpecRecord,
  TestRun,
  Tool,
  ToolInput,
  User,
  SecretChoiceBody,
} from "./types";
import { apiUrl, authHeaders, getTarget, isOperatorMode, NOT_JSON_MESSAGE, targetGeneration, type Target } from "./lib/target";
import type { CrashReport } from "./lib/crashReport";
import type { Changes, OverrideValues } from "./console/shared";
import type { UpgradeRequest, UpgradeStatus } from "./lib/upgrade";

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly fields: FieldError[] = [],
    /** On a 429: how long until the limit lets the next call through. */
    readonly retryAfterSecs: number | null = null,
    /** On an internal error: what to look for in the server's log. */
    readonly reference: string | null = null,
  ) {
    super(message);
  }
}

/** Called when the server answers 401, so the app can show the sign-in screen. */
let onUnauthorized: () => void = () => {};
export function setUnauthorizedHandler(fn: () => void) {
  onUnauthorized = fn;
}

/** Called after each builder call that saved something; returns how to stop. */
const savedListeners = new Set<() => void>();
export function onSaved(fn: () => void): () => void {
  savedListeners.add(fn);
  return () => void savedListeners.delete(fn);
}

/** Seconds from the error body, else the `Retry-After` header. */
function retryAfter(resp: Response, fromBody: number | undefined): number | null {
  if (typeof fromBody === "number") return fromBody;
  const h = Number(resp.headers.get("Retry-After"));
  return Number.isFinite(h) && h > 0 ? h : null;
}

/** Reports a page that crashed to whichever server this dashboard runs on. */
export async function reportCrash(report: CrashReport): Promise<unknown> {
  const operator = isOperatorMode();
  const a = authHeaders(operator ? "operator" : "self");
  const r = await fetch(operator ? "/operator/v1/client-errors" : "/api/client-errors", {
    method: "POST",
    headers: { ...a.headers, "Content-Type": "application/json", Accept: "application/json" },
    credentials: a.credentials,
    body: JSON.stringify(report),
  });
  return r.ok ? r.json() : null;
}

/** The common part of every call: the target's URL and auth. */
function send(target: Target, method: string, path: string, headers: Record<string, string>, body?: string) {
  if (target.kind === "none") throw new ApiError(0, "no_target", "Open a tenant first.");
  const a = authHeaders(target.kind);
  return fetch(apiUrl(target, path), { method, headers: { ...headers, ...a.headers }, credentials: a.credentials, body });
}

/**
 * A call answered after the target changed (another tenant opened, or the
 * tenant left) is refused, so a page's next call in a chain never runs
 * against a target it didn't start with.
 */
function stillOn(gen: number) {
  if (gen !== targetGeneration())
    throw new ApiError(0, "target_changed", "You switched to another tenant before this finished.");
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  // Sign-in calls are the local server's own; they never go to a tenant.
  const target: Target = path.startsWith("/auth/") ? { kind: "self" } : getTarget();
  const gen = targetGeneration();
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";

  let resp: Response;
  try {
    resp = await send(target, method, path, headers, body === undefined ? undefined : JSON.stringify(body));
  } catch (e) {
    if (e instanceof ApiError) throw e;
    throw new ApiError(0, "network", "Can't reach the server. Is it still running?");
  }
  stillOn(gen);
  if (resp.ok && method !== "GET") savedListeners.forEach((fn) => fn());
  if (resp.status === 204) return undefined as T;
  const text = await resp.text();
  stillOn(gen);
  let data: unknown = null;
  let notJson = false;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    notJson = true;
  }
  if (resp.ok && notJson) throw new ApiError(resp.status, "not_json", NOT_JSON_MESSAGE);
  if (!resp.ok) {
    const err = (
      data as { error?: { code?: string; message?: string; fields?: FieldError[]; retry_after_secs?: number; reference?: string } } | null
    )?.error;
    if (resp.status === 401 && !path.startsWith("/auth/")) onUnauthorized();
    throw new ApiError(
      resp.status,
      err?.code ?? "http_error",
      err?.message ?? `The server answered ${resp.status}.`,
      err?.fields ?? [],
      resp.status === 429 ? retryAfter(resp, err?.retry_after_secs) : null,
      err?.reference ?? null,
    );
  }
  return data as T;
}

/** Like `request`, for endpoints that answer with plain text (YAML export). */
async function requestText(method: string, path: string): Promise<string> {
  const target = getTarget();
  const gen = targetGeneration();
  const resp = await send(target, method, path, {});
  stillOn(gen);
  if (resp.status === 401) onUnauthorized();
  if (!resp.ok)
    throw new ApiError(resp.status, "http_error", `The server answered ${resp.status}.`, [], null, resp.headers.get("X-Error-Reference"));
  return resp.text();
}

/**
 * A `…/check` call: the field errors the server would refuse this input
 * with, or none. Nothing is saved. Other failures throw as usual.
 */
async function check(path: string, body: unknown): Promise<FieldError[]> {
  try {
    await request<void>("POST", path, body);
    return [];
  } catch (e) {
    if (e instanceof ApiError && e.status === 422) return e.fields;
    throw e;
  }
}

/** `?id=` for checking an edit, which may keep its own name. */
const editing = (id: string | undefined) => (id ? `?id=${encodeURIComponent(id)}` : "");

const p = (projectId: string) => `/projects/${encodeURIComponent(projectId)}`;

export const auth = {
  status: () => request<AuthStatus>("GET", "/auth/status"),
  setup: (input: { code: string; username: string; password: string }) =>
    request<{ user: User }>("POST", "/auth/setup", input),
  login: (input: { username: string; password: string }) => request<{ user: User }>("POST", "/auth/login", input),
  logout: () => request<void>("POST", "/auth/logout", {}),
  changePassword: (input: { current_password: string; new_password: string }) =>
    request<void>("POST", "/auth/password", input),
};

/** Identity and scopes of an operator account or an API client. */
export type Whoami = {
  name: string;
  scopes: string[];
  /** The built-in tenant behind My projects (hosted), or null. */
  home_tenant: string | null;
} & ({ account_id: string } | { token_id: string });

/** Operator management and session requests stay on the dashboard origin. */
async function operatorRequest<T>(method: "GET" | "POST" | "PATCH", path: string, body?: unknown): Promise<T> {
  const gen = targetGeneration();
  const isSession = path.startsWith("/auth/");
  const a = authHeaders("operator");
  let resp: Response;
  try {
    resp = await fetch(`/operator${isSession ? "" : "/v1"}${path}`, {
      method,
      headers: { Accept: "application/json", ...(body === undefined ? {} : { "Content-Type": "application/json" }), ...a.headers },
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: a.credentials,
    });
  } catch {
    throw new ApiError(0, "network", "Can't reach the server. Is it still running?");
  }
  stillOn(gen);
  // The logout endpoint returns 204 even when the session has already expired.
  if (path === "/auth/logout" && resp.status !== 204) {
    throw new ApiError(resp.status, "logout_unconfirmed", "The server did not confirm sign-out.");
  }
  if (resp.status === 204) return undefined as T;
  const text = await resp.text().catch(() => "");
  let data: unknown = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    if (resp.ok) throw new ApiError(resp.status, "not_json", NOT_JSON_MESSAGE);
  }
  stillOn(gen);
  if (!resp.ok) {
    const err = (data as { error?: { code?: string; message?: string; reference?: string } } | null)?.error;
    if (resp.status === 401 && !isSession) onUnauthorized();
    throw new ApiError(resp.status, err?.code ?? "http_error", err?.message ?? `The server answered ${resp.status}.`, [], null, err?.reference ?? null);
  }
  return data as T;
}

function sessionIdentity(who: Whoami): Whoami {
  if (
    !who ||
    typeof who.name !== "string" ||
    !Array.isArray(who.scopes) ||
    !who.scopes.every((scope) => typeof scope === "string") ||
    (who.home_tenant !== null && typeof who.home_tenant !== "string") ||
    !("account_id" in who) ||
    typeof who.account_id !== "string"
  ) {
    throw new ApiError(200, "invalid_identity", "The server returned an invalid dashboard session.");
  }
  return who;
}

export const operatorSession = {
  login: (username: string, password: string) =>
    operatorRequest<Whoami>("POST", "/auth/login", { username, password }).then(sessionIdentity),
  status: () => operatorRequest<Whoami>("GET", "/auth/session").then(sessionIdentity),
  logout: () => operatorRequest<void>("POST", "/auth/logout"),
};

const operatorGet = <T>(path: string) => operatorRequest<T>("GET", path);

/** A tenant project's MCP endpoint, on the tenant's canonical origin. */
export interface McpEndpoint {
  project: string;
  url: string;
}

export interface SharePreview {
  revision: string;
  version: number | null;
  changed: boolean;
  changes: Changes;
  targets: string[];
  removed_tools: { key: string; name: string; overrides: { tenant: string; fields: string[] }[] }[];
  secret_names: string[];
}

export const operator = {
  whoami: () => operatorGet<Whoami>("/whoami"),
  /** Every project's MCP URL for a tenant (custom domain, else `/t/{slug}`). */
  /** The first page of tenants (My projects' own tenant is left out). */
  tenants: () => operatorGet<{ items: { slug: string; name: string }[] }>("/tenants?limit=100"),
  mcpEndpoints: (tenant: string) => operatorGet<McpEndpoint[]>(`/tenants/${encodeURIComponent(tenant)}/mcp-endpoints`),
  /** Copies a My projects project into `input.tenant`; returns the copy and the secret names that tenant must set. */
  copyProject: (home: string, project: string, input: { tenant: string; slug?: string } & SecretChoiceBody) =>
    operatorRequest<{ project: { id: string; slug: string; name: string }; secrets: string[] }>(
      "POST",
      `/tenants/${encodeURIComponent(home)}/projects/${encodeURIComponent(project)}/copy`,
      input,
    ),
  /** The secret names a copy would bring; nothing is written. */
  copySecrets: (home: string, project: string, input: { tenant: string; slug: string }) =>
    operatorRequest<{ secrets: string[] }>(
      "POST",
      `/tenants/${encodeURIComponent(home)}/projects/${encodeURIComponent(project)}/copy?dry_run=true`,
      input,
    ).then((r) => r.secrets),
  /** Publishes a My projects project as the next version of template `input.template` (made if new). */
  makeTemplate: (home: string, project: string, input: { template: string; name?: string; changelog?: string }) =>
    operatorRequest<{ template: { slug: string; name: string }; version: { version: number } }>(
      "POST",
      `/tenants/${encodeURIComponent(home)}/projects/${encodeURIComponent(project)}/template`,
      input,
    ),
  /** What publishing a home project would change; its `revision` confirms exactly that. */
  previewShared: (project: string) => operatorGet<SharePreview>(`/shared-projects/${encodeURIComponent(project)}/preview`),
  publishShared: (project: string, revision: string) =>
    operatorRequest<{ version: number }>("POST", `/shared-projects/${encodeURIComponent(project)}/publish`, { revision }),
  assignments: (project: string) => operatorGet<{ items: Assignment[] }>(`/shared-projects/${encodeURIComponent(project)}/assignments`),
  retryAssignment: (tenant: string, project: string) =>
    operatorRequest<Assignment>("POST", `/tenants/${encodeURIComponent(tenant)}/assignments/${encodeURIComponent(project)}/retry`),
  /** Sets a linked project's own values for a tool. */
  overrideTool: (tenant: string, projectSlug: string, tool: string, patch: Partial<OverrideValues>) =>
    operatorRequest<unknown>(
      "PATCH",
      `/tenants/${encodeURIComponent(tenant)}/projects/${encodeURIComponent(projectSlug)}/tools/${encodeURIComponent(tool)}`,
      patch,
    ),
};

/** Operators may change a tenant's projects only with `projects:write`. */
export const canWriteFrom = (w: Whoami) => w.scopes.includes("projects:write");

/**
 * Whether an operator may change this tenant's projects: the operator has
 * `projects:write` and the tenant takes writes (its hosted info says
 * `can_write: false` while it is suspended or being deleted).
 */
export const operatorCanWrite = (w: Whoami, info: ServerInfo) => canWriteFrom(w) && info.can_write !== false;

export const api = {
  /** Self-hosted `/api/info`, or the tenant's hosted info in operator mode. */
  info: () => request<ServerInfo>("GET", "/info"),

  listProjects: () => request<Project[]>("GET", "/projects"),
  getProject: (id: string) => request<Project>("GET", p(id)),
  createProject: (input: { name: string; slug?: string }) => request<Project>("POST", "/projects", input),
  updateProject: (id: string, input: { name: string; slug?: string }) => request<Project>("PUT", p(id), input),
  deleteProject: (id: string) => request<void>("DELETE", p(id)),
  updateSettings: (id: string, settings: ProjectSettings) => request<Project>("PUT", `${p(id)}/settings`, settings),

  listTools: (pid: string) => request<Tool[]>("GET", `${p(pid)}/tools`),
  getTool: (pid: string, id: string) => request<Tool>("GET", `${p(pid)}/tools/${id}`),
  createTool: (pid: string, input: ToolInput) => request<Tool>("POST", `${p(pid)}/tools`, input),
  checkTool: (pid: string, input: ToolInput) => check(`${p(pid)}/tools/check`, input),
  updateTool: (pid: string, id: string, input: ToolInput) => request<Tool>("PUT", `${p(pid)}/tools/${id}`, input),
  deleteTool: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/tools/${id}`),
  toolMcpView: (pid: string, id: string) => request<McpToolView>("GET", `${p(pid)}/tools/${id}/mcp`),
  testTool: (pid: string, id: string, args: JsonObject) =>
    request<TestRun>("POST", `${p(pid)}/tools/${id}/test`, { arguments: args }),

  previewOpenApi: (
    pid: string,
    body: { content?: string; url?: string; base_url?: string; graphql?: boolean; auth_ref?: string | null },
  ) =>
    request<ImportPreview>("POST", `${p(pid)}/import/openapi/preview`, body),
  importOpenApi: (
    pid: string,
    body: {
      content: string;
      source_url?: string | null;
      filename?: string | null;
      base_url?: string;
      auth_ref?: string | null;
      operations: { key: string; name?: string }[];
    },
  ) => request<{ spec: SpecRecord; created: Tool[] }>("POST", `${p(pid)}/import/openapi`, body),
  listSpecs: (pid: string) => request<SpecRecord[]>("GET", `${p(pid)}/specs`),
  previewReimport: (
    pid: string,
    sid: string,
    body: { content?: string; url?: string; base_url?: string; auth_ref?: string },
  ) => request<ReimportPreview>("POST", `${p(pid)}/specs/${sid}/reimport/preview`, body),
  reimport: (
    pid: string,
    sid: string,
    body: {
      content?: string;
      source_url?: string | null;
      filename?: string | null;
      base_url?: string;
      auth_ref?: string;
      add: string[];
      remove: string[];
    },
  ) =>
    request<{ spec: SpecRecord; result: { updated: Tool[]; created: Tool[]; deleted: string[] } }>(
      "POST",
      `${p(pid)}/specs/${sid}/reimport`,
      body,
    ),
  resetOverrides: (pid: string, tid: string, fields?: string[]) =>
    request<Tool>("POST", `${p(pid)}/tools/${tid}/overrides/reset`, fields ? { fields } : {}),
  exportBundle: (pid: string) => requestText("GET", `${p(pid)}/export`),
  importBundle: (pid: string, content: string, onConflict: "fail" | "skip" | "replace", confirmFullAccess = false) =>
    request<BundleReport>("POST", `${p(pid)}/import/bundle`, {
      content,
      on_conflict: onConflict,
      confirm_full_access: confirmFullAccess,
    }),

  listAuth: (pid: string) => request<AuthConfig[]>("GET", `${p(pid)}/auth-configs`),
  createAuth: (pid: string, input: AuthConfigInput) => request<AuthConfig>("POST", `${p(pid)}/auth-configs`, input),
  checkAuth: (pid: string, input: AuthConfigInput, id?: string) => check(`${p(pid)}/auth-configs/check${editing(id)}`, input),
  updateAuth: (pid: string, id: string, input: AuthConfigInput) =>
    request<AuthConfig>("PUT", `${p(pid)}/auth-configs/${id}`, input),
  deleteAuth: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/auth-configs/${id}`),

  oauthRequest: (id: string) => request<ConsentInfo>("GET", `/oauth/requests/${encodeURIComponent(id)}`),
  oauthApprove: (id: string) => request<{ redirect: string }>("POST", `/oauth/requests/${encodeURIComponent(id)}/approve`, {}),
  oauthDeny: (id: string) => request<{ redirect: string }>("POST", `/oauth/requests/${encodeURIComponent(id)}/deny`, {}),
  listConnectedApps: (pid: string) => request<ConnectedApp[]>("GET", `${p(pid)}/connected-apps`),
  disconnectApp: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/connected-apps/${id}`),
  upgradeStatus: () => request<UpgradeStatus>("GET", "/upgrade"),
  startUpgrade: (input: UpgradeRequest) => request<{ steps: UpgradeStatus["steps"] }>("POST", "/upgrade", input),
  cleanUpUpgrade: () => request<{ state: "idle" }>("DELETE", "/upgrade"),
  listUsers: () => request<UserView[]>("GET", "/users"),
  createUser: (input: { username: string; password: string; role: Role }) => request<UserView>("POST", "/users", input),
  setRole: (id: string, role: Role) => request<UserView>("PUT", `/users/${id}`, { role }),
  resetPassword: (id: string, password: string) => request<void>("PUT", `/users/${id}/password`, { password }),
  deleteUser: (id: string) => request<void>("DELETE", `/users/${id}`),
  setAccess: (userId: string, pid: string, access: Access | null) =>
    request<void>("PUT", `/users/${userId}/access/${pid}`, { access }),
  projectPeople: (pid: string) => request<ProjectPerson[]>("GET", `${p(pid)}/people`),
  listKeys: (pid: string) => request<ApiKey[]>("GET", `${p(pid)}/api-keys`),
  checkKey: (pid: string, input: ApiKeyInput) => check(`${p(pid)}/api-keys/check`, input),
  createKey: (pid: string, input: ApiKeyInput) =>
    request<{ key: ApiKey; secret: string }>("POST", `${p(pid)}/api-keys`, input),
  deleteKey: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/api-keys/${id}`),
  oauthStatus: (pid: string) => request<OAuthStatus[]>("GET", `${p(pid)}/oauth`),
  oauthStart: (pid: string, id: string) =>
    request<{ authorize_url: string; redirect_uri: string }>("POST", `${p(pid)}/auth-configs/${id}/oauth/start`, {}),
  oauthDisconnect: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/auth-configs/${id}/oauth`),

  listConnections: (pid: string) => request<DbConnection[]>("GET", `${p(pid)}/db-connections`),
  listResources: (pid: string) => request<ResourceDef[]>("GET", `${p(pid)}/resources`),
  createResource: (pid: string, input: ResourceInput) => request<ResourceDef>("POST", `${p(pid)}/resources`, input),
  checkResource: (pid: string, input: ResourceInput, id?: string) => check(`${p(pid)}/resources/check${editing(id)}`, input),
  updateResource: (pid: string, id: string, input: ResourceInput) =>
    request<ResourceDef>("PUT", `${p(pid)}/resources/${encodeURIComponent(id)}`, input),
  deleteResource: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/resources/${encodeURIComponent(id)}`),
  listPrompts: (pid: string) => request<PromptDef[]>("GET", `${p(pid)}/prompts`),
  createPrompt: (pid: string, input: PromptInput) => request<PromptDef>("POST", `${p(pid)}/prompts`, input),
  checkPrompt: (pid: string, input: PromptInput, id?: string) => check(`${p(pid)}/prompts/check${editing(id)}`, input),
  updatePrompt: (pid: string, id: string, input: PromptInput) =>
    request<PromptDef>("PUT", `${p(pid)}/prompts/${encodeURIComponent(id)}`, input),
  /** The prompt filled in with `args`: its text, or why it can't be (a missing required argument). */
  renderPrompt: (pid: string, id: string, args: Record<string, string>) =>
    request<{ text?: string; error?: string }>("POST", `${p(pid)}/prompts/${encodeURIComponent(id)}/render`, { arguments: args }),
  deletePrompt: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/prompts/${encodeURIComponent(id)}`),
  lintProject: (pid: string) => request<LintReport>("GET", `${p(pid)}/lint`),
  improveTool: (pid: string, id: string) => request<Improvement>("POST", `${p(pid)}/tools/${encodeURIComponent(id)}/improve`, {}),
  mcpResources: (pid: string) => request<McpResourceView[]>("GET", `${p(pid)}/mcp-resources`),
  readMcpResource: (pid: string, uri: string) =>
    request<{ uri: string; mime_type: string; text: string }>("GET", `${p(pid)}/mcp-resources/read?uri=${encodeURIComponent(uri)}`),
  checkConnection: (pid: string, input: DbConnectionInput, confirmFullAccess = false, id?: string) =>
    check(`${p(pid)}/db-connections/check${editing(id)}`, { ...input, confirm_full_access: confirmFullAccess }),
  createConnection: (pid: string, input: DbConnectionInput, confirmFullAccess = false) =>
    request<DbConnection>("POST", `${p(pid)}/db-connections`, { ...input, confirm_full_access: confirmFullAccess }),
  updateConnection: (pid: string, id: string, input: DbConnectionInput, confirmFullAccess = false) =>
    request<DbConnection>("PUT", `${p(pid)}/db-connections/${id}`, { ...input, confirm_full_access: confirmFullAccess }),
  listAudit: (pid: string, before?: string) =>
    request<AuditEntry[]>("GET", `${p(pid)}/audit?limit=100${before ? `&before=${encodeURIComponent(before)}` : ""}`),
  listCalls: (pid: string, filter: CallFilter, before?: string) => {
    const q = new URLSearchParams({ limit: "100" });
    for (const [k, v] of Object.entries(filter)) if (v) q.set(k, v);
    if (before) q.set("before", before);
    return request<CallEntry[]>("GET", `${p(pid)}/calls?${q}`);
  },
  listApprovals: () => request<PendingApproval[]>("GET", "/approvals"),
  approve: (id: string) => request<void>("POST", `/approvals/${id}/approve`, {}),
  deny: (id: string) => request<void>("POST", `/approvals/${id}/deny`, {}),
  callSummary: (pid: string, window: CallWindow) =>
    request<CallSummary>("GET", `${p(pid)}/calls/summary?window=${window}`),
  deleteConnection: (pid: string, id: string) => request<void>("DELETE", `${p(pid)}/db-connections/${id}`),
  testConnection: (pid: string, id: string) =>
    request<ConnectionReport>("POST", `${p(pid)}/db-connections/${id}/test`, {}),
  addExplorationTools: (pid: string, id: string, modes: ExplorationMode[]) =>
    request<{ created: Tool[]; existing: string[] }>("POST", `${p(pid)}/db-connections/${id}/exploration-tools`, { modes }),
};
