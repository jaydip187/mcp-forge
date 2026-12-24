import { useState } from "react";
import { toast } from "sonner";

import { CopyBlock } from "@/components/CopyBlock";
import { EmailField } from "@/components/EmailField";
import { PageHeader } from "@/components/PageHeader";
import { ShownOnce, type Once } from "@/components/ShownOnce";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ConfirmButton } from "../confirm";
import { client, message, useLoad, useSession } from "../context";
import { testResult, useUserCheckSaved, type TestAnswer, type UserCheck as Check } from "../userCheck";
import { Loaded } from "./common";

const secretOnce = (value: string): Once => ({
  title: "Signing secret",
  label: "Signing secret",
  value,
  expires_at: null,
  note: "This secret is shown once. Your system uses it to check that a request really comes from here.",
});

function Address({ check, onSaved, onSecret }: { check: Check; onSaved: () => void; onSecret: (s: string) => void }) {
  const [url, setUrl] = useState(check.url ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const r = await client.send<Check>("PUT", "/user-check", { url: url.trim() });
      if (r.secret) onSecret(r.secret);
      toast.success("Saved. New people are now checked against your system.");
      onSaved();
    } catch (err) {
      setError(message(err).replace(/^url: /, ""));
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
          placeholder="https://api.example.com/user-check"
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
      <p id="check-url-note" className={error ? "text-sm text-destructive" : "text-xs text-muted-foreground"}>
        {error ?? "An https address on the public internet that your system answers."}
      </p>
    </form>
  );
}

function Test() {
  const [email, setEmail] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  async function run(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setResult(null);
    try {
      const typed = email.trim();
      setResult(testResult(typed, await client.send<TestAnswer>("POST", "/user-check/test", { email: typed })));
    } catch (err) {
      setResult({ ok: false, text: message(err) });
    } finally {
      setBusy(false);
    }
  }
  return (
    <form onSubmit={run} className="space-y-3">
      <EmailField id="check-test" label="Test with an email" value={email} onChange={setEmail} hint="Asks your system now. Nobody is added." />
      <Button type="submit" variant="outline" disabled={busy || !email.trim()}>
        {busy ? "Asking…" : "Test"}
      </Button>
      <p role="status" className={result?.ok === false ? "text-sm text-destructive" : "text-sm"}>
        {result?.text}
      </p>
    </form>
  );
}

/** Where the tenant's own system says whether a person exists, asked before someone is added. */
export function UserCheck() {
  const { data, error, reload } = useLoad<Check>("/user-check");
  const { slug } = useSession().tenant;
  const saved = useUserCheckSaved();
  const [once, setOnce] = useState<Once | null>(null);
  async function newSecret() {
    try {
      setOnce(secretOnce((await client.send<{ secret: string }>("POST", "/user-check/secret")).secret));
    } catch (e) {
      toast.error(message(e));
    }
  }
  async function turnOff() {
    try {
      await client.send("DELETE", "/user-check");
      toast.success("Turned off. New people aren't checked any more.");
      saved(false);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  return (
    <>
      <PageHeader title="User check" description="Before someone is added here, we ask your own system whether that person exists. If it says no, or doesn't answer, they aren't added." />
      <Loaded data={data} error={error}>
        {(c) => (
          <div className="max-w-xl space-y-8">
            <Address
              key={c.url ?? ""}
              check={c}
              onSaved={() => {
                saved(true);
                reload();
              }}
              onSecret={(s) => setOnce(secretOnce(s))}
            />
            <div className="space-y-2">
              <p className="text-sm font-medium">What your system gets and answers</p>
              <CopyBlock label="Example request" code={`POST ${c.url ?? "https://api.example.com/user-check"}\n${JSON.stringify({ tenant_id: c.tenant_id, tenant: slug, email: "ana@example.com" }, null, 2)}`} />
              <CopyBlock label="Example answer" code={'{ "exists": true }'} />
              <p className="text-xs text-muted-foreground">
                Every request has your tenant ID. Refuse one without it, and look for the person only inside that tenant. Answer with status 200 within 5 seconds.
              </p>
            </div>
            <div className="space-y-2">
              <p className="text-sm font-medium">Tenant ID</p>
              <CopyBlock inline label="Tenant ID" code={c.tenant_id} />
            </div>
            {c.url && (
              <>
                <Test />
                <div className="flex flex-wrap gap-2 border-t pt-4">
                  <ConfirmButton label="New signing secret" title="Make a new signing secret?" warning="The old one stops at once. Until your system has the new one, it may refuse our requests, and nobody can be added." onConfirm={newSecret} />
                  <ConfirmButton label="Turn off" title="Turn off the user check?" warning="People can then be added without your system confirming them. The signing secret is deleted." onConfirm={turnOff} />
                </div>
              </>
            )}
          </div>
        )}
      </Loaded>
      <ShownOnce once={once} onClose={() => setOnce(null)} />
    </>
  );
}
