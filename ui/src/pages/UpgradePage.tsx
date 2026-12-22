import { useCallback, useEffect, useState } from "react";
import { CheckCircle2Icon, CircleIcon, Loader2Icon, XCircleIcon } from "lucide-react";

import { api, ApiError } from "@/api";
import { CopyBlock } from "@/components/CopyBlock";
import { Field } from "@/components/FormSection";
import { PageHeader } from "@/components/PageHeader";
import { PasswordInput } from "@/components/PasswordInput";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { usePermissions } from "@/lib/permissions";
import {
  defaultForm,
  rolesExist,
  SERVER_FIELDS,
  stepLabel,
  toRequest,
  upgradeFieldErrors,
  type UpgradeForm,
  type UpgradeReport,
  type UpgradeStatus,
  type UpgradeStep,
} from "@/lib/upgrade";

type Errors = Partial<Record<keyof UpgradeForm, string>>;

function errorText(e: unknown): string {
  return e instanceof ApiError ? e.message : String(e);
}

/** Turns this self-hosted install into a tenant of hosted mode. Admins only. */
export function UpgradePage() {
  const { isAdmin } = usePermissions();
  const [status, setStatus] = useState<UpgradeStatus | null>(null);
  const [form, setForm] = useState<UpgradeForm | null>(null);
  const [errors, setErrors] = useState<Errors>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Shown once by the server: kept here until the page leaves.
  const [report, setReport] = useState<UpgradeReport | null>(null);

  const load = useCallback(async () => {
    try {
      const s = await api.upgradeStatus();
      setStatus(s);
      if (s.report) setReport(s.report);
      setForm((f) => f ?? defaultForm(window.location, s.hostname ?? ""));
    } catch (e) {
      setError(errorText(e));
    }
  }, []);
  useEffect(() => {
    void load();
  }, [load]);
  useEffect(() => {
    if (status?.state !== "running") return;
    const t = setInterval(() => void load(), 1000);
    return () => clearInterval(t);
  }, [status?.state, load]);

  if (!isAdmin)
    return (
      <Alert>
        <AlertDescription>Only admins can upgrade this install.</AlertDescription>
      </Alert>
    );

  async function start() {
    if (!form) return;
    const local = upgradeFieldErrors(form);
    setErrors(local);
    if (Object.keys(local).length) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.startUpgrade(toRequest(form));
      setStatus({ state: "running", steps: r.steps, report: null });
    } catch (e) {
      if (e instanceof ApiError && e.fields.length) {
        const mapped: Errors = {};
        for (const f of e.fields) mapped[SERVER_FIELDS[f.field] ?? "superuserUrl"] = f.message;
        setErrors(mapped);
      } else setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function cleanUp() {
    setBusy(true);
    setError(null);
    try {
      await api.cleanUpUpgrade();
      await load();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  const state = status?.state ?? "idle";
  return (
    <div className="max-w-3xl space-y-6">
      <PageHeader
        title="Upgrade to hosted"
        description="Turns this install into hosted mode: many tenants on Postgres, with a portal and an operator console. Your projects become the first tenant."
      />
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      {!status || !form ? (
        <Skeleton className="h-64 w-full" />
      ) : report ? (
        <Done report={report} />
      ) : state === "idle" ? (
        <FormCard form={form} setForm={setForm} errors={errors} busy={busy} onStart={start} askRoles={false} />
      ) : (
        <>
          <Steps steps={status.steps} />
          {state === "failed" && (
            <Failed
              steps={status.steps}
              busy={busy}
              onCleanUp={cleanUp}
              form={form}
              setForm={setForm}
              errors={errors}
              onRetry={start}
            />
          )}
          {state === "succeeded" && (
            <Alert>
              <AlertDescription>The upgrade finished. The server is restarting into hosted mode.</AlertDescription>
            </Alert>
          )}
        </>
      )}
    </div>
  );
}

function FormCard({
  form,
  setForm,
  errors,
  busy,
  onStart,
  askRoles,
}: {
  form: UpgradeForm;
  setForm: (f: UpgradeForm) => void;
  errors: Errors;
  busy: boolean;
  onStart: () => void;
  askRoles: boolean;
}) {
  const set = <K extends keyof UpgradeForm>(k: K, v: UpgradeForm[K]) => setForm({ ...form, [k]: v });
  const port = window.location.port;
  return (
    <Card>
      <CardHeader>
        <CardTitle>Before you start</CardTitle>
      </CardHeader>
      <CardContent className="space-y-5">
        <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
          <li>This is one-way. The SQLite database is left as it is, as a backup, but the server won't use it again.</li>
          <li>
            Projects, tools, auth configs, connections, resources, prompts, access keys and accounts are copied. Admins keep
            their passwords. Members become users who hold access keys.
          </li>
          <li>
            Your account becomes the first dashboard operator with all permissions. Other admins keep tenant access only.
          </li>
          <li>Secrets (env: and keyring:) are read now and stored encrypted. Tools whose secret can't be read are turned off.</li>
          <li>Apps connected with OAuth must connect again. Clients using an access key keep working at the same address.</li>
        </ul>
        {port && (
          <Alert>
            <AlertDescription>
              This server listens on port {port}. Hosted mode builds links without a port, so make it reachable on port 80 or
              443 (a proxy, or MCP_FORGE_BIND=0.0.0.0:80) for sign-in links and OAuth to work.
            </AlertDescription>
          </Alert>
        )}
        <Field id="up-url" label="Postgres superuser URL" error={errors.superuserUrl} hint="Used for the setup only; not stored. Example: postgres://postgres:…@127.0.0.1:5432/postgres">
          <PasswordInput id="up-url" value={form.superuserUrl} onChange={(e) => set("superuserUrl", e.target.value)} />
        </Field>
        <Field id="up-db" label="Database name" error={errors.database} hint="Created if it doesn't exist; an existing one must be empty.">
          <Input id="up-db" value={form.database} onChange={(e) => set("database", e.target.value)} />
        </Field>
        <div className="grid gap-4 sm:grid-cols-[8rem_1fr]">
          <Field id="up-scheme" label="Scheme">
            <Select value={form.publicScheme} onValueChange={(v) => set("publicScheme", v as UpgradeForm["publicScheme"])}>
              <SelectTrigger id="up-scheme">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="https">https</SelectItem>
                <SelectItem value="http">http</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          <Field id="up-host" label="Public host" error={errors.publicHost} hint="The name clients will use, without a port.">
            <Input id="up-host" value={form.publicHost} onChange={(e) => set("publicHost", e.target.value)} />
          </Field>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field id="up-tname" label="Tenant name" error={errors.tenantName}>
            <Input id="up-tname" value={form.tenantName} onChange={(e) => set("tenantName", e.target.value)} />
          </Field>
          <Field id="up-tslug" label="Tenant slug" error={errors.tenantSlug} hint="In the portal address: /t/slug/">
            <Input id="up-tslug" value={form.tenantSlug} onChange={(e) => set("tenantSlug", e.target.value)} />
          </Field>
        </div>
        {(askRoles || form.roles !== "create") && (
          <div className="space-y-4 rounded-md border p-4">
            <p className="text-sm">
              The roles <code>forge_app</code> and <code>forge_operator</code> already exist on this Postgres server. They are
              shared by every database there.
            </p>
            <Field id="up-roles" label="What to do">
              <Select value={form.roles} onValueChange={(v) => set("roles", v as UpgradeForm["roles"])}>
                <SelectTrigger id="up-roles">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="reset">Reset their passwords</SelectItem>
                  <SelectItem value="use">Use them with their current passwords</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            {form.roles === "use" && (
              <div className="grid gap-4 sm:grid-cols-2">
                <Field id="up-app" label="forge_app password" error={errors.appPassword}>
                  <PasswordInput id="up-app" value={form.appPassword} onChange={(e) => set("appPassword", e.target.value)} />
                </Field>
                <Field id="up-op" label="forge_operator password">
                  <PasswordInput id="up-op" value={form.operatorPassword} onChange={(e) => set("operatorPassword", e.target.value)} />
                </Field>
              </div>
            )}
          </div>
        )}
        <Button onClick={onStart} disabled={busy}>
          {busy && <Loader2Icon className="animate-spin" />}
          Upgrade to hosted
        </Button>
      </CardContent>
    </Card>
  );
}

function StepIcon({ s }: { s: UpgradeStep }) {
  switch (s.status) {
    case "running":
      return <Loader2Icon className="size-4 animate-spin text-primary" aria-label="Running" />;
    case "done":
      return <CheckCircle2Icon className="size-4 text-success" aria-label="Done" />;
    case "failed":
      return <XCircleIcon className="size-4 text-destructive" aria-label="Failed" />;
    default:
      return <CircleIcon className="size-4 text-muted-foreground" aria-label="Pending" />;
  }
}

function Steps({ steps }: { steps: UpgradeStep[] }) {
  return (
    <Card>
      <CardContent className="pt-6">
        <ol className="space-y-3">
          {steps.map((s) => (
            <li key={s.id} className="flex gap-3">
              <span className="mt-0.5">
                <StepIcon s={s} />
              </span>
              <div className="min-w-0">
                <p className={s.status === "pending" ? "text-sm text-muted-foreground" : "text-sm font-medium"}>{stepLabel(s.id)}</p>
                {s.message && <p className="break-words text-xs text-muted-foreground">{s.message}</p>}
              </div>
            </li>
          ))}
        </ol>
      </CardContent>
    </Card>
  );
}

function Failed({
  steps,
  busy,
  onCleanUp,
  form,
  setForm,
  errors,
  onRetry,
}: {
  steps: UpgradeStep[];
  busy: boolean;
  onCleanUp: () => void;
  form: UpgradeForm;
  setForm: (f: UpgradeForm) => void;
  errors: Errors;
  onRetry: () => void;
}) {
  const failed = steps.find((s) => s.status === "failed");
  const atCheck = failed?.id === "check";
  return (
    <>
      <Alert variant="destructive">
        <AlertTitle>{failed ? `${stepLabel(failed.id)} failed` : "The upgrade failed"}</AlertTitle>
        <AlertDescription>
          <p>{failed?.message ?? "See the server log."}</p>
          <p className="mt-2">
            {atCheck
              ? "Nothing was changed. Fix the settings below and try again."
              : "This install is still self-hosted and unchanged. Clean up removes the database, roles and key file the upgrade made."}
          </p>
        </AlertDescription>
      </Alert>
      {atCheck ? (
        <FormCard form={form} setForm={setForm} errors={errors} busy={busy} onStart={onRetry} askRoles={rolesExist(steps)} />
      ) : (
        <Button variant="outline" onClick={onCleanUp} disabled={busy}>
          {busy && <Loader2Icon className="animate-spin" />}
          Clean up
        </Button>
      )}
    </>
  );
}

/** The new server answers once `/api/upgrade` is gone (hosted has none). */
function useRestarted(): boolean {
  const [up, setUp] = useState(false);
  useEffect(() => {
    let stop = false;
    const t = setInterval(async () => {
      try {
        const h = await fetch("/healthz", { cache: "no-store" });
        const u = await fetch("/api/upgrade", { cache: "no-store", credentials: "same-origin" });
        if (!stop && h.ok && u.status === 404) {
          setUp(true);
          clearInterval(t);
        }
      } catch {
        // Restarting: not answering yet.
      }
    }, 1000);
    return () => {
      stop = true;
      clearInterval(t);
    };
  }, []);
  return up;
}

function Done({ report }: { report: UpgradeReport }) {
  const restarted = useRestarted();
  return <UpgradeComplete report={report} restarted={restarted} />;
}

export function UpgradeComplete({ report, restarted }: { report: UpgradeReport; restarted: boolean }) {
  return (
    <div className="space-y-4">
      <Alert>
        <AlertTitle>This install is now hosted</AlertTitle>
        <AlertDescription>
          {report.operator_setup ??
            "Sign in to the dashboard with the administrator username and password you used to start this upgrade."}
        </AlertDescription>
      </Alert>
      <Card>
        <CardContent className="space-y-4 pt-6">
          {report.replacement_keys.length > 0 && (
            <div className="space-y-1.5">
              <p className="text-sm font-medium">Copy these MCP access keys before leaving this page.</p>
              <p className="text-sm">They replace the admin token for each project and appear only once.</p>
              {report.replacement_keys.map(([slug, key]) => (
                <div key={slug} className="space-y-1">
                  <p className="text-xs text-muted-foreground">{slug}</p>
                  <CopyBlock code={key} label={`Copy key for ${slug}`} />
                </div>
              ))}
            </div>
          )}
          {report.disabled_tools.length > 0 && (
            <p className="text-sm">
              Turned off (set their secrets in the portal, then turn them on): {report.disabled_tools.join(", ")}
            </p>
          )}
          {report.reconnect_apps.length > 0 && <p className="text-sm">Connect these apps again: {report.reconnect_apps.join(", ")}</p>}
          <p className="text-sm text-muted-foreground">
            Tenant portal {report.portal_url}
          </p>
        </CardContent>
      </Card>
      {restarted ? (
        <Button asChild>
          <a href={report.console_url}>Go to dashboard sign-in</a>
        </Button>
      ) : (
        <Button disabled>
          <Loader2Icon className="animate-spin" /> Restarting…
        </Button>
      )}
    </div>
  );
}
