import { useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Textarea } from "@/components/ui/textarea";
import { Loaded, when } from "@/portal/pages/common";
import type { ConsoleClient } from "./client";
import { errText, useOp } from "./useOp";

interface Tenant {
  id: string;
  slug: string;
  name: string;
  status: "active" | "suspended" | "deleting";
  external_ref: string | null;
  policy: unknown;
  created_at: string;
}

export function Tenants({ client }: { client: ConsoleClient }) {
  const [after, setAfter] = useState<string | null>(null);
  const { data, error, reload } = useOp<{ items: Tenant[]; next: string | null }>(client, `/tenants?limit=50${after ? `&after=${encodeURIComponent(after)}` : ""}`);
  const [open, setOpen] = useState(false);
  const [slug, setSlug] = useState("");
  const [name, setName] = useState("");
  async function create(e: React.FormEvent) {
    e.preventDefault();
    try {
      await client.send("POST", "/tenants", { slug, name });
      setOpen(false);
      setSlug("");
      setName("");
      reload();
    } catch (err) {
      toast.error(errText(err));
    }
  }
  return (
    <>
      <PageHeader title="Tenants" description="Every customer workspace on this deployment." actions={<Button onClick={() => setOpen(true)}>New tenant</Button>} />
      <Loaded data={data} error={error}>
        {(d) => (
          <>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Tenant</TableHead>
                  <TableHead>Slug</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead>Created</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {d.items.map((t) => (
                  <TableRow key={t.id}>
                    <TableCell>
                      <a className="font-medium underline-offset-4 hover:underline" href={`#/tenants/${encodeURIComponent(t.slug)}`}>
                        {t.name}
                      </a>
                    </TableCell>
                    <TableCell className="font-mono">{t.slug}</TableCell>
                    <TableCell>
                      <Badge variant={t.status === "active" ? "secondary" : "destructive"}>{t.status}</Badge>
                    </TableCell>
                    <TableCell>{when(t.created_at)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
            <div className="flex gap-2">
              {after && (
                <Button variant="outline" size="sm" onClick={() => setAfter(null)}>
                  First page
                </Button>
              )}
              {d.next && (
                <Button variant="outline" size="sm" onClick={() => setAfter(d.next)}>
                  Next page
                </Button>
              )}
            </div>
          </>
        )}
      </Loaded>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <form onSubmit={create} className="space-y-4">
            <DialogHeader>
              <DialogTitle>New tenant</DialogTitle>
            </DialogHeader>
            <div className="space-y-2">
              <Label htmlFor="t-name">Name</Label>
              <Input id="t-name" value={name} onChange={(e) => setName(e.target.value)} required />
            </div>
            <div className="space-y-2">
              <Label htmlFor="t-slug">Slug (lower-case letters, digits, dashes; becomes the subdomain)</Label>
              <Input id="t-slug" value={slug} onChange={(e) => setSlug(e.target.value)} required />
            </div>
            <DialogFooter>
              <Button type="submit">Create</Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}

function PolicyEditor({ client, tenant, onSaved }: { client: ConsoleClient; tenant: Tenant; onSaved: () => void }) {
  const [text, setText] = useState(() => JSON.stringify(tenant.policy, null, 2));
  const [bad, setBad] = useState<string | null>(null);
  async function save() {
    let policy: unknown;
    try {
      policy = JSON.parse(text);
    } catch (e) {
      setBad(`Not valid JSON: ${errText(e)}`);
      return;
    }
    setBad(null);
    try {
      await client.send("PATCH", `/tenants/${encodeURIComponent(tenant.slug)}`, { policy });
      toast.success("Policy saved");
      onSaved();
    } catch (e) {
      setBad(errText(e));
    }
  }
  return (
    <Card>
      <CardHeader>
        <CardTitle>Policy</CardTitle>
        <CardDescription>Limits and allowances for this tenant, as JSON.</CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <Textarea className="min-h-56 font-mono text-xs" value={text} onChange={(e) => setText(e.target.value)} aria-label="Tenant policy JSON" />
        {bad && <p className="text-sm text-destructive">{bad}</p>}
        <Button onClick={save}>Save policy</Button>
      </CardContent>
    </Card>
  );
}

export function TenantPage({ client, slug }: { client: ConsoleClient; slug: string }) {
  const base = `/tenants/${encodeURIComponent(slug)}`;
  const t = useOp<Tenant>(client, base);
  const members = useOp<{ id: string; email: string | null; subject: string | null; role: string; signed_in: boolean }[]>(client, `${base}/members`);
  const grants = useOp<{ id: string; client_name: string; project: string | null; subject_email: string | null; last_used_at: string | null }[]>(client, `${base}/grants`);
  const projects = useOp<{ slug: string; name: string }[]>(client, `${base}/projects`);
  async function act(path: string, method: "POST" | "DELETE" = "POST") {
    try {
      await client.send(method, path);
      t.reload();
      grants.reload();
    } catch (e) {
      toast.error(errText(e));
    }
  }
  return (
    <Loaded data={t.data} error={t.error}>
      {(tenant) => (
        <>
          <PageHeader
            title={tenant.name}
            back={{ href: "#/tenants", label: "Tenants" }}
            description={`${tenant.slug} · ${tenant.status}`}
            actions={
              tenant.status === "active" ? (
                <Button variant="outline" onClick={() => act(`${base}/suspend`)}>
                  Suspend
                </Button>
              ) : tenant.status === "suspended" ? (
                <Button onClick={() => act(`${base}/resume`)}>Resume</Button>
              ) : null
            }
          />
          <section className="space-y-2">
            <h2 className="text-lg font-bold">Projects</h2>
            <Loaded data={projects.data} error={projects.error}>
              {(list) => <p className="text-sm">{list.map((p) => p.name).join(", ") || "None yet."}</p>}
            </Loaded>
          </section>
          <PolicyEditor key={JSON.stringify(tenant.policy)} client={client} tenant={tenant} onSaved={t.reload} />
          <section className="space-y-2">
            <h2 className="text-lg font-bold">Members</h2>
            <Loaded data={members.data} error={members.error}>
              {(list) => (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Person</TableHead>
                      <TableHead>Role</TableHead>
                      <TableHead>Signed in</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {list.map((m) => (
                      <TableRow key={m.id}>
                        <TableCell>{m.email ?? m.subject}</TableCell>
                        <TableCell>{m.role}</TableCell>
                        <TableCell>{m.signed_in ? "Yes" : "Not yet"}</TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </Loaded>
          </section>
          <section className="space-y-2">
            <h2 className="text-lg font-bold">Connected apps</h2>
            <Loaded data={grants.data} error={grants.error}>
              {(list) =>
                list.length === 0 ? (
                  <p className="text-sm text-muted-foreground">None.</p>
                ) : (
                  <Table>
                    <TableHeader>
                      <TableRow>
                        <TableHead>App</TableHead>
                        <TableHead>Project</TableHead>
                        <TableHead>Person</TableHead>
                        <TableHead className="text-right">Actions</TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {list.map((g) => (
                        <TableRow key={g.id}>
                          <TableCell>{g.client_name}</TableCell>
                          <TableCell>{g.project ?? "—"}</TableCell>
                          <TableCell>{g.subject_email ?? "—"}</TableCell>
                          <TableCell className="text-right">
                            <Button size="sm" variant="ghost" onClick={() => act(`${base}/grants/${g.id}`, "DELETE")}>
                              Revoke
                            </Button>
                          </TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                )
              }
            </Loaded>
          </section>
        </>
      )}
    </Loaded>
  );
}
