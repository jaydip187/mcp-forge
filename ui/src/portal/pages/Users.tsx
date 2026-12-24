import { useState } from "react";
import { toast } from "sonner";

import { EmailField } from "@/components/EmailField";
import { PageHeader } from "@/components/PageHeader";
import { ShownOnce, type Once } from "@/components/ShownOnce";
import { UsernameField } from "@/components/UsernameField";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfirmButton, projectsValue } from "../confirm";
import { client, emailProblem, message, useLoad, useSession } from "../context";
import { href } from "../routes";
import { linkAction, signInLabel } from "../signIn";
import type { OneTimeLink, PortalUser, ProjectSummary } from "../types";
import { Loaded } from "./common";
import { LINK_NOTE, ServerPicker } from "./Members";

/** Makes a link for `u` to set or reset their password, to show once. */
async function makeLink(u: PortalUser): Promise<Once> {
  const l = await client.send<OneTimeLink & { login: string; kind: "invite" | "reset" }>("POST", `/users/${u.id}/sign-in-link`);
  const what = l.kind === "reset" ? "Reset link" : "Set-password link";
  return { title: `${what} for ${l.login}`, label: what, value: l.url, expires_at: l.expires_at, note: LINK_NOTE };
}

/** Add a user, or edit one's display name and servers. */
function UserForm({
  user,
  open,
  servers,
  onClose,
  onSaved,
  onIssued,
}: {
  user: PortalUser | null;
  open: boolean;
  servers: ProjectSummary[];
  onClose: () => void;
  onSaved: () => void;
  onIssued: (o: Once) => void;
}) {
  const { slug } = useSession().tenant;
  const [login, setLogin] = useState("");
  const [email, setEmail] = useState(user?.email ?? "");
  const [refused, setRefused] = useState<string>();
  const [name, setName] = useState(user?.display_name ?? "");
  const [all, setAll] = useState(user ? user.projects === null : true);
  const [chosen, setChosen] = useState<string[]>(user?.projects ?? []);
  const [signsIn, setSignsIn] = useState(false);
  const [busy, setBusy] = useState(false);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setRefused(undefined);
    try {
      const projects = projectsValue(all, chosen);
      if (user) {
        await client.send("PATCH", `/users/${user.id}`, {
          display_name: name,
          projects,
          // Left out when there never was one, so an older user can still be edited.
          ...(email.trim() || user.email ? { email: email.trim() } : {}),
        });
        toast.success(`${user.login} saved`);
      } else {
        const made = await client.send<PortalUser>("POST", "/users", { login: login.trim(), email: email.trim(), display_name: name, projects });
        if (signsIn) {
          // The user exists by now: a failed link leaves them in the list, to try again there.
          await makeLink(made).then(onIssued, (err) => toast.error(`${made.login} was added, but not the link: ${message(err)}`));
        } else toast.success(`${made.login} added; give them a key on Access keys`);
      }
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
            <DialogTitle>{user ? `Edit ${user.login}` : "Add a user"}</DialogTitle>
            <DialogDescription>{user ? "Their email, name, and the servers they can use." : "They use your MCP servers with access keys you give them, by signing in, or both."}</DialogDescription>
          </DialogHeader>
          {!user && (
            <div className="space-y-2">
              <Label htmlFor="user-login">Username</Label>
              <UsernameField id="user-login" value={login} slug={slug} onChange={setLogin} required />
              <p className="text-xs text-muted-foreground">Can't be changed later. Upstreams see it as the login claim.</p>
            </div>
          )}
          <EmailField
            id="user-email"
            value={email}
            onChange={(v) => {
              setEmail(v);
              setRefused(undefined);
            }}
            error={refused}
            required={!user || !!user.email}
            hint="For a program, use its owner's."
          />
          <div className="space-y-2">
            <Label htmlFor="user-name">Display name</Label>
            <Input id="user-name" value={name} onChange={(e) => setName(e.target.value)} />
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
          {!user && (
            <div className="space-y-1">
              <label className="flex items-center gap-2 text-sm font-medium">
                <Checkbox checked={signsIn} onCheckedChange={(v) => setSignsIn(v === true)} />
                Let them sign in
              </label>
              <p className="ml-6 text-xs text-muted-foreground">You get a link for them to set a password. You can also do this later.</p>
            </div>
          )}
          <DialogFooter>
            <Button type="submit" disabled={busy || (!user && (!login.trim() || !email.trim()))}>
              {busy ? "Checking…" : user ? "Save" : "Add"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/** People and programs that use the servers with keys, by signing in, or both. */
export function Users() {
  const { data, error, reload } = useLoad<PortalUser[]>("/users");
  const projects = useLoad<ProjectSummary[]>("/projects");
  const servers = projects.data ?? [];
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<PortalUser | null>(null);
  const [once, setOnce] = useState<Once | null>(null);
  const [linking, setLinking] = useState<string | null>(null);
  async function sendLink(u: PortalUser) {
    setLinking(u.id);
    try {
      setOnce(await makeLink(u));
      reload();
    } catch (e) {
      toast.error(message(e));
    } finally {
      setLinking(null);
    }
  }
  async function turnOff(u: PortalUser) {
    try {
      await client.send("DELETE", `/users/${u.id}/sign-in`);
      toast.success(`${u.login} can't sign in any more`);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  async function remove(u: PortalUser) {
    try {
      await client.send("DELETE", `/users/${u.id}`);
      toast.success(`${u.login} removed`);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  return (
    <>
      <PageHeader
        title="Users"
        description="People and programs that use your servers, with access keys, by signing in, or both."
        actions={<Button onClick={() => setAdding(true)}>Add user</Button>}
      />
      <Loaded data={data} error={error}>
        {(users) =>
          users.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              No users yet. Add one, then create a key for them on <a className="underline" href={href({ page: "keys" })}>Access keys</a>.
            </p>
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Username</TableHead>
                  <TableHead>Email</TableHead>
                  <TableHead>Display name</TableHead>
                  <TableHead>Servers</TableHead>
                  <TableHead>Sign-in</TableHead>
                  <TableHead className="text-right">Actions</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {users.map((u) => (
                  <TableRow key={u.id}>
                    <TableCell className="font-medium">{u.login}</TableCell>
                    <TableCell>{u.email ?? <span className="text-muted-foreground">No email</span>}</TableCell>
                    <TableCell>{u.display_name || <span className="text-muted-foreground">—</span>}</TableCell>
                    <TableCell className="whitespace-normal">{u.projects === null ? "All" : u.projects.join(", ") || "None"}</TableCell>
                    <TableCell>
                      <Badge variant={u.sign_in === "active" ? "secondary" : "outline"}>{signInLabel(u.sign_in)}</Badge>
                    </TableCell>
                    <TableCell className="space-x-2 text-right">
                      <Button size="sm" variant="outline" disabled={linking === u.id} onClick={() => sendLink(u)}>
                        {linkAction(u.sign_in)}
                      </Button>
                      {u.sign_in !== "none" && (
                        <ConfirmButton
                          label="Turn off sign-in"
                          title={`Turn off sign-in for ${u.login}?`}
                          warning="They're signed out, and apps and accounts they connected are disconnected. Their access keys keep working."
                          onConfirm={() => turnOff(u)}
                        />
                      )}
                      <Button size="sm" variant="outline" onClick={() => setEditing(u)}>
                        Edit
                      </Button>
                      <ConfirmButton
                        label="Remove"
                        title={`Remove ${u.login}?`}
                        warning={`${u.sign_in === "none" ? "" : "They can't sign in any more. "}All of ${u.login}'s access keys are revoked with them, and programs using those keys lose access at once.`}
                        onConfirm={() => remove(u)}
                      />
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )
        }
      </Loaded>
      <UserForm key={adding ? "adding" : "add-closed"} user={null} open={adding} servers={servers} onClose={() => setAdding(false)} onSaved={reload} onIssued={setOnce} />
      <ShownOnce once={once} onClose={() => setOnce(null)} />
      {editing && <UserForm key={editing.id} user={editing} open servers={servers} onClose={() => setEditing(null)} onSaved={reload} onIssued={setOnce} />}
    </>
  );
}
