import { useState } from "react";
import { toast } from "sonner";

import { EmailField } from "@/components/EmailField";
import { PageHeader } from "@/components/PageHeader";
import { ShownOnce, type Once } from "@/components/ShownOnce";
import { UsernameField } from "@/components/UsernameField";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfirmButton, projectsValue, removalWarning } from "../confirm";
import { client, emailProblem, message, useLoad, useSession } from "../context";
import type { OneTimeLink, PortalMember, ProjectSummary } from "../types";
import { Loaded } from "./common";

/** Every server, or some: what a member or user may use. */
export function ServerPicker({
  servers,
  all,
  chosen,
  onChange,
}: {
  servers: ProjectSummary[];
  all: boolean;
  chosen: string[];
  onChange: (all: boolean, chosen: string[]) => void;
}) {
  return (
    <fieldset className="space-y-2">
      <legend className="text-sm font-medium">Servers</legend>
      <label className="flex items-center gap-2 text-sm">
        <Checkbox checked={all} onCheckedChange={(v) => onChange(v === true, chosen)} />
        Every server, including ones added later
      </label>
      {!all && (
        <div className="ml-6 space-y-1.5">
          {servers.map((s) => (
            <label key={s.slug} className="flex items-center gap-2 text-sm">
              <Checkbox
                checked={chosen.includes(s.slug)}
                onCheckedChange={(v) => onChange(false, v === true ? [...chosen, s.slug] : chosen.filter((x) => x !== s.slug))}
              />
              {s.name}
            </label>
          ))}
          {chosen.length === 0 && <p className="text-xs text-muted-foreground">With none chosen they can't use any server.</p>}
        </div>
      )}
    </fieldset>
  );
}

function Invite({ open, servers, onClose, onSaved }: { open: boolean; servers: ProjectSummary[]; onClose: () => void; onSaved: () => void }) {
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<"member" | "admin">("member");
  const [all, setAll] = useState(true);
  const [chosen, setChosen] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<string>();
  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setRefused(undefined);
    try {
      await client.send("POST", "/members", { email, role, projects: projectsValue(all, chosen) });
      toast.success(`${email} can now sign in`);
      setEmail("");
      setAll(true);
      setChosen([]);
      onSaved();
      onClose();
    } catch (err) {
      const m = emailProblem(err);
      if (m) setRefused(m);
      else toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog open={open} onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent>
        <form onSubmit={save} className="space-y-4">
          <DialogHeader>
            <DialogTitle>Add a member</DialogTitle>
            <DialogDescription>They sign in with this email address through your sign-in provider.</DialogDescription>
          </DialogHeader>
          <EmailField
            id="member-email"
            value={email}
            onChange={(v) => {
              setEmail(v);
              setRefused(undefined);
            }}
            error={refused}
          />
          <div className="space-y-2">
            <Label htmlFor="member-role">Role</Label>
            <Select value={role} onValueChange={(v) => setRole(v as "member" | "admin")}>
              <SelectTrigger id="member-role">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="member">Member: connects apps to the servers</SelectItem>
                <SelectItem value="admin">Administrator: also manages secrets, members and keys</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <ServerPicker
            servers={servers}
            all={all}
            chosen={chosen}
            onChange={(a, c) => {
              setAll(a);
              setChosen(c);
            }}
          />
          <DialogFooter>
            <Button type="submit" disabled={!email.trim() || busy}>
              {busy ? "Checking…" : "Add"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export const LINK_NOTE = "This link is shown once. Send it yourself: it isn't emailed.";

/** The one-time link dialog's content for an invite or reset answer. */
export function linkOnce(kind: "invite" | "reset", who: string, l: OneTimeLink): Once {
  return {
    title: kind === "invite" ? `Invite link for ${who}` : `Password reset link for ${who}`,
    label: kind === "invite" ? "Invite link" : "Reset link",
    value: l.url,
    expires_at: l.expires_at,
    note: LINK_NOTE,
  };
}

/** A new administrator who signs in with a password they set from a link. */
function InviteAdmin({ open, onClose, onIssued }: { open: boolean; onClose: () => void; onIssued: (o: Once) => void }) {
  const { slug } = useSession().tenant;
  const [login, setLogin] = useState("");
  const [email, setEmail] = useState("");
  const [refused, setRefused] = useState<string>();
  const [busy, setBusy] = useState(false);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setRefused(undefined);
    try {
      const l = await client.send<OneTimeLink & { login: string }>("POST", "/members/invite-admin", { login: login.trim(), email: email.trim() });
      onIssued(linkOnce("invite", l.login, l));
      setLogin("");
      setEmail("");
      onClose();
    } catch (err) {
      const m = emailProblem(err);
      if (m) setRefused(m);
      else toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog open={open} onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent>
        <form onSubmit={save} className="space-y-4">
          <DialogHeader>
            <DialogTitle>Invite an administrator</DialogTitle>
            <DialogDescription>They open the link, choose a password and sign in with this username. The link works once, for 24 hours.</DialogDescription>
          </DialogHeader>
          <div className="space-y-2">
            <Label htmlFor="admin-login">Username</Label>
            <UsernameField id="admin-login" value={login} slug={slug} onChange={setLogin} required />
          </div>
          <EmailField
            id="admin-email"
            value={email}
            onChange={(v) => {
              setEmail(v);
              setRefused(undefined);
            }}
            error={refused}
            hint="Kept as their contact. They sign in with the username."
          />
          <DialogFooter>
            <Button type="submit" disabled={!login.trim() || !email.trim() || busy}>
              {busy ? "Checking…" : "Create invite link"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function EditServers({ member, servers, onClose, onSaved }: { member: PortalMember | null; servers: ProjectSummary[]; onClose: () => void; onSaved: () => void }) {
  const [all, setAll] = useState(member?.projects === null);
  const [chosen, setChosen] = useState<string[]>(member?.projects ?? []);
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<string>();
  if (!member) return null;
  async function save() {
    setBusy(true);
    setRefused(undefined);
    try {
      await client.send("PATCH", `/members/${member!.id}`, { projects: projectsValue(all, chosen) });
      onSaved();
      onClose();
    } catch (e) {
      setRefused(emailProblem(e) ?? message(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog open onOpenChange={(o) => !o && !busy && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Servers for {member.login ?? member.email ?? member.subject}</DialogTitle>
        </DialogHeader>
        <ServerPicker
          servers={servers}
          all={all}
          chosen={chosen}
          onChange={(a, c) => {
            setAll(a);
            setChosen(c);
          }}
        />
        {refused && (
          <p role="alert" className="text-sm text-destructive">
            {refused}
          </p>
        )}
        <DialogFooter>
          <Button onClick={save} disabled={busy}>
            {busy ? "Checking…" : "Save"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function Members() {
  const me = useSession();
  const { data, error, reload } = useLoad<PortalMember[]>("/members");
  const projects = useLoad<ProjectSummary[]>("/projects");
  const servers = projects.data ?? [];
  const [inviting, setInviting] = useState(false);
  const [invitingAdmin, setInvitingAdmin] = useState(false);
  const [once, setOnce] = useState<Once | null>(null);
  async function resetLink(m: PortalMember, who: string) {
    try {
      const l = await client.send<OneTimeLink>("POST", `/members/${m.id}/reset-link`);
      setOnce(linkOnce("reset", who, l));
    } catch (e) {
      toast.error(message(e));
    }
  }
  const [editing, setEditing] = useState<PortalMember | null>(null);
  const [acting, setActing] = useState<string | null>(null);
  async function act(m: PortalMember, method: "PATCH" | "DELETE", body?: unknown) {
    setActing(m.id);
    try {
      await client.send(method, `/members/${m.id}`, body);
      reload();
    } catch (e) {
      toast.error(emailProblem(e) ?? message(e));
    } finally {
      setActing(null);
    }
  }
  return (
    <>
      <PageHeader title="Members" description="Who can sign in to this workspace, and which servers they can use." actions={
          <>
            <Button variant="outline" onClick={() => setInvitingAdmin(true)}>
              Invite admin
            </Button>
            <Button onClick={() => setInviting(true)}>Add member</Button>
          </>
        }
      />
      {data && data.filter((m) => m.role === "admin").length === 1 && (
        <Alert>
          <AlertDescription>You are the only admin. If you lose your password, contact support to get a reset link.</AlertDescription>
        </Alert>
      )}
      <Loaded data={data} error={error}>
        {(members) => (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Person</TableHead>
                <TableHead>Role</TableHead>
                <TableHead>Servers</TableHead>
                <TableHead className="text-right">Actions</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {members.map((m) => {
                const self = m.id === me.member_id;
                const who = m.login ?? m.email ?? m.subject ?? m.id;
                return (
                  <TableRow key={m.id}>
                    <TableCell>
                      {who}
                      {m.login && <span className="block text-xs text-muted-foreground">{m.contact_email ?? "No email"}</span>}
                      {self && <span className="text-muted-foreground"> (you)</span>}
                      {!m.signed_in && (
                        <Badge variant="outline" className="ml-2">
                          Hasn't signed in
                        </Badge>
                      )}
                    </TableCell>
                    <TableCell className="capitalize">{m.role}</TableCell>
                    <TableCell className="whitespace-normal">{m.projects === null ? "All" : m.projects.join(", ") || "None"}</TableCell>
                    <TableCell className="space-x-2 text-right">
                      <Button size="sm" variant="outline" onClick={() => setEditing(m)}>
                        Servers
                      </Button>
                      {!self && (
                        <>
                          <Button size="sm" variant="outline" disabled={acting === m.id} onClick={() => act(m, "PATCH", { role: m.role === "admin" ? "member" : "admin" })}>
                            {m.role === "admin" ? "Make member" : "Make admin"}
                          </Button>
                          {m.role === "admin" && m.login && (
                            <Button size="sm" variant="outline" onClick={() => resetLink(m, who)}>
                              Reset link
                            </Button>
                          )}
                          <ConfirmButton label="Remove" title={`Remove ${who}?`} warning={removalWarning("member", who, [])} onConfirm={() => act(m, "DELETE")} />
                        </>
                      )}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
      </Loaded>
      <Invite open={inviting} servers={servers} onClose={() => setInviting(false)} onSaved={reload} />
      <InviteAdmin open={invitingAdmin} onClose={() => setInvitingAdmin(false)} onIssued={(o) => { setOnce(o); reload(); }} />
      <ShownOnce once={once} onClose={() => setOnce(null)} />
      <EditServers key={editing?.id ?? "none"} member={editing} servers={servers} onClose={() => setEditing(null)} onSaved={reload} />
    </>
  );
}
