import { useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { UsernameField } from "@/components/UsernameField";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfirmButton, projectsValue } from "../confirm";
import { client, message, useLoad, useSession } from "../context";
import { href } from "../routes";
import type { PortalUser, ProjectSummary } from "../types";
import { Loaded } from "./common";
import { ServerPicker } from "./Members";

/** Add a user, or edit one's display name and servers. */
function UserForm({
  user,
  open,
  servers,
  onClose,
  onSaved,
}: {
  user: PortalUser | null;
  open: boolean;
  servers: ProjectSummary[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const { slug } = useSession().tenant;
  const [login, setLogin] = useState("");
  const [name, setName] = useState(user?.display_name ?? "");
  const [all, setAll] = useState(user ? user.projects === null : true);
  const [chosen, setChosen] = useState<string[]>(user?.projects ?? []);
  const [busy, setBusy] = useState(false);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const projects = projectsValue(all, chosen);
      if (user) {
        await client.send("PATCH", `/users/${user.id}`, { display_name: name, projects });
        toast.success(`${user.login} saved`);
      } else {
        const made = await client.send<PortalUser>("POST", "/users", { login: login.trim(), display_name: name, projects });
        toast.success(`${made.login} added; give them a key on Access keys`);
      }
      onSaved();
      onClose();
    } catch (err) {
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form onSubmit={save} className="space-y-4">
          <DialogHeader>
            <DialogTitle>{user ? `Edit ${user.login}` : "Add a user"}</DialogTitle>
            <DialogDescription>Users never sign in. They call your MCP servers with access keys you give them.</DialogDescription>
          </DialogHeader>
          {!user && (
            <div className="space-y-2">
              <Label htmlFor="user-login">Username</Label>
              <UsernameField id="user-login" value={login} slug={slug} onChange={setLogin} required />
              <p className="text-xs text-muted-foreground">Can't be changed later. Upstreams see it as the login claim.</p>
            </div>
          )}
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
          <DialogFooter>
            <Button type="submit" disabled={busy || (!user && !login.trim())}>
              {user ? "Save" : "Add"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/** Key holders: people or programs that use the servers with keys and never sign in. */
export function Users() {
  const { data, error, reload } = useLoad<PortalUser[]>("/users");
  const projects = useLoad<ProjectSummary[]>("/projects");
  const servers = projects.data ?? [];
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<PortalUser | null>(null);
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
        description="People and programs that call your servers with access keys. They never sign in to this portal."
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
                  <TableHead>Login</TableHead>
                  <TableHead>Display name</TableHead>
                  <TableHead>Servers</TableHead>
                  <TableHead className="text-right">Actions</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {users.map((u) => (
                  <TableRow key={u.id}>
                    <TableCell className="font-medium">{u.login}</TableCell>
                    <TableCell>{u.display_name || <span className="text-muted-foreground">—</span>}</TableCell>
                    <TableCell className="whitespace-normal">{u.projects === null ? "All" : u.projects.join(", ") || "None"}</TableCell>
                    <TableCell className="space-x-2 text-right">
                      <Button size="sm" variant="outline" onClick={() => setEditing(u)}>
                        Edit
                      </Button>
                      <ConfirmButton
                        label="Remove"
                        title={`Remove ${u.login}?`}
                        warning={`All of ${u.login}'s access keys are revoked with them, and programs using those keys lose access at once.`}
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
      <UserForm key={adding ? "adding" : "add-closed"} user={null} open={adding} servers={servers} onClose={() => setAdding(false)} onSaved={reload} />
      {editing && <UserForm key={editing.id} user={editing} open servers={servers} onClose={() => setEditing(null)} onSaved={reload} />}
    </>
  );
}
