import { useEffect, useRef, useState, type FormEvent } from "react";
import { MoreHorizontalIcon } from "lucide-react";
import { toast } from "sonner";

import { ErrorBanner } from "@/components/ErrorBanner";
import { PasswordInput } from "@/components/PasswordInput";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { usePermissions } from "@/lib/permissions";
import { when } from "@/portal/pages/common";
import type { LinkStatus, ProjectSecret, ProjectSecretList, SecretOwner } from "@/types";

import type { ConsoleClient } from "./client";
import {
  ACTION_LABEL,
  buttonId,
  doneMessage,
  errorLines,
  focusOrder,
  HEADING_ID,
  lastOnly,
  moreId,
  ownerWarning,
  removeWarning,
  rowActions,
  secretRequest,
  secretState,
  TENANT_CHANGED_NOTE,
  type SecretAction,
} from "./secretOwners";
import { errText, useOp } from "./useOp";

/** `next` is the secret listed after `row`. */
type Ask = { action: SecretAction; row: ProjectSecret; next?: string };

/**
 * The secrets of one tenant project: who manages each, and the operator's own
 * values. The caller keys it by tenant and project.
 */
export function ProjectSecrets({
  client,
  base,
  project,
  onChanged,
}: {
  client: ConsoleClient;
  /** The tenant's path, `/tenants/{slug}`. */
  base: string;
  project: { slug: string; linked?: { version: number; status: LinkStatus }; tools: { name: string; enabled: boolean }[] };
  onChanged: () => void;
}) {
  const path = `${base}/projects/${encodeURIComponent(project.slug)}/secrets`;
  const { data, error, reload, put } = useOp<ProjectSecretList>(client, path);
  const { who } = usePermissions();
  const canWrite = !!who?.scopes.includes("secrets:write");
  const linked = !!project.linked;
  const [ask, setAsk] = useState<Ask | null>(null);
  // The last owner chosen for new secrets, shown until the server has answered.
  const [saving, setSaving] = useState<SecretOwner | null>(null);

  // A release or an import can change which secrets the project uses.
  const stamp = JSON.stringify([project.linked?.version, project.linked?.status, project.tools.map((t) => t.name)]);
  const seen = useRef(stamp);
  useEffect(() => {
    if (seen.current === stamp) return;
    seen.current = stamp;
    reload();
  }, [stamp, reload]);

  /** Sends a change, then reloads this table and the projects, whatever came of it. */
  async function send({ method, path: rest, body }: ReturnType<typeof secretRequest>) {
    try {
      return await client.send(method, `${path}${rest}`, body);
    } finally {
      reload();
      onChanged();
    }
  }

  async function saveNew(owner: SecretOwner) {
    try {
      // The PATCH answers with the whole listing.
      put((await send({ method: "PATCH", path: "", body: { new_secret_owner: owner } })) as ProjectSecretList);
      toast.success(`New secrets go to ${owner === "operator" ? "you" : "the tenant"}`);
    } catch (e) {
      toast.error(errText(e));
    }
  }
  const save = useRef(saveNew);
  save.current = saveNew;
  // The picker stays enabled, so that it keeps keyboard focus.
  const [saveLast] = useState(() => lastOnly((owner: SecretOwner) => save.current(owner), () => setSaving(null)));
  function chooseNew(owner: SecretOwner) {
    setSaving(owner);
    void saveLast(owner);
  }

  // Once shown it stays, so that focus isn't lost with the last secret.
  const shown = useRef(false);
  if (data && data.secrets.length > 0) shown.current = true;

  if (!data) return error ? <ErrorBanner error={error} /> : null;
  if (!shown.current) return null;

  return (
    <section className="space-y-2" aria-labelledby={HEADING_ID}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 id={HEADING_ID} tabIndex={-1} className="font-bold outline-none">
          Secrets
        </h3>
        {canWrite ? (
          <div className="flex items-center gap-2 text-sm">
            <span aria-hidden="true">New secrets go to</span>
            <Select value={saving ?? data.new_secret_owner} onValueChange={(v) => chooseNew(v as SecretOwner)}>
              <SelectTrigger className="w-32" aria-label="New secrets go to" aria-busy={!!saving}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="tenant">Tenant</SelectItem>
                <SelectItem value="operator" disabled={data.tenant_changed}>
                  Operator
                </SelectItem>
              </SelectContent>
            </Select>
          </div>
        ) : (
          <p className="text-sm">New secrets go to: {data.new_secret_owner === "operator" ? "Operator" : "Tenant"}</p>
        )}
      </div>
      {canWrite && data.tenant_changed && <p className="text-sm text-muted-foreground">{TENANT_CHANGED_NOTE}</p>}
      {error && <ErrorBanner error={error} onRetry={reload} />}
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Secret</TableHead>
            <TableHead>Managed by</TableHead>
            <TableHead>State</TableHead>
            {canWrite && <TableHead className="text-right">Actions</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {data.secrets.map((row, i) => {
            const { buttons, menu } = rowActions(row, { canWrite, tenantChanged: data.tenant_changed });
            const open = (action: SecretAction) => setAsk({ action, row, next: data.secrets[i + 1]?.name });
            return (
              <TableRow key={row.name}>
                <TableCell>
                  <span className="break-all font-mono text-sm">{row.name}</span>
                  {!row.used && (
                    <Badge variant="outline" className="ml-2">
                      Not used
                    </Badge>
                  )}
                </TableCell>
                <TableCell>{row.owner === "operator" ? "Operator" : "Tenant"}</TableCell>
                <TableCell>{secretState(row, when)}</TableCell>
                {canWrite && (
                  <TableCell className="space-x-2 text-right">
                    {buttons.map((action) => (
                      <Button
                        key={action}
                        id={buttonId(action, row.name)}
                        size="sm"
                        variant={action === "remove" ? "ghost" : "outline"}
                        aria-label={`${ACTION_LABEL[action]} ${row.name}`}
                        onClick={() => open(action)}
                      >
                        {ACTION_LABEL[action]}
                      </Button>
                    ))}
                    <DropdownMenu>
                      <DropdownMenuTrigger asChild>
                        <Button id={moreId(row.name)} size="sm" variant="ghost" aria-label={`More actions for ${row.name}`}>
                          <MoreHorizontalIcon aria-hidden="true" />
                        </Button>
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" className="w-56">
                        {menu.map(({ action, disabled }) => (
                          <div key={action}>
                            <DropdownMenuItem
                              disabled={disabled}
                              aria-describedby={disabled ? `secret-why-${row.name}` : undefined}
                              onSelect={() => open(action)}
                            >
                              {ACTION_LABEL[action]}
                            </DropdownMenuItem>
                            {disabled && (
                              <p id={`secret-why-${row.name}`} className="px-1.5 pb-1 text-xs text-muted-foreground">
                                Not possible: the tenant added its own tools to this MCP server.
                              </p>
                            )}
                          </div>
                        ))}
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </TableCell>
                )}
              </TableRow>
            );
          })}
          {data.secrets.length === 0 && (
            <TableRow>
              <TableCell colSpan={canWrite ? 4 : 3} className="text-muted-foreground">
                This project uses no secrets now.
              </TableCell>
            </TableRow>
          )}
        </TableBody>
      </Table>
      {ask && canWrite && (
        <SecretDialog ask={ask} linked={linked} toolsOff={project.tools.some((t) => !t.enabled)} send={send} onClose={() => setAsk(null)} />
      )}
    </section>
  );
}

/** One change to one secret. Mounted only while open, so a typed value goes with it. */
function SecretDialog({
  ask: { action, row, next },
  linked,
  toolsOff,
  send,
  onClose,
}: {
  ask: Ask;
  linked: boolean;
  toolsOff: boolean;
  send: (request: ReturnType<typeof secretRequest>) => Promise<unknown>;
  onClose: () => void;
}) {
  const { name } = row;
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string[]>([]);
  const done = useRef(false);
  const needsValue = action === "set" || action === "replace";
  const { title, text } = {
    set: { title: `Set ${name}`, text: "It's encrypted when saved. Nobody can read it back, including you." },
    replace: { title: `Replace ${name}`, text: "It's encrypted when saved. Nobody can read it back, including you." },
    remove: { title: `Remove ${name}?`, text: removeWarning(row, linked) },
    restore: {
      title: `Restore the previous value of ${name}?`,
      text: `The value set before v${row.version} becomes active again. The current value is kept as the previous one, so you can switch back.`,
    },
    "to-tenant": { title: `Let the tenant manage ${name}?`, text: ownerWarning(row, "tenant", linked) },
    "to-operator": { title: `Manage ${name} yourself?`, text: ownerWarning(row, "operator", linked) },
  }[action];

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setFailed([]);
    try {
      await send(secretRequest(action, name, value));
      done.current = true;
      toast.success(doneMessage(action, name, { linked, toolsOff, value }));
      setValue("");
      onClose();
    } catch (err) {
      setFailed(errorLines(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent
        onCloseAutoFocus={(e) => {
          // Back to what opened it, or near it if the change takes that away.
          const back = focusOrder(action, row, done.current, next)
            .map((id) => document.getElementById(id))
            .find((el) => el !== null);
          if (!back) return;
          e.preventDefault();
          back.focus();
        }}
      >
        <form onSubmit={submit} className="space-y-4">
          <DialogHeader>
            <DialogTitle className="break-all">{title}</DialogTitle>
            <DialogDescription>{text}</DialogDescription>
          </DialogHeader>
          {(needsValue || action === "to-operator") && (
            <div className="space-y-2">
              <Label htmlFor="project-secret-value">
                Value of {name}
                {!needsValue && " (optional)"}
              </Label>
              <PasswordInput
                id="project-secret-value"
                what={`value of ${name}`}
                autoComplete="new-password"
                spellCheck={false}
                required={needsValue}
                value={value}
                onChange={(e) => setValue(e.target.value)}
              />
            </div>
          )}
          {failed.length > 0 && (
            <div role="alert" className="text-sm text-destructive">
              {failed.map((l) => (
                <p key={l}>{l}</p>
              ))}
            </div>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose} disabled={busy}>
              Cancel
            </Button>
            <Button type="submit" variant={action === "remove" || action === "to-tenant" ? "destructive" : "default"} disabled={busy || (needsValue && !value)}>
              {needsValue ? "Save" : ACTION_LABEL[action]}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
