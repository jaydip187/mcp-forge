import { useEffect, useState, type FormEvent } from "react";
import { TriangleAlertIcon } from "lucide-react";
import { toast } from "sonner";

import { operator } from "@/api";
import { CopyBlock } from "@/components/CopyBlock";
import { EmailField } from "@/components/EmailField";
import { Field } from "@/components/FormSection";
import { ShownOnce, type Once } from "@/components/ShownOnce";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { href } from "@/lib/router";
import { ConfirmButton } from "@/portal/confirm";

import { errText } from "./useOp";
import { checkPath, client, testResult, type ProjectCheck, type TestAnswer } from "./userCheck";

const EXAMPLE_URL = "https://api.example.com/user-check";

const secretOnce = (value: string): Once => ({
  title: "Signing secret",
  label: "Signing secret",
  value,
  expires_at: null,
  note: "This secret is shown once. Your product uses it to check that a request really comes from here.",
});

/** Stays until an address is saved, so it has no way to dismiss it. */
export function UserCheckWarning({ projectId }: { projectId: string }) {
  return (
    <Alert role="status">
      <TriangleAlertIcon aria-hidden />
      <AlertDescription className="text-foreground">
        <p>
          New people aren't checked with this product.{" "}
          <a className="font-medium underline underline-offset-4" href={href.project(projectId, "settings")}>
            Set up the user check
          </a>
          .
        </p>
      </AlertDescription>
    </Alert>
  );
}

function Address({ at, check, onSaved, onSecret }: { at: string; check: ProjectCheck; onSaved: () => void; onSecret: (s: string) => void }) {
  const [url, setUrl] = useState(check.url ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function save(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const r = await client.send<ProjectCheck>("PUT", at, { url: url.trim() });
      if (r.secret) onSecret(r.secret);
      toast.success("Saved. New people are now checked with this product.");
      onSaved();
    } catch (err) {
      setError(errText(err).replace(/^url: /, ""));
    } finally {
      setBusy(false);
    }
  }
  return (
    <form onSubmit={save} className="space-y-2">
      <Label htmlFor="check-url">Check address</Label>
      <div className="flex gap-2">
        <Input
          id="check-url"
          type="url"
          placeholder={EXAMPLE_URL}
          value={url}
          onChange={(e) => setUrl(e.target.value)}
          aria-invalid={!!error}
          aria-describedby="check-url-note"
          required
        />
        <Button type="submit" disabled={busy || !url.trim() || url.trim() === check.url}>
          Save
        </Button>
      </div>
      <p id="check-url-note" role={error ? "alert" : undefined} className={error ? "text-sm text-destructive" : "text-xs text-muted-foreground"}>
        {error ?? "An https address on the public internet that this project's product answers."}
      </p>
    </form>
  );
}

function Test({ at }: { at: string }) {
  const [tenants, setTenants] = useState<{ slug: string; name: string }[] | null>(null);
  const [tenant, setTenant] = useState("");
  const [email, setEmail] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  useEffect(() => {
    operator.tenants().then(
      (r) => setTenants(r.items),
      (e) => setResult({ ok: false, text: errText(e) }),
    );
  }, []);
  async function run(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setResult(null);
    try {
      const typed = email.trim();
      setResult(testResult(typed, tenant, await client.send<TestAnswer>("POST", `${at}/test`, { tenant, email: typed })));
    } catch (err) {
      setResult({ ok: false, text: errText(err).replace(/^email: /, "") });
    } finally {
      setBusy(false);
    }
  }
  return (
    <form onSubmit={run} className="space-y-3 border-t pt-5">
      <Field id="check-tenant" label="Test in tenant">
        <Select value={tenant} onValueChange={setTenant} disabled={!tenants?.length}>
          <SelectTrigger id="check-tenant" className="w-full">
            <SelectValue placeholder={!tenants ? "Loading…" : tenants.length ? "Pick a tenant" : "No tenants yet"} />
          </SelectTrigger>
          <SelectContent>
            {(tenants ?? []).map((t) => (
              <SelectItem key={t.slug} value={t.slug}>
                {t.name} ({t.slug})
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      <EmailField id="check-test" label="With this email" value={email} onChange={setEmail} hint="Asks your product now. Nobody is added." />
      <Button type="submit" variant="outline" disabled={busy || !tenant || !email.trim()}>
        {busy ? "Asking…" : "Test"}
      </Button>
      <p role="status" className={result?.ok === false ? "text-sm text-destructive" : "text-sm"}>
        {result?.text}
      </p>
    </form>
  );
}

/** In the settings of the operator's own project: where the product behind it says whether a person exists. */
export function ProjectUserCheck({ projectId, check, error, onChanged }: { projectId: string; check: ProjectCheck | null; error: string | null; onChanged: () => void }) {
  const at = checkPath(projectId);
  const [once, setOnce] = useState<Once | null>(null);
  async function newSecret() {
    try {
      setOnce(secretOnce((await client.send<{ secret: string }>("POST", `${at}/secret`)).secret));
    } catch (e) {
      toast.error(errText(e));
    }
  }
  async function turnOff() {
    try {
      await client.send("DELETE", at);
      toast.success("Turned off. New people aren't checked with this product any more.");
      onChanged();
    } catch (e) {
      toast.error(errText(e));
    }
  }
  const example = { tenant_id: "2b0c8a4e-5b1f-4a3c-9d57-0e6f1c2d3a4b", tenant: "acme", project: check?.project, email: "ana@example.com" };
  return (
    <Card>
      <CardHeader>
        <CardTitle>User check</CardTitle>
        <CardDescription>
          Before anyone in a tenant is given this project, its product is asked whether that person exists. If it says no, or doesn't answer, they don't get it.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-5">
        {error ? (
          <p role="alert" className="text-sm text-destructive">
            {error}
          </p>
        ) : !check ? (
          <p className="text-sm text-muted-foreground">Loading…</p>
        ) : (
          <>
            <Address key={check.url ?? ""} at={at} check={check} onSaved={onChanged} onSecret={(s) => setOnce(secretOnce(s))} />
            <div className="space-y-2">
              <p className="text-sm font-medium">What your product gets and answers</p>
              <CopyBlock label="Example request" code={`POST ${check.url ?? EXAMPLE_URL}\n${JSON.stringify(example, null, 2)}`} />
              <CopyBlock label="Example answer" code={'{ "exists": true }'} />
              <p className="text-xs text-muted-foreground">
                Every request has the tenant's ID. Refuse one without it, and look for the person only inside that tenant. Answer with status 200 within 5 seconds.
              </p>
            </div>
            {check.url && (
              <>
                <Test at={at} />
                <div className="flex flex-wrap gap-2 border-t pt-4">
                  <ConfirmButton
                    label="New signing secret"
                    title="Make a new signing secret?"
                    warning="The old one stops at once. Until your product has the new one, it may refuse our requests, and nobody can be given this project."
                    onConfirm={newSecret}
                  />
                  <ConfirmButton
                    label="Turn off"
                    title="Turn off the user check?"
                    warning="People in tenants can then be given this project without your product confirming them. The signing secret is deleted."
                    onConfirm={turnOff}
                  />
                </div>
              </>
            )}
          </>
        )}
      </CardContent>
      <ShownOnce once={once} onClose={() => setOnce(null)} />
    </Card>
  );
}
