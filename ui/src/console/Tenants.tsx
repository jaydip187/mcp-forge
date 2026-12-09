import { useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { Loaded, when } from "@/portal/pages/common";
import type { ConsoleClient } from "./client";
import {
  projectBody,
  projectErrors,
  suggestSlug,
  type ProjectForm,
} from "./addProject";
import { embedBody, embedErrors, type EmbedForm } from "./embed";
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

interface ProjectRow {
  slug: string;
  name: string;
  tools: { name: string; description: string; enabled: boolean }[];
}

function AddProject({
  client,
  base,
  taken,
  onAdded,
}: {
  client: ConsoleClient;
  base: string;
  taken: string[];
  onAdded: (slug: string) => void;
}) {
  const blank: ProjectForm = {
    name: "",
    slug: "",
    source: "empty",
    bundle: "",
    template: "",
  };
  const [open, setOpen] = useState(false);
  const [f, setF] = useState<ProjectForm>(blank);
  const [slugEdited, setSlugEdited] = useState(false);
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState(false);
  const templates = useOp<{ slug: string; name: string }[]>(
    client,
    open ? "/templates" : null,
  );
  const errs = projectErrors(f, taken);
  const set = (p: Partial<ProjectForm>) => setF((x) => ({ ...x, ...p }));
  function close() {
    setOpen(false);
    setF(blank);
    setSlugEdited(false);
    setShown(false);
  }
  async function create(e: React.FormEvent) {
    e.preventDefault();
    setShown(true);
    if (Object.keys(errs).length > 0) return;
    setBusy(true);
    try {
      await client.send(
        "POST",
        `${base}/projects?dry_run=false`,
        projectBody(f),
      );
      onAdded(f.slug);
      close();
    } catch (err) {
      toast.error(errText(err));
    } finally {
      setBusy(false);
    }
  }
  const msg = (k: keyof typeof errs) =>
    shown && errs[k] ? (
      <p className="text-sm text-destructive">{errs[k]}</p>
    ) : null;
  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)}>
        Add project
      </Button>
      <Dialog open={open} onOpenChange={(o) => (o ? setOpen(true) : close())}>
        <DialogContent className="max-w-xl">
          <DialogHeader>
            <DialogTitle>Add project</DialogTitle>
          </DialogHeader>
          <form onSubmit={create} className="space-y-3">
            <div className="space-y-1">
              <Label htmlFor="proj-name">Name</Label>
              <Input
                id="proj-name"
                value={f.name}
                onChange={(e) =>
                  set({
                    name: e.target.value,
                    ...(slugEdited
                      ? {}
                      : { slug: suggestSlug(e.target.value) }),
                  })
                }
                aria-invalid={shown && !!errs.name}
              />
              {msg("name")}
            </div>
            <div className="space-y-1">
              <Label htmlFor="proj-slug">Address name</Label>
              <Input
                id="proj-slug"
                value={f.slug}
                onChange={(e) => (
                  setSlugEdited(true),
                  set({ slug: e.target.value })
                )}
                aria-invalid={shown && !!errs.slug}
              />
              {msg("slug") ?? (
                <p className="text-xs text-muted-foreground">
                  Part of the MCP address. Lower-case letters, digits and
                  dashes.
                </p>
              )}
            </div>
            <div className="space-y-1">
              <Label>Start with</Label>
              <Select
                value={f.source}
                onValueChange={(v) =>
                  set({ source: v as ProjectForm["source"] })
                }
              >
                <SelectTrigger aria-label="Start with">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="empty">An empty project</SelectItem>
                  <SelectItem value="bundle">A bundle I paste</SelectItem>
                  <SelectItem value="template">A template</SelectItem>
                </SelectContent>
              </Select>
            </div>
            {f.source === "bundle" && (
              <div className="space-y-1">
                <Label htmlFor="proj-bundle">Bundle</Label>
                <Textarea
                  id="proj-bundle"
                  rows={8}
                  className="font-mono text-xs"
                  value={f.bundle}
                  onChange={(e) => set({ bundle: e.target.value })}
                  placeholder={"version: 1\ntools: …"}
                />
                {msg("bundle")}
                <p className="text-xs text-muted-foreground">
                  The tenant's policy still applies; anything it doesn't allow
                  is refused.
                </p>
              </div>
            )}
            {f.source === "template" && (
              <div className="space-y-1">
                <Label>Template</Label>
                <Select
                  value={f.template}
                  onValueChange={(v) => set({ template: v })}
                >
                  <SelectTrigger aria-label="Template">
                    <SelectValue
                      placeholder={
                        templates.data?.length === 0
                          ? "No templates yet"
                          : "Pick a template"
                      }
                    />
                  </SelectTrigger>
                  <SelectContent>
                    {(templates.data ?? []).map((t) => (
                      <SelectItem key={t.slug} value={t.slug}>
                        {t.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                {msg("template")}
              </div>
            )}
            <DialogFooter>
              <Button type="submit" disabled={busy}>
                Add project
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}

function ProjectTools({
  client,
  base,
  list,
  onChanged,
}: {
  client: ConsoleClient;
  base: string;
  list: ProjectRow[];
  onChanged: () => void;
}) {
  const [picked, setPicked] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const project = list.find((p) => p.slug === picked) ?? list[0];
  const add = (
    <AddProject
      client={client}
      base={base}
      taken={list.map((p) => p.slug)}
      onAdded={(slug) => (setPicked(slug), onChanged())}
    />
  );
  if (!project)
    return (
      <div className="space-y-2">
        <p className="text-sm">None yet.</p>
        {add}
      </div>
    );
  const slug = project.slug;
  async function toggle(tool: string, enabled: boolean) {
    setBusy(tool);
    try {
      await client.send(
        "PATCH",
        `${base}/projects/${encodeURIComponent(slug)}/tools/${encodeURIComponent(tool)}`,
        { enabled },
      );
      onChanged();
    } catch (e) {
      toast.error(errText(e));
    } finally {
      setBusy(null);
    }
  }
  return (
    <div className="space-y-3">
      <div className="flex items-center gap-3">
        <Select value={project.slug} onValueChange={setPicked}>
          <SelectTrigger className="w-72" aria-label="Project">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {list.map((p) => (
              <SelectItem key={p.slug} value={p.slug}>
                {p.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {add}
      </div>
      {project.tools.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          This project has no tools yet.
        </p>
      ) : (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Tool</TableHead>
              <TableHead className="text-right">Allowed</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {project.tools.map((t) => (
              <TableRow key={t.name}>
                <TableCell>
                  <div className="font-mono text-sm">{t.name}</div>
                  {t.description && (
                    <p className="text-sm text-muted-foreground">
                      {t.description}
                    </p>
                  )}
                </TableCell>
                <TableCell className="text-right">
                  <Switch
                    checked={t.enabled}
                    disabled={busy === t.name}
                    onCheckedChange={(v) => toggle(t.name, v)}
                    aria-label={`${t.enabled ? "Block" : "Allow"} ${t.name}`}
                  />
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
    </div>
  );
}

export function Tenants({ client }: { client: ConsoleClient }) {
  const [after, setAfter] = useState<string | null>(null);
  const { data, error, reload } = useOp<{
    items: Tenant[];
    next: string | null;
  }>(
    client,
    `/tenants?limit=50${after ? `&after=${encodeURIComponent(after)}` : ""}`,
  );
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
      <PageHeader
        title="Tenants"
        description="Every customer workspace on this deployment."
        actions={<Button onClick={() => setOpen(true)}>New tenant</Button>}
      />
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
                      <a
                        className="font-medium underline-offset-4 hover:underline"
                        href={`#/tenants/${encodeURIComponent(t.slug)}`}
                      >
                        {t.name}
                      </a>
                    </TableCell>
                    <TableCell className="font-mono">{t.slug}</TableCell>
                    <TableCell>
                      <Badge
                        variant={
                          t.status === "active" ? "secondary" : "destructive"
                        }
                      >
                        {t.status}
                      </Badge>
                    </TableCell>
                    <TableCell>{when(t.created_at)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
            <div className="flex gap-2">
              {after && (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => setAfter(null)}
                >
                  First page
                </Button>
              )}
              {d.next && (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => setAfter(d.next)}
                >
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
              <Input
                id="t-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                required
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor="t-slug">
                Slug (lower-case letters, digits, dashes; becomes the subdomain)
              </Label>
              <Input
                id="t-slug"
                value={slug}
                onChange={(e) => setSlug(e.target.value)}
                required
              />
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

function PolicyEditor({
  client,
  tenant,
  onSaved,
}: {
  client: ConsoleClient;
  tenant: Tenant;
  onSaved: () => void;
}) {
  const [text, setText] = useState(() =>
    JSON.stringify(tenant.policy, null, 2),
  );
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
      await client.send(
        "PATCH",
        `/tenants/${encodeURIComponent(tenant.slug)}`,
        { policy },
      );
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
        <CardDescription>
          Limits and allowances for this tenant, as JSON.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        <Textarea
          className="min-h-56 font-mono text-xs"
          value={text}
          onChange={(e) => setText(e.target.value)}
          aria-label="Tenant policy JSON"
        />
        {bad && <p className="text-sm text-destructive">{bad}</p>}
        <Button onClick={save}>Save policy</Button>
      </CardContent>
    </Card>
  );
}

function EmbedLink({
  client,
  base,
  slug,
}: {
  client: ConsoleClient;
  base: string;
  slug: string;
}) {
  const blank: EmbedForm = {
    subject: "",
    email: "",
    name: "",
    role: "member",
    ttl: 120,
    returnTo: "",
  };
  const [open, setOpen] = useState(false);
  const [f, setF] = useState<EmbedForm>(blank);
  const [shown, setShown] = useState(false);
  const [made, setMade] = useState<{ url: string; expires_at: string } | null>(
    null,
  );
  const [busy, setBusy] = useState(false);
  const errs = embedErrors(f);
  const bad = Object.keys(errs).length > 0;
  const set = (p: Partial<EmbedForm>) => setF((x) => ({ ...x, ...p }));
  async function make(e: React.FormEvent) {
    e.preventDefault();
    setShown(true);
    if (bad) return;
    setBusy(true);
    try {
      setMade(
        await client.send<{ url: string; expires_at: string }>(
          "POST",
          `${base}/embed-sessions`,
          embedBody(f),
        ),
      );
    } catch (err) {
      toast.error(errText(err));
    } finally {
      setBusy(false);
    }
  }
  function close() {
    setOpen(false);
    setF(blank);
    setMade(null);
    setShown(false);
  }
  const curl = [
    `curl -X POST "${window.location.origin}/operator/v1${base}/embed-sessions"`,
    `  -H "Authorization: Bearer $OPERATOR_TOKEN" -H "Content-Type: application/json"`,
    `  -d '${JSON.stringify(embedBody(f.subject.trim() ? f : { ...f, subject: "user-123" }))}'`,
  ].join(" \\\n");
  const field = (
    id: keyof EmbedForm,
    label: string,
    hint?: string,
    props: React.ComponentProps<typeof Input> = {},
  ) => (
    <div className="space-y-1">
      <Label htmlFor={`embed-${id}`}>{label}</Label>
      <Input
        id={`embed-${id}`}
        value={String(f[id])}
        onChange={(e) => set({ [id]: e.target.value } as Partial<EmbedForm>)}
        aria-invalid={shown && !!errs[id as keyof typeof errs]}
        {...props}
      />
      {shown && errs[id as keyof typeof errs] ? (
        <p className="text-sm text-destructive">
          {errs[id as keyof typeof errs]}
        </p>
      ) : hint ? (
        <p className="text-xs text-muted-foreground">{hint}</p>
      ) : null}
    </div>
  );
  return (
    <section className="space-y-2">
      <h2 className="text-lg font-bold">Embed link</h2>
      <p className="text-sm text-muted-foreground">
        A one-time link that signs a person in to {slug}'s portal, for your own
        app to open or put in a frame.
      </p>
      <Button variant="outline" onClick={() => setOpen(true)}>
        Create embed link
      </Button>
      <Dialog open={open} onOpenChange={(o) => (o ? setOpen(true) : close())}>
        <DialogContent className="max-w-xl">
          <DialogHeader>
            <DialogTitle>Embed link</DialogTitle>
          </DialogHeader>
          {made ? (
            <div className="space-y-3">
              <Label htmlFor="embed-url">
                Link (works once, expires{" "}
                {new Date(made.expires_at).toLocaleTimeString()})
              </Label>
              <Input
                id="embed-url"
                readOnly
                value={made.url}
                onFocus={(e) => e.currentTarget.select()}
              />
              <Button
                onClick={() =>
                  navigator.clipboard
                    .writeText(made.url)
                    .then(() => toast.success("Copied"))
                }
              >
                Copy link
              </Button>
            </div>
          ) : (
            <form onSubmit={make} className="space-y-3">
              {field(
                "subject",
                "Person id",
                "Your platform's id for this person. The same id is always the same person.",
              )}
              {field("email", "Email (optional)", undefined, {
                type: "text",
                inputMode: "email",
              })}
              {field("name", "Name (optional)")}
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-1">
                  <Label>Role</Label>
                  <Select
                    value={f.role}
                    onValueChange={(v) => set({ role: v as EmbedForm["role"] })}
                  >
                    <SelectTrigger aria-label="Role">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="member">Member</SelectItem>
                      <SelectItem value="admin">Admin</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                <div className="space-y-1">
                  <Label>Link lasts</Label>
                  <Select
                    value={String(f.ttl)}
                    onValueChange={(v) => set({ ttl: Number(v) })}
                  >
                    <SelectTrigger aria-label="Link lasts">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="60">1 minute</SelectItem>
                      <SelectItem value="120">2 minutes</SelectItem>
                      <SelectItem value="300">5 minutes</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
              </div>
              {field(
                "returnTo",
                "Open this page (optional)",
                "A path such as /servers.",
              )}
              <details className="text-sm">
                <summary className="cursor-pointer">
                  Do this from your own platform
                </summary>
                <pre className="mt-2 overflow-x-auto rounded bg-muted p-2 text-xs">
                  {curl}
                </pre>
              </details>
              <DialogFooter>
                <Button type="submit" disabled={busy}>
                  Create link
                </Button>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>
    </section>
  );
}

export function TenantPage({
  client,
  slug,
}: {
  client: ConsoleClient;
  slug: string;
}) {
  const base = `/tenants/${encodeURIComponent(slug)}`;
  const t = useOp<Tenant>(client, base);
  const members = useOp<
    {
      id: string;
      email: string | null;
      subject: string | null;
      role: string;
      signed_in: boolean;
    }[]
  >(client, `${base}/members`);
  const grants = useOp<
    {
      id: string;
      client_name: string;
      project: string | null;
      subject_email: string | null;
      last_used_at: string | null;
    }[]
  >(client, `${base}/grants`);
  const projects = useOp<ProjectRow[]>(client, `${base}/projects`);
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
                <Button
                  variant="outline"
                  onClick={() => act(`${base}/suspend`)}
                >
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
              {(list) => (
                <ProjectTools
                  client={client}
                  base={base}
                  list={list}
                  onChanged={projects.reload}
                />
              )}
            </Loaded>
          </section>
          {tenant.status === "active" && (
            <EmbedLink client={client} base={base} slug={tenant.slug} />
          )}
          <PolicyEditor
            key={JSON.stringify(tenant.policy)}
            client={client}
            tenant={tenant}
            onSaved={t.reload}
          />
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
                            <Button
                              size="sm"
                              variant="ghost"
                              onClick={() =>
                                act(`${base}/grants/${g.id}`, "DELETE")
                              }
                            >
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
