import { useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { client, message, useLoad, useSession } from "../context";
import type { PortalMember } from "../types";
import { Loaded } from "./common";

function Invite({ open, onClose, onSaved }: { open: boolean; onClose: () => void; onSaved: () => void }) {
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<"member" | "admin">("member");
  async function save(e: React.FormEvent) {
    e.preventDefault();
    try {
      await client.send("POST", "/members", { email, role });
      toast.success(`${email} can now sign in`);
      setEmail("");
      onSaved();
      onClose();
    } catch (err) {
      toast.error(message(err));
    }
  }
  return (
    <Dialog open={open} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <form onSubmit={save} className="space-y-4">
          <DialogHeader>
            <DialogTitle>Add a member</DialogTitle>
            <DialogDescription>They sign in with this email address through your sign-in provider.</DialogDescription>
          </DialogHeader>
          <div className="space-y-2">
            <Label htmlFor="member-email">Email</Label>
            <Input id="member-email" type="email" value={email} onChange={(e) => setEmail(e.target.value)} required />
          </div>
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
          <DialogFooter>
            <Button type="submit" disabled={!email}>
              Add
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function Members() {
  const me = useSession();
  const { data, error, reload } = useLoad<PortalMember[]>("/members");
  const [inviting, setInviting] = useState(false);
  async function act(m: PortalMember, method: "PATCH" | "DELETE", body?: unknown) {
    try {
      await client.send(method, `/members/${m.id}`, body);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  return (
    <>
      <PageHeader title="Members" description="Who can sign in to this workspace." actions={<Button onClick={() => setInviting(true)}>Add member</Button>} />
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
                const self = m.email !== null && m.email === me.person.email;
                return (
                  <TableRow key={m.id}>
                    <TableCell>
                      {m.email ?? m.subject ?? m.id}
                      {self && <span className="text-muted-foreground"> (you)</span>}
                      {!m.signed_in && (
                        <Badge variant="outline" className="ml-2">
                          Hasn't signed in
                        </Badge>
                      )}
                    </TableCell>
                    <TableCell className="capitalize">{m.role}</TableCell>
                    <TableCell>{m.projects === null ? "All" : m.projects.join(", ") || "None"}</TableCell>
                    <TableCell className="space-x-2 text-right">
                      {!self && (
                        <>
                          <Button size="sm" variant="outline" onClick={() => act(m, "PATCH", { role: m.role === "admin" ? "member" : "admin" })}>
                            {m.role === "admin" ? "Make member" : "Make admin"}
                          </Button>
                          <Button size="sm" variant="ghost" onClick={() => act(m, "DELETE")}>
                            Remove
                          </Button>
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
      <Invite open={inviting} onClose={() => setInviting(false)} onSaved={reload} />
    </>
  );
}
