import { useState } from "react";
import { KeyRoundIcon, PlusIcon } from "lucide-react";
import { toast } from "sonner";

import type { Whoami } from "@/api";
import { EmptyState } from "@/components/EmptyState";
import { ErrorBanner } from "@/components/ErrorBanner";
import { ShownOnce, type Once } from "@/components/ShownOnce";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { ConsoleClient } from "@/console/client";
import { useOp } from "@/console/useOp";
import { ConfirmButton } from "@/portal/confirm";
import { when } from "@/portal/pages/common";
import { SCOPES } from "./scopes";
import {
  DEFAULT_EXPIRY,
  EXPIRY_CHOICES,
  expiryError,
  expiryFrom,
  isExpired,
  saveProblems,
  tokenErrors,
  type ExpiryChoice,
  type OperatorTokenRow,
} from "./tokenForm";

type Made = OperatorTokenRow & { token: string };

export function Tokens({ client, who }: { client: ConsoleClient; who: Whoami }) {
  const allowed = who.scopes.includes("tokens:write");
  const { data, error, reload } = useOp<OperatorTokenRow[]>(client, allowed ? "/tokens" : null);
  const [creating, setCreating] = useState(false);
  const [regenerating, setRegenerating] = useState<OperatorTokenRow | null>(null);
  // Held only while its dialog is open; nothing else keeps the token.
  const [once, setOnce] = useState<Once | null>(null);

  if (!allowed)
    return (
      <Alert>
        <KeyRoundIcon />
        <AlertTitle>Managing tokens needs another permission</AlertTitle>
        <AlertDescription>
          <p>
            Your account doesn't have <code className="font-mono text-xs">tokens:write</code>. Ask whoever manages dashboard accounts for it. You can still
            read the API pages here.
          </p>
        </AlertDescription>
      </Alert>
    );

  function show(t: Made) {
    setCreating(false);
    setRegenerating(null);
    setOnce({
      title: `Copy the token for ${t.name}`,
      label: "API token",
      value: t.token,
      expires_at: t.expires_at,
      note: "This token is shown once; mcp-forge keeps only a hash. Send it as Authorization: Bearer … and store it like a password.",
    });
    reload();
  }

  const now = new Date();
  return (
    <section className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <p className="max-w-[62ch] text-sm leading-relaxed text-muted-foreground">
          Programs send a token to call the API. A token works on <strong className="font-medium text-foreground">every tenant</strong>, within its permissions, so
          give one only to systems your own team runs, never to a customer.
        </p>
        <Button onClick={() => setCreating(true)}>
          <PlusIcon /> New token
        </Button>
      </div>
      {error && <ErrorBanner error={error} onRetry={reload} />}
      {!data && !error && <Skeleton className="h-32 w-full" aria-label="Loading" />}
      {data?.length === 0 && <EmptyState icon={KeyRoundIcon} title="No tokens yet" description="Create one for the first system you want to connect." />}
      {data && data.length > 0 && (
        <div className="overflow-x-auto rounded-xl border border-input bg-card">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Token</TableHead>
                <TableHead>Permissions</TableHead>
                <TableHead>Created</TableHead>
                <TableHead>Last used</TableHead>
                <TableHead>Expires</TableHead>
                <TableHead className="text-right">Actions</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {data.map((t) => (
                <TableRow key={t.id}>
                  <TableCell>
                    <div className="font-medium">{t.name}</div>
                    <div className="font-mono text-xs text-muted-foreground">{t.prefix}…</div>
                  </TableCell>
                  <TableCell className="min-w-56 whitespace-normal">
                    <span className="flex flex-wrap gap-1">
                      {t.scopes.map((s) => (
                        <Badge key={s} variant="secondary" className="font-mono text-[11px]">
                          {s}
                        </Badge>
                      ))}
                    </span>
                  </TableCell>
                  <TableCell>{when(t.created_at)}</TableCell>
                  <TableCell>{when(t.last_used_at)}</TableCell>
                  <TableCell>
                    {when(t.expires_at)}
                    {isExpired(t, now) && (
                      <Badge variant="destructive" className="ml-2">
                        Expired
                      </Badge>
                    )}
                  </TableCell>
                  <TableCell className="text-right whitespace-nowrap">
                    <Button size="sm" variant="ghost" aria-label={`Regenerate ${t.name}`} onClick={() => setRegenerating(t)}>
                      Regenerate
                    </Button>
                    <ConfirmButton
                      label="Revoke"
                      title={`Revoke ${t.name}?`}
                      warning={`Systems using ${t.name} lose access at once. This can't be undone.`}
                      onConfirm={async () => {
                        try {
                          await client.send("DELETE", `/tokens/${t.id}`);
                          toast.success(`Revoked ${t.name}`);
                        } catch (e) {
                          toast.error(e instanceof Error ? e.message : String(e));
                        }
                        reload();
                      }}
                    />
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <Dialog open={creating} onOpenChange={setCreating}>
        <DialogContent className="max-h-[90svh] max-w-xl overflow-y-auto">{creating && <CreateForm client={client} scopes={who.scopes} onMade={show} />}</DialogContent>
      </Dialog>
      <Dialog open={regenerating !== null} onOpenChange={(o) => !o && setRegenerating(null)}>
        <DialogContent>{regenerating && <RegenerateForm client={client} token={regenerating} own={who.scopes} onMade={show} />}</DialogContent>
      </Dialog>
      <ShownOnce once={once} onClose={() => setOnce(null)} />
    </section>
  );
}

function Problem({ id, children }: { id: string; children?: string }) {
  return children ? (
    <p id={id} role="alert" className="text-sm text-destructive">
      {children}
    </p>
  ) : null;
}

function Expiry({
  choice,
  custom,
  error,
  never = true,
  onChoice,
  onCustom,
}: {
  choice: ExpiryChoice;
  custom: string;
  error?: string;
  /** Whether "Never" is offered. */
  never?: boolean;
  onChoice: (c: ExpiryChoice) => void;
  onCustom: (v: string) => void;
}) {
  return (
    <div className="space-y-2">
      <Label htmlFor="tok-expiry">Expires after</Label>
      <div className="flex flex-wrap gap-2">
        <Select value={choice} onValueChange={(v) => onChoice(v as ExpiryChoice)}>
          <SelectTrigger id="tok-expiry" className="w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {EXPIRY_CHOICES.filter((c) => never || c.value !== "never").map((c) => (
              <SelectItem key={c.value} value={c.value}>
                {c.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {choice === "custom" && (
          <Input
            type="datetime-local"
            className="w-56"
            aria-label="Expiry date and time"
            aria-invalid={!!error}
            value={custom}
            onChange={(e) => onCustom(e.target.value)}
          />
        )}
      </div>
      <Problem id="tok-expiry-error">{error}</Problem>
    </div>
  );
}

function CreateForm({ client, scopes: own, onMade }: { client: ConsoleClient; scopes: string[]; onMade: (t: Made) => void }) {
  const [name, setName] = useState("");
  const [scopes, setScopes] = useState<string[]>([]);
  const [choice, setChoice] = useState<ExpiryChoice>(DEFAULT_EXPIRY);
  const [custom, setCustom] = useState("");
  const [errs, setErrs] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  async function submit(e: React.FormEvent) {
    e.preventDefault();
    const now = new Date();
    const local = tokenErrors(name.trim(), scopes, choice, custom, now);
    setErrs(local);
    if (Object.keys(local).length > 0) return;
    setBusy(true);
    try {
      onMade(await client.send<Made>("POST", "/tokens", { name: name.trim(), scopes, expires_at: expiryFrom(choice, custom, now) }));
    } catch (err) {
      setErrs(saveProblems(err));
      setBusy(false);
    }
  }
  // Only what this account holds: the server refuses to grant more.
  const offered = Object.entries(SCOPES).filter(([s]) => own.includes(s));
  return (
    <form onSubmit={submit} className="space-y-5" noValidate>
      <DialogHeader>
        <DialogTitle>New API token</DialogTitle>
        <DialogDescription>Name it after the system that will use it, and give it only the permissions that system needs.</DialogDescription>
      </DialogHeader>
      <div className="space-y-2">
        <Label htmlFor="tok-name">Name</Label>
        <Input
          id="tok-name"
          className="font-mono"
          placeholder="billing-sync"
          autoComplete="off"
          value={name}
          aria-invalid={!!errs.name}
          aria-describedby={errs.name ? "tok-name-error" : undefined}
          onChange={(e) => setName(e.target.value)}
        />
        <Problem id="tok-name-error">{errs.name}</Problem>
      </div>
      <fieldset className="space-y-2" aria-describedby={errs.scopes ? "tok-scopes-error" : undefined}>
        <legend className="text-sm font-medium">Permissions</legend>
        <div className="max-h-72 space-y-1 overflow-y-auto rounded-lg border p-2">
          {offered.map(([s, what]) => (
            <Label key={s} className="flex items-start gap-3 rounded-md p-2 font-normal hover:bg-muted">
              <Checkbox
                className="mt-0.5"
                checked={scopes.includes(s)}
                onCheckedChange={(on) => setScopes((now) => (on === true ? [...now, s] : now.filter((x) => x !== s)))}
              />
              <span className="min-w-0 space-y-0.5">
                <span className="block font-mono text-xs">{s}</span>
                <span className="block text-xs leading-relaxed text-muted-foreground">{what}</span>
              </span>
            </Label>
          ))}
        </div>
        <Problem id="tok-scopes-error">{errs.scopes}</Problem>
      </fieldset>
      <Expiry choice={choice} custom={custom} error={errs.expires_at} onChoice={setChoice} onCustom={setCustom} />
      <Problem id="tok-general">{errs.general}</Problem>
      <DialogFooter>
        <Button type="submit" disabled={busy}>
          Create token
        </Button>
      </DialogFooter>
    </form>
  );
}

function RegenerateForm({ client, token, own, onMade }: { client: ConsoleClient; token: OperatorTokenRow; own: string[]; onMade: (t: Made) => void }) {
  const expired = isExpired(token, new Date());
  const [choice, setChoice] = useState<ExpiryChoice>(DEFAULT_EXPIRY);
  const [custom, setCustom] = useState("");
  const [errs, setErrs] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const lacking = token.scopes.filter((s) => !own.includes(s));
  async function submit(e: React.FormEvent) {
    e.preventDefault();
    const now = new Date();
    const bad = expired ? expiryError(choice, custom, now) : undefined;
    setErrs(bad ? { expires_at: bad } : {});
    if (bad) return;
    setBusy(true);
    try {
      const body = expired ? { expires_at: expiryFrom(choice, custom, now) } : {};
      onMade(await client.send<Made>("POST", `/tokens/${token.id}/regenerate`, body));
    } catch (err) {
      const { name, ...rest } = saveProblems(err);
      setErrs(name ? { general: name } : rest);
      setBusy(false);
    }
  }
  return (
    <form onSubmit={submit} className="space-y-4" noValidate>
      <DialogHeader>
        <DialogTitle>Regenerate {token.name}?</DialogTitle>
        <DialogDescription>
          You get a new token with the same name and permissions. The old one stops working at once, so systems using it fail until you give them the new one.
        </DialogDescription>
      </DialogHeader>
      {lacking.length > 0 && (
        <p role="alert" className="text-sm text-destructive">
          You can't regenerate this token: it has permissions your account lacks ({lacking.join(", ")}).
        </p>
      )}
      {expired && <Expiry never={false} choice={choice} custom={custom} error={errs.expires_at} onChoice={setChoice} onCustom={setCustom} />}
      <Problem id="tok-general">{errs.general ?? (expired ? undefined : errs.expires_at)}</Problem>
      <DialogFooter>
        <Button type="submit" disabled={busy || lacking.length > 0}>
          Regenerate
        </Button>
      </DialogFooter>
    </form>
  );
}
