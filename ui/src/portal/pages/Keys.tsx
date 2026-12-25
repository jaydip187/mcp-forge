import { useState } from "react";
import { toast } from "sonner";

import { CopyBlock } from "@/components/CopyBlock";
import { PageHeader } from "@/components/PageHeader";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { projectLabel } from "@/lib/projectPick";
import { client, message, useLoad, useSession } from "../context";
import { expiresAt, expiryHint, inDays } from "../keyLife";
import { href } from "../routes";
import { connectSnippet } from "../snippets";
import type { AccessKey, Inbound, KeyOwner, PortalMember, PortalUser, ProjectSummary } from "../types";
import { Loaded, when } from "./common";
import { ConfirmButton, removalWarning } from "../confirm";

const SOON_DAYS = 7;
const DAY_MS = 86_400_000;

/** The select's value for an owner: `me` or `user:{id}`. */
function ownerBody(choice: string, me: string): KeyOwner {
  return choice === "me" ? { member: me } : { user: choice.slice("user:".length) };
}

/** Access keys are for programs that can't sign in. The key is shown once, at creation. */
export function Keys() {
  const session = useSession();
  const projects = useLoad<ProjectSummary[]>("/projects");
  const users = useLoad<PortalUser[]>("/users");
  const members = useLoad<PortalMember[]>("/members");
  const inbound = useLoad<Inbound>("/inbound");
  const [project, setProject] = useState<string | null>(null);
  const slug = project ?? projects.data?.[0]?.slug ?? null;
  const server = projects.data?.find((p) => p.slug === slug) ?? null;
  const keys = useLoad<AccessKey[]>(slug ? `/projects/${encodeURIComponent(slug)}/keys` : null);
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [owner, setOwner] = useState("");
  const [days, setDays] = useState("");
  const [busy, setBusy] = useState(false);
  const [issued, setIssued] = useState<string | null>(null);

  const cap = inbound.data?.ceiling.key_max_days ?? null;
  const keysOff = inbound.data !== null && !(inbound.data.ceiling.api_key && inbound.data.choice.api_key);
  // Users who may use this server; a key for anyone else would be refused.
  const eligible = (users.data ?? []).filter((u) => u.projects === null || (slug !== null && u.projects.includes(slug)));
  const daysNum = Number(days);
  const daysBad = days.trim() !== "" && (!Number.isInteger(daysNum) || daysNum < 1 || (cap !== null && daysNum > cap));

  function ownerName(o: KeyOwner | null): string {
    if (!o) return "No owner";
    if ("user" in o) return users.data?.find((u) => u.id === o.user)?.login ?? "Removed user";
    if (o.member === session.member_id) return "You";
    const m = members.data?.find((x) => x.id === o.member);
    return m ? (m.login ?? m.email ?? m.subject ?? "Member") : "Member";
  }

  async function create(e: React.FormEvent) {
    e.preventDefault();
    if (!slug || !owner || daysBad) return;
    setBusy(true);
    try {
      const k = await client.send<{ key: string }>("POST", `/projects/${encodeURIComponent(slug)}/keys`, {
        name,
        owner: ownerBody(owner, session.member_id),
        expires_at: expiresAt(days),
      });
      setIssued(k.key);
      setName("");
      setOwner("");
      setDays("");
      keys.reload();
    } catch (err) {
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  async function revoke(k: AccessKey) {
    try {
      await client.send("DELETE", `/keys/${k.id}`);
      toast.success(`${k.name} revoked`);
      keys.reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  function close() {
    setCreating(false);
    setIssued(null);
  }

  const now = Date.now();
  const soon = (keys.data ?? []).filter((k) => {
    if (!k.expires_at) return false;
    const left = new Date(k.expires_at).getTime() - now;
    return left > 0 && left <= SOON_DAYS * DAY_MS;
  });

  return (
    <>
      <PageHeader
        title="Access keys"
        description="For users and scripts that call an MCP server without signing in. Each key acts for a user or for you."
        actions={
          <Button onClick={() => setCreating(true)} disabled={!slug}>
            New key
          </Button>
        }
      />
      {keysOff && (
        <Alert>
          <AlertDescription>
            <span>
              Access keys are turned off for this workspace, so keys won't work until they are turned on in <a className="underline" href={href({ page: "access" })}>Access</a>.
            </span>
          </AlertDescription>
        </Alert>
      )}
      <Loaded data={projects.data} error={projects.error}>
        {(list) => (
          <div className="max-w-xs space-y-2">
            <Label htmlFor="key-project">Server</Label>
            <Select value={slug ?? undefined} onValueChange={setProject}>
              <SelectTrigger id="key-project">
                <SelectValue placeholder="No servers" />
              </SelectTrigger>
              <SelectContent>
                {list.map((p) => (
                  <SelectItem key={p.slug} value={p.slug}>
                    {projectLabel(p, list)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}
      </Loaded>
      {soon.length > 0 && (
        <Alert>
          <AlertDescription>
            {soon.map((k) => `${k.name}: ${inDays(k.expires_at).toLowerCase()}`).join(" · ")}. Nothing is mailed; create replacements before they expire.
          </AlertDescription>
        </Alert>
      )}
      {slug && (
        <Loaded data={keys.data} error={keys.error}>
          {(list) =>
            list.length === 0 ? (
              <p className="text-sm text-muted-foreground">No access keys for this server.</p>
            ) : (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Name</TableHead>
                    <TableHead>Acts for</TableHead>
                    <TableHead>Starts with</TableHead>
                    <TableHead>Expiry</TableHead>
                    <TableHead>Last used</TableHead>
                    <TableHead className="text-right">Actions</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {list.map((k) => (
                    <TableRow key={k.id}>
                      <TableCell>{k.name}</TableCell>
                      <TableCell className={k.owner ? undefined : "text-muted-foreground"}>{ownerName(k.owner)}</TableCell>
                      <TableCell className="font-mono">{k.prefix}…</TableCell>
                      <TableCell title={k.expires_at ? when(k.expires_at) : undefined}>{inDays(k.expires_at)}</TableCell>
                      <TableCell>{when(k.last_used_at)}</TableCell>
                      <TableCell className="text-right">
                        <ConfirmButton label="Revoke" title={`Revoke ${k.name}?`} warning={removalWarning("key", k.name, [])} onConfirm={() => revoke(k)} />
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
      )}
      <Dialog open={creating} onOpenChange={(o) => !o && !issued && close()}>
        <DialogContent
          className="max-w-xl"
          showCloseButton={!issued}
          onEscapeKeyDown={(e) => issued && e.preventDefault()}
          onInteractOutside={(e) => issued && e.preventDefault()}
        >
          {issued ? (
            <div className="space-y-4">
              <DialogHeader>
                <DialogTitle>Copy the key now</DialogTitle>
                <DialogDescription>It won't be shown again: only a hash is kept. Send it as a Bearer token.</DialogDescription>
              </DialogHeader>
              <CopyBlock code={issued} label="access key" />
              {server && (
                <div className="space-y-2">
                  <p className="text-sm text-muted-foreground">To check it, this lists the server's tools:</p>
                  <CopyBlock code={connectSnippet("curl", server.mcp_url, issued)} label="curl command" />
                </div>
              )}
              <DialogFooter>
                <Button onClick={close}>Done</Button>
              </DialogFooter>
            </div>
          ) : (
            <form onSubmit={create} className="space-y-4">
              <DialogHeader>
                <DialogTitle>New access key</DialogTitle>
                <DialogDescription>For {server?.name ?? "this server"}. A name helps you tell keys apart later.</DialogDescription>
              </DialogHeader>
              <div className="space-y-2">
                <Label htmlFor="key-name">Name</Label>
                <Input id="key-name" value={name} onChange={(e) => setName(e.target.value)} required />
              </div>
              <div className="space-y-2">
                <Label htmlFor="key-owner">Acts for</Label>
                <Select value={owner || undefined} onValueChange={setOwner}>
                  <SelectTrigger id="key-owner">
                    <SelectValue placeholder="Choose a user or yourself" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="me">Me</SelectItem>
                    {eligible.map((u) => (
                      <SelectItem key={u.id} value={`user:${u.id}`}>
                        {u.display_name ? `${u.display_name} (${u.login})` : u.login}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <p className="text-xs text-muted-foreground">
                  Only users who may use this server are listed. Add users on <a className="underline" href={href({ page: "users" })}>Users</a>.
                </p>
              </div>
              <div className="space-y-2">
                <Label htmlFor="key-days">Expires in (days)</Label>
                <Input
                  id="key-days"
                  type="number"
                  inputMode="numeric"
                  min={1}
                  max={cap ?? undefined}
                  step={1}
                  value={days}
                  onChange={(e) => setDays(e.target.value)}
                  aria-invalid={daysBad || undefined}
                  className="max-w-40"
                />
                <p className={daysBad ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
                  {daysBad ? (cap !== null ? `Enter a whole number from 1 to ${cap}.` : "Enter a whole number of days, 1 or more.") : expiryHint(cap)}
                </p>
              </div>
              <DialogFooter>
                <Button type="submit" disabled={!name || !owner || daysBad || busy}>
                  Create
                </Button>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>
    </>
  );
}
