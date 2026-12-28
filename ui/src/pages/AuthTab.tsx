import { useCallback, useEffect, useState } from "react";
import { KeyRoundIcon, LinkIcon, PlusIcon, UnlinkIcon } from "lucide-react";
import { toast } from "sonner";

import { api, ApiError } from "@/api";
import { CopyBlock } from "@/components/CopyBlock";
import { EmptyState } from "@/components/EmptyState";
import { checkError, StepDialog, type FormStep } from "@/components/StepDialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { notAReference } from "@/lib/secretRef";
import { useFeatures, useLinked, usePermissions } from "@/lib/permissions";
import { headerChoice, IDENTITY_HEADERS, identityDefaults, identityErrors, secretSent, verifyInfoFor, type IdentityKind } from "@/lib/authKinds";
import { fieldError } from "@/lib/projects";
import { IdentityVerify } from "@/pages/IdentityVerify";
import type { AuthConfig, AuthConfigInput, AuthKind, FieldError, OAuthClientAuth, OAuthStatus, ServerInfo, Tool } from "@/types";

/** Where the provider sends the browser back after Connect: register it there. */
export function oauthRedirectUri(origin = window.location.origin): string {
  return `${origin}/oauth/callback`;
}

function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

export function describeAuth(kind: AuthKind): string {
  switch (kind.type) {
    case "bearer":
      return "Bearer token in the Authorization header";
    case "basic":
      return `Basic auth as ${kind.username}`;
    case "api_key":
      return kind.location === "header" ? `API key in header ${kind.name}` : `API key in query parameter ${kind.name}`;
    case "oauth2_client_credentials":
      return `OAuth2 client credentials from ${host(kind.token_url)}`;
    case "oauth2_authorization_code":
      return `OAuth2 sign-in with ${host(kind.auth_url)}`;
    case "identity_assertion":
      return `Identity assertion for ${kind.audience} in ${kind.header}`;
    case "oauth2_token_exchange":
      return `OAuth2 token exchange at ${host(kind.token_url)}`;
  }
}

/**
 * A new auth config. Hosted tenants only take `sealed:` references (the
 * tenant's secrets), so operator mode starts there; self-hosted starts at `env:`.
 */
export function emptyAuth(operator: boolean): AuthConfigInput {
  return { name: "", kind: { type: "bearer" }, secret_ref: operator ? "sealed:" : "env:" };
}

