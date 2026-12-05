import { useState } from "react";
import { LockIcon } from "lucide-react";
import { toast } from "sonner";

import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { client, message, useLoad } from "../context";
import type { SecretList } from "../types";
import { Loaded, when } from "./common";
import { ConfirmButton, removalWarning } from "../confirm";
import { canRestore } from "../secrets";

/** Set or replace one secret. The value is write-only: it is never shown back. */
function SetSecret({ name, onClose, onSaved }: { name: string | null; onClose: () => void; onSaved: () => void }) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (!name) return;
    setBusy(true);
    try {
      await client.send("PUT", `/secrets/${encodeURIComponent(name)}`, { value });
      toast.success(`${name} saved`);
      setValue("");
      onSaved();
      onClose();
    } catch (err) {
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog open={name !== null} onOpenChange={(o) => !o && (setValue(""), onClose())}>
      <DialogContent>
        <form onSubmit={save} className="space-y-4">
          <DialogHeader>
            <DialogTitle>Set {name}</DialogTitle>
            <DialogDescription>It's encrypted when saved. Nobody can read it back, including you.</DialogDescription>
          </DialogHeader>
          <div className="space-y-2">
            <Label htmlFor="secret-value">Value</Label>
            <Input id="secret-value" type="password" autoComplete="off" value={value} onChange={(e) => setValue(e.target.value)} required />
          </div>
          <DialogFooter>
            <Button type="submit" disabled={busy || !value}>
              Save
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function Secrets() {
  const { data, error, reload } = useLoad<SecretList>("/secrets");
  const [editing, setEditing] = useState<string | null>(null);
  async function restore(name: string) {
    try {
      const r = await client.send<{ version: number }>("POST", `/secrets/${encodeURIComponent(name)}/restore`);
      toast.success(`${name} restored (now v${r.version})`);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  async function remove(name: string) {
    try {
      await client.send("DELETE", `/secrets/${encodeURIComponent(name)}`);
      toast.success(`${name} removed`);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  return (
    <>
      <PageHeader title="Secrets" description="API keys and passwords your MCP servers use to reach your systems. Values are write-only." />
      <Loaded data={data} error={error}>
        {(d) =>
          d.secrets.length === 0 && d.missing.length === 0 ? (
            <EmptyState icon={LockIcon} title="No secrets needed" description="None of your servers need a secret yet." />
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Used by</TableHead>
                  <TableHead>Set</TableHead>
                  <TableHead className="text-right">Actions</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.missing.map((m) => (
                  <TableRow key={`missing-${m.name}`}>
                    <TableCell className="font-mono">{m.name}</TableCell>
                    <TableCell>{m.projects.join(", ")}</TableCell>
                    <TableCell>
                      <Badge variant="outline" className="border-warning/50 text-warning">
                        Not set
                      </Badge>
                    </TableCell>
                    <TableCell className="text-right">
                      <Button size="sm" onClick={() => setEditing(m.name)}>
                        Set
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
                {d.secrets.map((x) => (
                  <TableRow key={x.name}>
                    <TableCell className="font-mono">{x.name}</TableCell>
                    <TableCell>{x.used_by.join(", ") || "—"}</TableCell>
                    <TableCell>
                      {when(x.set_at)} (v{x.version})
                    </TableCell>
                    <TableCell className="space-x-2 text-right">
                      <Button size="sm" variant="outline" onClick={() => setEditing(x.name)}>
                        Replace
                      </Button>
                      {canRestore(x.restorable_until) && (
                        <ConfirmButton
                          label="Restore previous"
                          title={`Restore the previous value of ${x.name}?`}
                          warning={`The value set before v${x.version} becomes active again for ${x.used_by.join(", ") || "every server"}. The current value is kept as the previous one, so you can switch back.`}
                          onConfirm={() => restore(x.name)}
                        />
                      )}
                      <ConfirmButton
                        label="Remove"
                        title={`Remove ${x.name}?`}
                        warning={removalWarning("secret", x.name, x.used_by)}
                        onConfirm={() => remove(x.name)}
                      />
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )
        }
      </Loaded>
      <SetSecret name={editing} onClose={() => setEditing(null)} onSaved={reload} />
    </>
  );
}
