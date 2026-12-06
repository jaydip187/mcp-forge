import { useState } from "react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { ConfirmButton } from "../confirm";
import { client, message } from "../context";
import { href } from "../routes";

/** Create an empty MCP server the admin can import tools into. */
export function NewServer({ onCreated }: { onCreated: () => void }) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [busy, setBusy] = useState(false);
  async function create(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const p = await client.send<{ slug: string }>("POST", "/projects", { name, slug });
      toast.success(`${name} created`);
      setOpen(false);
      onCreated();
      window.location.hash = href({ page: "server", slug: p.slug });
    } catch (err) {
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <>
      <Button onClick={() => setOpen(true)}>New server</Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <form onSubmit={create} className="space-y-4">
            <DialogHeader>
              <DialogTitle>New MCP server</DialogTitle>
              <DialogDescription>Start empty, then import a bundle of tools into it.</DialogDescription>
            </DialogHeader>
            <div className="space-y-2">
              <Label htmlFor="server-name">Name</Label>
              <Input id="server-name" value={name} onChange={(e) => setName(e.target.value)} required />
            </div>
            <div className="space-y-2">
              <Label htmlFor="server-slug">Address name</Label>
              <Input id="server-slug" placeholder="crm" value={slug} onChange={(e) => setSlug(e.target.value)} required className="font-mono" />
            </div>
            <DialogFooter>
              <Button type="submit" disabled={busy || !name || !slug}>
                Create
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}

interface ImportResult {
  report: unknown;
  dry_run: boolean;
}

/** Paste a bundle (YAML or JSON), check it, then import it. */
export function ImportBundle({ slug, onImported }: { slug: string; onImported: () => void }) {
  const [open, setOpen] = useState(false);
  const [bundle, setBundle] = useState("");
  const [checked, setChecked] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  async function send(dryRun: boolean) {
    setBusy(true);
    try {
      const r = await client.send<ImportResult>("POST", `/projects/${encodeURIComponent(slug)}/import?dry_run=${dryRun}`, { bundle });
      if (dryRun) {
        setChecked(JSON.stringify(r.report, null, 2));
      } else {
        toast.success("Bundle imported");
        setOpen(false);
        setBundle("");
        setChecked(null);
        onImported();
      }
    } catch (err) {
      setChecked(null);
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)}>
        Import bundle
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Import a bundle</DialogTitle>
            <DialogDescription>Your provider's rules apply: only allowed hosts and features. Check first to see what changes.</DialogDescription>
          </DialogHeader>
          <Textarea
            aria-label="Bundle"
            rows={12}
            className="max-h-[45vh] font-mono text-xs"
            placeholder="version: 1&#10;tools: …"
            value={bundle}
            onChange={(e) => {
              setBundle(e.target.value);
              setChecked(null);
            }}
          />
          {checked && <pre className="max-h-48 overflow-auto rounded-md bg-muted p-3 text-xs">{checked}</pre>}
          <DialogFooter>
            <Button variant="outline" disabled={busy || !bundle.trim()} onClick={() => send(true)}>
              Check
            </Button>
            <Button disabled={busy || !checked} onClick={() => send(false)}>
              Import
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

export function DeleteServer({ slug, name }: { slug: string; name: string }) {
  async function remove() {
    try {
      await client.send("DELETE", `/projects/${encodeURIComponent(slug)}`);
      toast.success(`${name} deleted`);
      window.location.hash = href({ page: "servers" });
    } catch (err) {
      toast.error(message(err));
    }
  }
  return (
    <ConfirmButton
      label="Delete"
      title={`Delete ${name}?`}
      warning="Its tools, keys and connected apps stop working. This can't be undone."
      onConfirm={remove}
    />
  );
}