export function AuthTab({ projectId, info }: { projectId: string; info: ServerInfo }) {
  const [configs, setConfigs] = useState<AuthConfig[] | null>(null);
  // Only to show which tools send each identity assertion.
  const [tools, setTools] = useState<Tool[]>([]);
  const [oauth, setOauth] = useState<OAuthStatus[]>([]);
  const [editing, setEditing] = useState<AuthConfig | "new" | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const linked = useLinked();
  // Operator mode: operators aren't the tenant's people, so no upstream sign-in.
  const { connectAsPerson } = useFeatures();

  const load = useCallback(async () => {
    const [list, status] = await Promise.all([api.listAuth(projectId), connectAsPerson ? api.oauthStatus(projectId) : []]);
    setConfigs(list);
    setOauth(status);
    if (info.identity && list.some((c) => c.kind.type === "identity_assertion")) setTools(await api.listTools(projectId));
  }, [projectId, connectAsPerson, info.identity]);

  async function connect(c: AuthConfig) {
    try {
      const { authorize_url } = await api.oauthStart(projectId, c.id);
      // The provider sends the browser back to /oauth/callback, which returns here.
      window.location.assign(authorize_url);
    } catch (e) {
      toast.error(e instanceof ApiError ? e.message : String(e));
    }
  }

  async function disconnect(c: AuthConfig) {
    try {
      await api.oauthDisconnect(projectId, c.id);
      toast.success(`Disconnected ${c.name}`);
      await load();
    } catch (e) {
      toast.error(e instanceof ApiError ? e.message : String(e));
    }
  }
  useEffect(() => {
    void load();
  }, [load]);

  async function remove(c: AuthConfig) {
    try {
      await api.deleteAuth(projectId, c.id);
      toast.success(`Deleted ${c.name}`);
      setConfirmDelete(null);
      if (editing !== "new" && editing?.id === c.id) setEditing(null);
      await load();
    } catch (e) {
      toast.error(e instanceof ApiError ? e.message : String(e));
    }
  }

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <p className="max-w-prose text-sm text-muted-foreground">
          An auth config says how to sign requests and where the secret lives. Only the
          reference is stored here, and the secret is read each time a tool runs. This is how your tools sign in to your
          API. Apps like Claude and ChatGPT sign in separately: see the Connect tab.
        </p>
        {!linked && (
          <Button className="shrink-0" onClick={() => setEditing("new")}>
            <PlusIcon /> Add auth config
          </Button>
        )}
      </div>
      {!configs ? (
        <Skeleton className="h-24 w-full" />
      ) : configs.length === 0 ? (
        <EmptyState
          icon={KeyRoundIcon}
          title="No auth configs yet"
          description="Add one if your API needs a key or token. Tools then sign their requests with it."
        >
          {!linked && <Button onClick={() => setEditing("new")}>Add an auth config</Button>}
        </EmptyState>
      ) : (
        <ul className="divide-y overflow-hidden rounded-lg border border-input bg-background">
          {configs.map((c) => (
            <li key={c.id} className="flex flex-wrap items-center gap-3 px-4 py-3">
              <div className="min-w-0 flex-1">
                <p className="font-medium">{c.name}</p>
                <p className="text-sm text-muted-foreground">{describeAuth(c.kind)}</p>
                <p className="font-mono text-xs text-muted-foreground">{c.secret_ref}</p>
                {connectAsPerson && c.kind.type === "oauth2_authorization_code" && (
                  <ConnectionLine status={oauth.find((o) => o.auth_config_id === c.id)} />
                )}
                {info.identity && c.kind.type === "identity_assertion" && (
                  <IdentityVerify v={verifyInfoFor(c, info.identity, tools)} verifyUrl={info.identity.verify_url} />
                )}
              </div>
              {connectAsPerson && c.kind.type === "oauth2_authorization_code" && confirmDelete !== c.id && (
                <div className="flex gap-2">
                  {oauth.some((o) => o.auth_config_id === c.id) ? (
                    <>
                      <Button size="sm" variant="outline" onClick={() => void connect(c)}>
                        <LinkIcon /> Reconnect
                      </Button>
                      <Button size="sm" variant="ghost" onClick={() => void disconnect(c)}>
                        <UnlinkIcon /> Disconnect
                      </Button>
                    </>
                  ) : (
                    <Button size="sm" onClick={() => void connect(c)}>
                      <LinkIcon /> Connect
                    </Button>
                  )}
                </div>
              )}
              {linked ? null : confirmDelete === c.id ? (
                <div className="flex gap-2">
                  <Button size="sm" variant="destructive" onClick={() => void remove(c)}>
                    Delete
                  </Button>
                  <Button size="sm" variant="outline" onClick={() => setConfirmDelete(null)}>
                    Keep
                  </Button>
                </div>
              ) : (
                <div className="flex gap-2">
                  {c.kind.type === "oauth2_token_exchange" ? (
                    <span className="self-center text-xs text-muted-foreground">Edit by importing tools.yaml</span>
                  ) : (
                    <Button size="sm" variant="outline" onClick={() => setEditing(c)}>
                      Edit
                    </Button>
                  )}
                  <Button size="sm" variant="ghost" className="text-destructive" onClick={() => setConfirmDelete(c.id)}>
                    Delete
                  </Button>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}

      {editing && (
        <AuthForm
          key={editing === "new" ? "new" : editing.id}
          projectId={projectId}
          existing={editing === "new" ? null : editing}
          onDone={async () => {
            setEditing(null);
            await load();
          }}
          onClose={() => setEditing(null)}
        />
      )}
    </div>
  );
}

function ConnectionLine({ status }: { status: OAuthStatus | undefined }) {
  if (!status)
    return <p className="mt-1 text-xs font-medium text-warning">Not connected: tools using it fail until someone connects it.</p>;
  return (
    <p className="mt-1 text-xs text-muted-foreground">
      Connected {new Date(status.connected_at).toLocaleString()}
      {status.connected_by && ` by ${status.connected_by}`}
      {status.can_refresh ? " · refreshes itself" : " · no refresh token: reconnect when it expires"}
    </p>
  );
}

function kindFor(type: AuthKind["type"]): AuthKind {
  switch (type) {
    case "bearer":
      return { type };
    case "basic":
      return { type, username: "" };
    case "api_key":
      return { type, location: "header", name: "X-API-Key" };
    case "oauth2_client_credentials":
      return { type, token_url: "", client_id: "", scopes: [], audience: null, client_auth: "body" };
    case "oauth2_authorization_code":
      return { type, auth_url: "", token_url: "", client_id: "", scopes: [], client_auth: "body" };
    case "identity_assertion":
      return identityDefaults();
    case "oauth2_token_exchange":
      return { type, token_url: "", client_id: "", scopes: [] };
  }
}

/** The form's own checks, in the server's field names. */
function localProblems(k: AuthKind): FieldError[] {
  if (k.type !== "identity_assertion") return [];
  return Object.entries(identityErrors(k)).map(([f, message]) => ({ field: `kind.${f}`, message }));
}

function AuthForm({
  projectId,
  existing,
  onDone,
  onClose,
}: {
  projectId: string;
  existing: AuthConfig | null;
  onDone: () => Promise<void>;
  onClose: () => void;
}) {
  const { operator } = usePermissions();
  const [draft, setDraft] = useState<AuthConfigInput>(() => existing ?? emptyAuth(operator));
  const [scopesText, setScopesText] = useState(() => ("scopes" in draft.kind ? draft.kind.scopes.join(" ") : ""));
  const [err, setErr] = useState<unknown>(null);

  function setType(type: AuthKind["type"]) {
    setDraft((d) => ({ ...d, kind: kindFor(type) }));
    setScopesText("");
  }

  function buildInput(): AuthConfigInput {
    if (!("scopes" in draft.kind)) return draft;
    const scopes = scopesText.split(/[\s,]+/).filter(Boolean);
    const kind = draft.kind.type === "oauth2_client_credentials" ? { ...draft.kind, scopes, audience: draft.kind.audience?.trim() || null } : { ...draft.kind, scopes };
    return { ...draft, kind };
  }

  async function submit() {
    // The identity fields are on the last step, which Next never checks.
    const local = localProblems(draft.kind);
    if (local.length) return setErr(checkError(local));
    const input = buildInput();
    try {
      if (existing) await api.updateAuth(projectId, existing.id, input);
      else await api.createAuth(projectId, input);
      toast.success(existing ? `Saved ${draft.name}` : `Added ${draft.name}`);
      setErr(null);
      await onDone();
    } catch (e) {
      setErr(e);
    }
  }

  const k = draft.kind;
  const steps: FormStep[] = [
    {
      title: "Name and type",
      description: "What tools call this config, and how the API expects the secret.",
      fields: ["name"],
      content: (
        <>
          <div className="grid gap-1.5">
            <Label htmlFor="a-name">Name</Label>
            <Input id="a-name" value={draft.name} onChange={(e) => setDraft({ ...draft, name: e.target.value })} placeholder="github-token" required aria-invalid={!!fieldError(err, "name")} />
            {fieldError(err, "name") && <p className="text-xs text-destructive">{fieldError(err, "name")}</p>}
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="a-type">How the secret is sent</Label>
            <Select value={k.type} onValueChange={(v) => setType(v as AuthKind["type"])}>
              <SelectTrigger id="a-type" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="bearer">Bearer token</SelectItem>
                <SelectItem value="api_key">API key</SelectItem>
                <SelectItem value="basic">Basic auth</SelectItem>
                <SelectItem value="oauth2_authorization_code">OAuth2: sign in (authorization code)</SelectItem>
                <SelectItem value="oauth2_client_credentials">OAuth2: client credentials</SelectItem>
                {operator && <SelectItem value="identity_assertion">Identity assertion (signed JWT naming the person)</SelectItem>}
              </SelectContent>
            </Select>
          </div>
        </>
      ),
    },
    {
      title: "Secret",
      description: "Where the secret lives. The secret itself is never kept here.",
      fields: ["kind", "secret_ref"],
      content: (
        <>
          {(k.type === "oauth2_client_credentials" || k.type === "oauth2_authorization_code") && (
            <OAuthFields
              kind={k}
              onChange={(kind) => setDraft({ ...draft, kind })}
              scopesText={scopesText}
              onScopes={setScopesText}
              err={err}
            />
          )}
          {k.type === "api_key" && (
            <div className="grid grid-cols-[7rem_1fr] gap-2">
              <div className="grid gap-1.5">
                <Label htmlFor="a-loc">In</Label>
                <Select value={k.location} onValueChange={(v) => setDraft({ ...draft, kind: { ...k, location: v as "header" | "query" } })}>
                  <SelectTrigger id="a-loc" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="header">Header</SelectItem>
                    <SelectItem value="query">Query</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="grid gap-1.5">
                <Label htmlFor="a-keyname">{k.location === "header" ? "Header name" : "Parameter name"}</Label>
                <Input id="a-keyname" className="font-mono" value={k.name} onChange={(e) => setDraft({ ...draft, kind: { ...k, name: e.target.value } })} aria-invalid={!!fieldError(err, "kind.name")} />
              </div>
              {fieldError(err, "kind.name") && <p className="col-span-2 text-xs text-destructive">{fieldError(err, "kind.name")}</p>}
            </div>
          )}
          {k.type === "identity_assertion" && <IdentityFields kind={k} onChange={(kind) => setDraft({ ...draft, kind })} err={err} />}
          {k.type === "basic" && (
            <div className="grid gap-1.5">
              <Label htmlFor="a-user">Username</Label>
              <Input id="a-user" value={k.username} onChange={(e) => setDraft({ ...draft, kind: { ...k, username: e.target.value } })} aria-invalid={!!fieldError(err, "kind.username")} />
              {fieldError(err, "kind.username") && <p className="text-xs text-destructive">{fieldError(err, "kind.username")}</p>}
            </div>
          )}
          <div className="grid gap-1.5">
            <Label htmlFor="a-ref">
              {k.type === "basic" ? "Password reference" : "scopes" in k ? "Client secret reference" : "Secret reference"}
            </Label>
            <Input id="a-ref" className="font-mono" value={draft.secret_ref} onChange={(e) => setDraft({ ...draft, secret_ref: e.target.value })} placeholder={operator ? "sealed:GITHUB_TOKEN" : "env:GITHUB_TOKEN"} spellCheck={false} autoComplete="off" />
            {k.type === "identity_assertion" && (
              <p className="text-xs text-muted-foreground">
                {secretSent(k.header)
                  ? "Also sent as Authorization: Bearer <secret>, so your API can check the call comes from this server."
                  : "Not sent: the token goes in the Authorization header. A reference is still required."}
              </p>
            )}
            {operator ? (
              <p className="text-xs text-muted-foreground">
                <code>sealed:NAME</code> reads the tenant's secret <code>NAME</code>.
              </p>
            ) : (
            <p className="text-xs text-muted-foreground">
              <code>env:NAME</code> reads an environment variable of this server. <code>keyring:NAME</code> reads
              your OS keychain (service <code>mcp-forge</code>, account <code>NAME</code>).
            </p>
            )}
          </div>
        </>
      ),
    },
  ];

  return (
    <StepDialog
      title={existing ? `Edit ${existing.name}` : "Add auth config"}
      steps={steps}
      errorFields={err instanceof ApiError ? err.fields.map((f) => f.field) : []}
      banner={
        <>
          {err instanceof ApiError && err.fields.length === 0 && (
            <Alert variant="destructive">
              <AlertDescription>
                {err.status === 400 && err.message.includes("secret_ref")
                  ? notAReference("secret", operator)
                  : err.message}
              </AlertDescription>
            </Alert>
          )}
        </>
      }
      submitLabel={existing ? "Save auth config" : "Add auth config"}
      onSubmit={submit}
      onClose={onClose}
      check={async () => {
        const local = localProblems(draft.kind);
        return local.length ? local : api.checkAuth(projectId, buildInput(), existing?.id);
      }}
      showErrors={(found) => setErr(checkError(found))}
    />
  );
}

type OAuthKind = Extract<AuthKind, { type: "oauth2_client_credentials" | "oauth2_authorization_code" }>;

function OAuthFields({
  kind: k,
  onChange,
  scopesText,
  onScopes,
  err,
}: {
  kind: OAuthKind;
  onChange: (k: OAuthKind) => void;
  scopesText: string;
  onScopes: (s: string) => void;
  err: unknown;
}) {
  const field = (id: string, label: string, name: string, value: string, set: (v: string) => void, placeholder: string) => (
    <div className="grid gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      <Input id={id} className="font-mono" value={value} onChange={(e) => set(e.target.value)} placeholder={placeholder} spellCheck={false} aria-invalid={!!fieldError(err, name)} />
      {fieldError(err, name) && <p className="text-xs text-destructive">{fieldError(err, name)}</p>}
    </div>
  );
  return (
    <>
      {k.type === "oauth2_authorization_code" &&
        field("a-authurl", "Authorization URL", "kind.auth_url", k.auth_url, (v) => onChange({ ...k, auth_url: v }), "https://accounts.example.com/o/oauth2/auth")}
      {field("a-tokenurl", "Token URL", "kind.token_url", k.token_url, (v) => onChange({ ...k, token_url: v }), "https://oauth2.example.com/token")}
      {field("a-clientid", "Client ID", "kind.client_id", k.client_id, (v) => onChange({ ...k, client_id: v }), "1234.apps.example.com")}
      <div className="grid gap-1.5">
        <Label htmlFor="a-scopes">Scopes</Label>
        <Input id="a-scopes" className="font-mono" value={scopesText} onChange={(e) => onScopes(e.target.value)} placeholder="read:users email" spellCheck={false} />
        <p className="text-xs text-muted-foreground">Separated by spaces. Leave empty for the provider's default.</p>
      </div>
      {k.type === "oauth2_client_credentials" &&
        field("a-aud", "Audience (optional)", "kind.audience", k.audience ?? "", (v) => onChange({ ...k, audience: v }), "https://api.example.com")}
      <div className="grid gap-1.5">
        <Label htmlFor="a-clientauth">Send the client secret</Label>
        <Select value={k.client_auth} onValueChange={(v) => onChange({ ...k, client_auth: v as OAuthClientAuth })}>
          <SelectTrigger id="a-clientauth" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="body">In the request body (most providers)</SelectItem>
            <SelectItem value="basic">As HTTP Basic auth</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {k.type === "oauth2_authorization_code" && (
        <div className="grid gap-1.5">
          <Label>Redirect URL to register with the provider</Label>
          <CopyBlock code={oauthRedirectUri()} label="Copy redirect URL" inline />
          <p className="text-xs text-muted-foreground">
            After saving, click Connect in the list and sign in. The tokens are kept here, encrypted, and refreshed for you.
          </p>
        </div>
      )}
    </>
  );
}

/** Audience, header and lifetime of an identity assertion. */
function IdentityFields({ kind: k, onChange, err }: { kind: IdentityKind; onChange: (k: IdentityKind) => void; err: unknown }) {
  const [choice, setChoice] = useState(() => headerChoice(k.header));
  const error = (name: string) => fieldError(err, `kind.${name}`);
  return (
    <>
      <div className="grid gap-1.5">
        <Label htmlFor="a-idaud">Audience</Label>
        <Input id="a-idaud" className="font-mono" value={k.audience} onChange={(e) => onChange({ ...k, audience: e.target.value })} placeholder="https://api.example.com" spellCheck={false} aria-invalid={!!error("audience")} />
        {error("audience") ? (
          <p className="text-xs text-destructive">{error("audience")}</p>
        ) : (
          <p className="text-xs text-muted-foreground">Names your API. It goes in the token as aud, and your API refuses tokens for anything else.</p>
        )}
      </div>
      <div className="grid gap-1.5">
        <Label htmlFor="a-idheader">Header</Label>
        <Select
          value={choice}
          onValueChange={(v) => {
            setChoice(v as typeof choice);
            onChange({ ...k, header: v === "custom" ? "" : v });
          }}
        >
          <SelectTrigger id="a-idheader" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {IDENTITY_HEADERS.map((h) => (
              <SelectItem key={h} value={h}>
                {h === "Authorization" ? "Authorization: Bearer <token>" : h}
              </SelectItem>
            ))}
            <SelectItem value="custom">Custom header…</SelectItem>
          </SelectContent>
        </Select>
        {choice === "custom" && (
          <Input aria-label="Header name" className="font-mono" value={k.header} onChange={(e) => onChange({ ...k, header: e.target.value })} placeholder="X-User-Token" spellCheck={false} aria-invalid={!!error("header")} />
        )}
        {error("header") && <p className="text-xs text-destructive">{error("header")}</p>}
      </div>
      <div className="grid gap-1.5">
        <Label htmlFor="a-idttl">Lifetime (seconds)</Label>
        <Input id="a-idttl" type="number" min={30} max={300} value={Number.isNaN(k.ttl_secs) ? "" : k.ttl_secs} onChange={(e) => onChange({ ...k, ttl_secs: e.target.valueAsNumber })} aria-invalid={!!error("ttl_secs")} />
        {error("ttl_secs") ? (
          <p className="text-xs text-destructive">{error("ttl_secs")}</p>
        ) : (
          <p className="text-xs text-muted-foreground">Each call gets a fresh token that expires after this long (30–300).</p>
        )}
      </div>
      <p className="text-xs text-muted-foreground">
        Hosted only. Each call carries a signed JWT (ES256) naming the signed-in person. Calls made with an access key and no person are refused.
      </p>
    </>
  );
}
