import { useState } from "react";
import { toast } from "sonner";

import { CopyBlock } from "@/components/CopyBlock";
import { PageHeader } from "@/components/PageHeader";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { client, message, useLoad } from "../context";
import type { AccessKey, ProjectSummary } from "../types";
import { Loaded, when } from "./common";
import { ConfirmButton, removalWarning } from "../confirm";

/** Access keys are for programs that can't sign in. The key is shown once, at creation. */
export function Keys() {
  const projects = useLoad<ProjectSummary[]>("/projects");
  const [project, setProject] = useState<string | null>(null);
  const slug = project ?? projects.data?.[0]?.slug ?? null;
  const keys = useLoad<AccessKey[]>(slug ? `/projects/${encodeURIComponent(slug)}/keys` : null);
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [issued, setIssued] = useState<string | null>(null);

  async function create(e: React.FormEvent) {
    e.preventDefault();
    if (!slug) return;
    try {
      const k = await client.send<{ key: string }>("POST", `/projects/${encodeURIComponent(slug)}/keys`, { name });
      setIssued(k.key);
      setName("");
      keys.reload();
    } catch (err) {
      toast.error(message(err));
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

  return (
    <>
      <PageHeader
        title="Access keys"
        description="For scripts and services that call an MCP server without signing in. People should connect their apps instead."
        actions={
          <Button onClick={() => setCreating(true)} disabled={!slug}>
            New key
          </Button>
        }
      />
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
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}
      </Loaded>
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
                    <TableHead>Starts with</TableHead>
                    <TableHead>Last used</TableHead>
                    <TableHead className="text-right">Actions</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {list.map((k) => (
                    <TableRow key={k.id}>
                      <TableCell>{k.name}</TableCell>
                      <TableCell className="font-mono">{k.prefix}…</TableCell>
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
      <Dialog open={creating} onOpenChange={(o) => !o && close()}>
        <DialogContent>
          {issued ? (
            <div className="space-y-4">
              <DialogHeader>
                <DialogTitle>Copy the key now</DialogTitle>
                <DialogDescription>It won't be shown again. Send it as a Bearer token.</DialogDescription>
              </DialogHeader>
              <CopyBlock code={issued} label="Copy access key" />
              <DialogFooter>
                <Button onClick={close}>Done</Button>
              </DialogFooter>
            </div>
          ) : (
            <form onSubmit={create} className="space-y-4">
              <DialogHeader>
                <DialogTitle>New access key</DialogTitle>
                <DialogDescription>A name helps you tell keys apart later.</DialogDescription>
              </DialogHeader>
              <div className="space-y-2">
                <Label htmlFor="key-name">Name</Label>
                <Input id="key-name" value={name} onChange={(e) => setName(e.target.value)} required />
              </div>
              <DialogFooter>
                <Button type="submit" disabled={!name}>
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
