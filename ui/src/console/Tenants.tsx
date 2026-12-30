import { useEffect, useState } from "react";
import { TriangleAlert } from "lucide-react";
import { toast } from "sonner";

import { projectLabel, usePick } from "@/lib/projectPick";
import { consoleHref } from "@/lib/nav";
import { useMissingPage, useRememberPage } from "@/lib/missingPage";
import { NotFoundPage } from "@/components/NotFoundPage";
import { EmailField } from "@/components/EmailField";
import { PageHeader } from "@/components/PageHeader";
import { ErrorBanner } from "@/components/ErrorBanner";
import { ShownOnce, type Once } from "@/components/ShownOnce";
import { emailError } from "@/lib/email";
import { usePermissions } from "@/lib/permissions";
import { UsernameField } from "@/components/UsernameField";
import { slugWarning } from "@/lib/username";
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
  DialogDescription,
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
import type { Assignment, LinkIssue, LinkStatus, SharedChoice } from "@/types";
import type { ConsoleClient } from "./client";
import {
  assignmentBody,
  choiceProblem,
  asksOwners,
  dryRunBody,
  ownersAfter,
  projectBody,
  projectErrors,
  suggestSlug,
  type ProjectForm,
} from "./addProject";
import { ProjectSecrets } from "./ProjectSecrets";
import { SecretOwnerPicker, useSecretNames } from "./SecretOwnerPicker";
import {
  addedMessage,
  noOwners,
  ownerFields,
  ownersProblem,
} from "./secretOwners";
import { ConsoleError } from "./client";
import { embedBody, embedErrors, type EmbedForm } from "./embed";
import {
  accessBody,
  accessErrors,
  fieldErrors,
  tenantBody,
  tenantErrors,
  type AccessForm,
  type TenantForm,
} from "./tenantForm";
import { issueLines } from "./shared";
import { LinkBadge, LinkIssueText } from "./SharedProject";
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

interface Member {
  id: string;
  email: string | null;
  subject: string | null;
  /** Set for members with a password account (password admins). */
  login: string | null;
  role: string;
  signed_in: boolean;
}

/** A 422's field messages (keyed through `map`) and whatever else went wrong. */
function problems(
  err: unknown,
  map: Record<string, string> = {},
): { fields: Record<string, string>; general: string | null } {
  if (err instanceof ConsoleError && err.fields.length > 0)
    return { fields: fieldErrors(err.fields, map), general: null };
  return { fields: {}, general: errText(err) };
}

const LINK_NOTE =
  "This link is shown once. Send it yourself: it isn't emailed.";
const KEY_NOTE =
  "This key is shown once: only a hash is kept. Put it in the client's config as Authorization: Bearer …";

interface ProjectRow {
  id: string;
  slug: string;
  name: string;
  /** Set when it is a tenant's copy of a shared project. */
  linked?: {
    source_id: string;
    version: number;
    status: LinkStatus;
    issue: LinkIssue | null;
  };
  tools: { name: string; description: string; enabled: boolean }[];
}

function AddProject({
  client,
  tenant,
  base,
  taken,
  onAdded,
}: {
  client: ConsoleClient;
  tenant: string;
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
    sourceId: "",
    version: null,
  };
  const [open, setOpen] = useState(false);
  const [f, setF] = useState<ProjectForm>(blank);
  const [slugEdited, setSlugEdited] = useState(false);
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState(false);
  const templates = useOp<{ slug: string; name: string }[]>(
    client,
    open && f.source === "template" ? "/templates" : null,
  );
  const sharedPath = `/shared-projects?tenant=${encodeURIComponent(tenant)}`;
  const shared = useOp<{ items: SharedChoice[] }>(
    client,
    open && f.source === "existing" ? sharedPath : null,
  );
  const [notice, setNotice] = useState<string[]>([]);
  const choice = shared.data?.items.find((p) => p.id === f.sourceId);
  const errs = projectErrors(f, taken);
  const { who } = usePermissions();
  const [owners, setOwners] = useState(noOwners);
  // A bundle or template tells its secrets in a dry run, once the operator
  // wants to choose; a shared project lists them itself.
  const dryRun =
    (f.source === "bundle" && !!f.bundle.trim()) ||
    (f.source === "template" && !!f.template);
  const asked = useSecretNames(
    open && owners.mode !== "tenant" && dryRun
      ? `${f.source}:${f.source === "bundle" ? f.bundle : f.template}`
      : null,
    async () => {
      const r = await client.send<{
        policy: { secrets_to_provide: string[] };
      }>(
        "POST",
        `${base}/projects?dry_run=true`,
        dryRunBody(f, Date.now().toString(36)),
      );
      return r.policy.secrets_to_provide;
    },
    // Not on every key typed into the bundle.
    f.source === "bundle" ? 600 : 0,
  );
  const names =
    f.source === "existing" ? (choice?.secret_names ?? null) : asked.names;
  const picker = asksOwners(f, choice?.secret_names);
  // A hidden picker's choice isn't sent.
  const chosen = picker ? owners : noOwners;
  const set = (p: Partial<ProjectForm>) => {
    setOwners((o) => ownersAfter(o, f, p));
    setF((x) => ({ ...x, ...p }));
  };
  function close() {
    setOwners(noOwners);
    asked.reload();
    setOpen(false);
    setF(blank);
    setSlugEdited(false);
    setShown(false);
    setNotice([]);
  }
  function pick(id: string) {
    const p = shared.data?.items.find((x) => x.id === id);
    if (!p) return;
    setNotice([]);
    set({
      sourceId: p.id,
      version: p.version,
      name: p.name,
      ...(slugEdited ? {} : { slug: p.slug }),
    });
  }
  async function assign() {
    setNotice([]);
    try {
      const made = await client.send<
        Pick<Assignment, "project_id" | "version" | "status"> & {
          secret_names: string[];
        }
      >("POST", `${base}/assignments`, {
        ...assignmentBody(f),
        ...ownerFields(chosen, names ?? []),
      });
      if (made.status === "setup_required")
        toast.success(
          addedMessage(chosen, made.secret_names, true) ??
            `Added. Set ${made.secret_names.join(", ")} for this tenant to turn on every tool.`,
        );
      else toast.success(`Added at version ${made.version}`);
      onAdded(f.slug);
      close();
    } catch (err) {
      if (err instanceof ConsoleError && err.status === 422) {
        // The tenant's policy, or a field, refuses it: say exactly what.
        setNotice(
          issueLines({ error: "This tenant can't take it", fields: err.fields }),
        );
        return;
      }
      if (!(err instanceof ConsoleError) || err.status !== 409) throw err;
      // Show what is current; the operator decides again.
      setNotice([err.message]);
      const now = await client.get<{ items: SharedChoice[] }>(sharedPath);
      shared.reload();
      const p = now.items.find((x) => x.id === f.sourceId);
      if (!p || p.assigned || p.version !== f.version) {
        setShown(false);
        set({ sourceId: "", version: null });
      }
    }
  }
  async function create(e: React.FormEvent) {
    e.preventDefault();
    setShown(true);
    if (Object.keys(errs).length > 0) return;
    if (ownersProblem(chosen, names)) return;
    setBusy(true);
    try {
      if (f.source === "existing") {
        await assign();
        return;
      }
      const made = await client.send<{
        policy: { secrets_to_provide: string[] };
      }>("POST", `${base}/projects?dry_run=false`, {
        ...projectBody(f),
        ...ownerFields(chosen, names ?? []),
      });
      const say = addedMessage(
        chosen,
        made.policy.secrets_to_provide,
        false,
      );
      if (say) toast.success(say);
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
                  <SelectItem value="existing">Existing project</SelectItem>
                  <SelectItem value="bundle">A bundle I paste</SelectItem>
                  <SelectItem value="template">A template</SelectItem>
                </SelectContent>
              </Select>
            </div>
            {f.source === "existing" && (
              <div className="space-y-2">
                <Label>Existing project</Label>
                <Select value={f.sourceId} onValueChange={pick}>
                  <SelectTrigger
                    aria-label="Existing project"
                    aria-invalid={shown && !!errs.sourceId}
                    disabled={!shared.data}
                  >
                    <SelectValue
                      placeholder={
                        !shared.data
                          ? "Loading…"
                          : shared.data.items.length === 0
                            ? "No projects yet"
                            : "Pick a project"
                      }
                    />
                  </SelectTrigger>
                  <SelectContent>
                    {(shared.data?.items ?? []).map((p) => {
                      const why = choiceProblem(p);
                      return (
                        <SelectItem key={p.id} value={p.id} disabled={!!why}>
                          {p.name} ({p.slug}){why && ` · ${why}`}
                        </SelectItem>
                      );
                    })}
                  </SelectContent>
                </Select>
                {msg("sourceId")}
                {shared.error && (
                  <p className="text-sm text-destructive">{shared.error}</p>
                )}
                {notice.length > 0 && (
                  <div role="alert" className="text-sm text-destructive">
                    {notice.map((l) => (
                      <p key={l}>{l}</p>
                    ))}
                  </div>
                )}
                {choice && f.version !== null && (
                  <p className="text-sm">
                    Adds version {f.version}.
                    {owners.mode === "tenant" && choice.secret_names.length > 0 && (
                      <>
                        {" "}
                        This tenant needs its own{" "}
                        <span className="font-mono text-xs">
                          {choice.secret_names.join(", ")}
                        </span>
                        .
                      </>
                    )}
                  </p>
                )}
                <p className="text-xs text-muted-foreground">
                  The tenant gets each version you publish, with its own
                  {chosen.mode === "tenant" ? " secrets and " : " "}overrides.
                </p>
              </div>
            )}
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
            {picker && (
              <SecretOwnerPicker
                names={names}
                form={owners}
                onChange={setOwners}
                onNeedNames={asked.reload}
                busy={asked.busy}
                error={asked.error}
                canSetValues={!!who?.scopes.includes("secrets:write")}
                waiting={
                  f.source === "bundle"
                    ? "Paste the bundle to list its secrets."
                    : "Pick a template to list its secrets."
                }
              />
            )}
            {shown && ownersProblem(chosen, names) && (
              <p className="text-sm text-destructive" role="alert">
                {ownersProblem(chosen, names)}
              </p>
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
  tenant,
  base,
  list,
  onChanged,
}: {
  client: ConsoleClient;
  tenant: string;
  base: string;
  list: ProjectRow[];
  onChanged: () => void;
}) {
  const [project, setPicked] = usePick(list);
  const [busy, setBusy] = useState<string | null>(null);
  // Follow an update that is on its way.
  const pending = list.some((p) => p.linked?.status === "pending");
  useEffect(() => {
    if (!pending) return;
    const timer = setInterval(onChanged, 2000);
    return () => clearInterval(timer);
  }, [pending, onChanged]);
  const add = (
    <AddProject
      client={client}
      tenant={tenant}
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
  async function retry(id: string) {
    setBusy(id);
    try {
      const now = await client.send<Assignment>(
        "POST",
        `${base}/assignments/${encodeURIComponent(id)}/retry`,
      );
      if (now.status === "failed") toast.error("It still can't be updated");
      else toast.success(`Now on version ${now.version}`);
      onChanged();
    } catch (e) {
      toast.error(errText(e));
    } finally {
      setBusy(null);
    }
  }
  const link = project.linked;
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-3">
        <Select value={project.slug} onValueChange={setPicked}>
          <SelectTrigger className="w-72 max-w-full" aria-label="Project">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {list.map((p) => (
              <SelectItem key={p.slug} value={p.slug}>
                {projectLabel(p, list)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {add}
      </div>
      {link && (
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2 text-sm">
            <Badge variant="outline">Linked</Badge>
            <span>
              {link.version > 0 ? `Version ${link.version}` : "Being set up"}
            </span>
            <LinkBadge status={link.status} />
            {link.status === "failed" && (
              <Button
                size="sm"
                variant="outline"
                disabled={busy === project.id}
                onClick={() => retry(project.id)}
              >
                Retry
              </Button>
            )}
          </div>
          <LinkIssueText
            tenant={tenant}
            projectId={project.id}
            issue={link.issue}
          />
        </div>
      )}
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
      {/* Keyed, so that nothing typed or loaded for one project reaches another. */}
      <ProjectSecrets key={`${base}/${project.id}`} client={client} base={base} project={project} onChanged={onChanged} />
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
  const blank: TenantForm = {
    name: "",
    slug: "",
    adminLogin: "",
    externalRef: "",
  };
  const [open, setOpen] = useState(false);
  const [f, setF] = useState<TenantForm>(blank);
  const [slugEdited, setSlugEdited] = useState(false);
  const [shown, setShown] = useState(false);
  const [busy, setBusy] = useState(false);
  const [server, setServer] = useState<Record<string, string>>({});
  const [invite, setInvite] = useState<Once | null>(null);
  const [adminEmail, setAdminEmail] = useState("");
  const noEmail = emailError(adminEmail);
  const errs: Record<string, string> = { ...tenantErrors(f), ...(noEmail ? { admin_email: noEmail } : {}) };
  const set = (p: Partial<TenantForm>, field?: string) => {
    setF((x) => ({ ...x, ...p }));
    if (field) setServer(({ [field]: _, ...rest }) => rest);
  };
  function close() {
    setOpen(false);
    setF(blank);
    setAdminEmail("");
    setSlugEdited(false);
    setShown(false);
    setServer({});
  }
  async function create(e: React.FormEvent) {
    e.preventDefault();
    setShown(true);
    if (Object.keys(errs).length > 0) return;
    setBusy(true);
    try {
      const t = await client.send<
        Tenant & { invite?: { login: string; url: string; expires_at: string } }
      >("POST", "/tenants", { ...tenantBody(f), admin_email: adminEmail.trim() });
      if (t?.invite)
        setInvite({
          title: `Invite link for ${t.invite.login}`,
          label: "Invite link (works once)",
          value: t.invite.url,
          expires_at: t.invite.expires_at,
          note: LINK_NOTE,
        });
      close();
      reload();
    } catch (err) {
      const p = problems(err);
      setServer(p.fields);
      if (p.general) toast.error(p.general);
    } finally {
      setBusy(false);
    }
  }
  const msg = (k: string) => {
    const m = server[k] ?? (shown ? errs[k] : undefined);
    return m ? <p className="text-sm text-destructive">{m}</p> : null;
  };
  const bad = (k: string) => !!server[k] || (shown && !!errs[k]);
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
      <Dialog open={open} onOpenChange={(o) => (o ? setOpen(true) : close())}>
        <DialogContent className="max-w-xl">
          <form onSubmit={create} className="space-y-4">
            <DialogHeader>
              <DialogTitle>New tenant</DialogTitle>
            </DialogHeader>
            <div className="space-y-1">
              <Label htmlFor="t-name">Name</Label>
              <Input
                id="t-name"
                value={f.name}
                onChange={(e) =>
                  set(
                    {
                      name: e.target.value,
                      ...(slugEdited
                        ? {}
                        : { slug: suggestSlug(e.target.value) }),
                    },
                    "name",
                  )
                }
                aria-invalid={bad("name")}
              />
              {msg("name")}
            </div>
            <div className="space-y-1">
              <Label htmlFor="t-slug">Slug</Label>
              <Input
                id="t-slug"
                value={f.slug}
                onChange={(e) => (
                  setSlugEdited(true),
                  set({ slug: e.target.value }, "slug")
                )}
                aria-invalid={bad("slug")}
              />
              {msg("slug") ?? (
                <p className="text-xs text-muted-foreground">
                  Lower-case letters, digits and dashes.
                </p>
              )}
              <p className="flex gap-1.5 text-xs text-foreground">
                <TriangleAlert
                  className="mt-px size-3.5 shrink-0"
                  aria-hidden
                />
                <span className="min-w-0 break-words">{slugWarning(f.slug)}</span>
              </p>
            </div>
            <div className="space-y-1">
              <Label htmlFor="t-admin">First admin's username</Label>
              <UsernameField
                id="t-admin"
                value={f.adminLogin}
                slug={f.slug}
                onChange={(v) => set({ adminLogin: v }, "admin_login")}
                invalid={bad("admin_login")}
              />
              {msg("admin_login") ?? (
                <p className="text-xs text-muted-foreground">
                  They sign in with this, and get a one-time invite link to set
                  a password; you send it to them.
                </p>
              )}
            </div>
            <EmailField
              id="t-admin-email"
              label="First admin's email"
              value={adminEmail}
              onChange={(v) => {
                setAdminEmail(v);
                setServer(({ admin_email: _, ...rest }) => rest);
              }}
              required={false}
              error={server.admin_email ?? (shown ? errs.admin_email : undefined)}
              hint="Kept as their contact. Not checked with any product."
            />
            <div className="space-y-1">
              <Label htmlFor="t-ref">Tenant ID (optional)</Label>
              <Input
                id="t-ref"
                value={f.externalRef}
                onChange={(e) =>
                  set({ externalRef: e.target.value }, "external_ref")
                }
                aria-invalid={bad("external_ref")}
              />
              {msg("external_ref") ?? (
                <p className="text-xs text-muted-foreground">
                  This customer's ID in your own system. SQL and NoSQL tools
                  can filter on it with a param filled by the tenant's ID, so
                  each tenant only sees its own rows.
                </p>
              )}
            </div>
            <DialogFooter>
              <Button type="submit" disabled={busy}>
                Create
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      <ShownOnce once={invite} onClose={() => setInvite(null)} />
    </>
  );
}

function AccessCard({
  client,
  tenant,
  onSaved,
}: {
  client: ConsoleClient;
  tenant: Tenant;
  onSaved: () => void;
}) {
  const inbound =
    (
      tenant.policy as {
        inbound?: {
          oauth?: boolean;
          external_jwt?: boolean;
          api_key?: boolean;
          key_max_days?: number | null;
        };
      } | null
    )?.inbound ?? {};
  const [a, setA] = useState<AccessForm>({
    oauth: inbound.oauth ?? true,
    externalJwt: inbound.external_jwt ?? true,
    apiKey: inbound.api_key ?? false,
    keyMaxDays: inbound.key_max_days == null ? "" : String(inbound.key_max_days),
  });
  const [shown, setShown] = useState(false);
  const [server, setServer] = useState<Record<string, string>>({});
  const [general, setGeneral] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const errs = accessErrors(a);
  const set = (p: Partial<AccessForm>) => {
    setA((x) => ({ ...x, ...p }));
    setServer({});
    setGeneral(null);
  };
  async function save() {
    setShown(true);
    if (Object.keys(errs).length > 0) return;
    setBusy(true);
    try {
      await client.send(
        "PATCH",
        `/tenants/${encodeURIComponent(tenant.slug)}`,
        accessBody(a),
      );
      toast.success("Access saved");
      onSaved();
    } catch (e) {
      const p = problems(e, { key_max_days: "keyMaxDays" });
      const { keyMaxDays, ...rest } = p.fields;
      setServer(keyMaxDays ? { keyMaxDays } : {});
      const other = Object.entries(rest).map(([k, v]) => `${k}: ${v}`);
      setGeneral(p.general ?? (other.length ? other.join("; ") : null));
    } finally {
      setBusy(false);
    }
  }
  const capErr = server.keyMaxDays ?? (shown ? errs.keyMaxDays : undefined);
  const row = (id: string, label: string, hint: string, key: "oauth" | "externalJwt" | "apiKey") => (
    <div className="flex items-start justify-between gap-4">
      <div className="space-y-0.5">
        <Label htmlFor={id}>{label}</Label>
        <p className="text-xs text-muted-foreground">{hint}</p>
      </div>
      <Switch
        id={id}
        checked={a[key]}
        onCheckedChange={(v) => set({ [key]: v } as Partial<AccessForm>)}
      />
    </div>
  );
  return (
    <Card>
      <CardHeader>
        <CardTitle>Access</CardTitle>
        <CardDescription>
          The ways people and programs may reach this tenant's MCP servers. The
          tenant's admins choose among the ones you allow.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-4">
        {row("acc-oauth", "OAuth sign-in", "MCP clients sign people in through the tenant's portal.", "oauth")}
        {row("acc-jwt", "External tokens", "Tokens issued by the tenant's own identity provider.", "externalJwt")}
        {row("acc-key", "Access keys", "Long-lived keys for programs that can't sign in.", "apiKey")}
        <div className="space-y-1">
          <Label htmlFor="acc-cap">Key lifetime cap (days)</Label>
          <Input
            id="acc-cap"
            className="w-40"
            inputMode="numeric"
            value={a.keyMaxDays}
            onChange={(e) => set({ keyMaxDays: e.target.value })}
            aria-invalid={!!capErr}
          />
          {capErr ? (
            <p className="text-sm text-destructive">{capErr}</p>
          ) : (
            <p className="text-xs text-muted-foreground">
              Blank = no cap. New keys without an expiry get this many days.
            </p>
          )}
        </div>
        {general && <p className="text-sm text-destructive">{general}</p>}
        <Button onClick={save} disabled={busy}>
          Save access
        </Button>
      </CardContent>
    </Card>
  );
}

function TenantIdCard({
  client,
  tenant,
  onSaved,
}: {
  client: ConsoleClient;
  tenant: Tenant;
  onSaved: () => void;
}) {
  const [value, setValue] = useState(tenant.external_ref ?? "");
  const [busy, setBusy] = useState(false);
  const changed = value.trim() !== (tenant.external_ref ?? "");
  async function save() {
    setBusy(true);
    try {
      await client.send(
        "PATCH",
        `/tenants/${encodeURIComponent(tenant.slug)}`,
        { external_ref: value.trim() || null },
      );
      toast.success(value.trim() ? "Tenant ID saved" : "Tenant ID cleared");
      onSaved();
    } catch (e) {
      toast.error(errText(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Card>
      <CardHeader>
        <CardTitle>Tenant ID</CardTitle>
      </CardHeader>
      <CardContent className="space-y-3">
        <p className="text-xs text-muted-foreground">
          This customer's ID in your own system. Tool params set to "Filled by:
          the tenant's ID" get this value, so a shared database only returns
          this tenant's rows. Changing it changes what their tools see.
        </p>
        <div className="flex gap-2">
          <Input
            id="t-ref-setting"
            aria-label="Tenant ID"
            value={value}
            onChange={(e) => setValue(e.target.value)}
            className="font-mono"
          />
          <Button onClick={save} disabled={busy || !changed}>
            Save
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}

const personName = (m: Member) => m.login ?? m.email ?? m.subject ?? m.id;

function ResetLink({
  client,
  base,
  member,
  onIssued,
}: {
  client: ConsoleClient;
  base: string;
  member: Member;
  onIssued: (o: Once) => void;
}) {
  const [busy, setBusy] = useState(false);
  async function issue() {
    setBusy(true);
    try {
      const r = await client.send<{ url: string; expires_at: string }>(
        "POST",
        `${base}/members/${encodeURIComponent(member.id)}/reset-link`,
      );
      onIssued({
        title: `Password reset link for ${member.login}`,
        label: "Reset link (works once)",
        value: r.url,
        expires_at: r.expires_at,
        note: LINK_NOTE,
      });
    } catch (e) {
      const p = problems(e);
      toast.error(p.general ?? Object.values(p.fields).join(" "));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Button size="sm" variant="ghost" disabled={busy} onClick={issue}>
      Reset link
    </Button>
  );
}

interface KeyRow {
  id: string;
  name: string;
  prefix: string;
  tools: string[] | null;
  expires_at: string | null;
  created_at: string;
  last_used_at: string | null;
  owner: { user: string } | { member: string } | null;
}

interface UserRow {
  id: string;
  login: string;
  display_name: string;
}

const GRACE = [
  { secs: 0, label: "None (stops now)" },
  { secs: 3600, label: "1 hour" },
  { secs: 86400, label: "1 day" },
  { secs: 259200, label: "3 days" },
  { secs: 604800, label: "7 days" },
];

type Made = { id: string; name: string; key: string; expires_at: string | null };

function AccessKeys({
  client,
  base,
  projects,
  members,
}: {
  client: ConsoleClient;
  base: string;
  projects: ProjectRow[];
  members: Member[];
}) {
  const [picked, setPicked] = usePick(projects);
  const project = picked?.slug ?? "";
  const keys = useOp<KeyRow[]>(
    client,
    project ? `${base}/projects/${encodeURIComponent(project)}/keys` : null,
  );
  const users = useOp<UserRow[]>(client, `${base}/users`);
  const [once, setOnce] = useState<Once | null>(null);
  const [creating, setCreating] = useState(false);
  const [renewing, setRenewing] = useState<KeyRow | null>(null);
  const [name, setName] = useState("");
  const [owner, setOwner] = useState("");
  const [grace, setGrace] = useState("86400");
  const [server, setServer] = useState<Record<string, string>>({});
  const [general, setGeneral] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const p = encodeURIComponent(project);
  function close() {
    setCreating(false);
    setRenewing(null);
    setName("");
    setOwner("");
    setGrace("86400");
    setServer({});
    setGeneral(null);
  }
  function show(k: Made) {
    setOnce({
      title: `Copy the key for ${k.name}`,
      label: "Access key",
      value: k.key,
      expires_at: k.expires_at,
      note: KEY_NOTE,
    });
  }
  function fail(err: unknown) {
    const pr = problems(err);
    const { name: n, owner: o, ...rest } = pr.fields;
    setServer({ ...(n ? { name: n } : {}), ...(o ? { owner: o } : {}) });
    const other = Object.entries(rest).map(([k, v]) => `${k}: ${v}`);
    setGeneral(pr.general ?? (other.length ? other.join("; ") : null));
  }
  async function create(e: React.FormEvent) {
    e.preventDefault();
    const local: Record<string, string> = {};
    if (!name.trim()) local.name = "Give the key a name.";
    if (!owner) local.owner = "Choose who the key acts for.";
    setServer(local);
    setGeneral(null);
    if (Object.keys(local).length > 0) return;
    const [kind, id] = owner.split(":") as ["member" | "user", string];
    setBusy(true);
    try {
      const k = await client.send<Made>("POST", `${base}/projects/${p}/keys`, {
        name: name.trim(),
        owner: { [kind]: id },
      });
      close();
      show(k);
      keys.reload();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }
  async function renew(e: React.FormEvent) {
    e.preventDefault();
    if (!renewing) return;
    setBusy(true);
    try {
      const k = await client.send<Made>(
        "POST",
        `${base}/projects/${p}/keys/${encodeURIComponent(renewing.id)}/renew`,
        { grace_secs: Number(grace) },
      );
      close();
      show(k);
      keys.reload();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  }
  function ownerName(o: KeyRow["owner"]) {
    if (!o) return "no owner";
    if ("member" in o) {
      const m = members.find((x) => x.id === o.member);
      return m ? `${personName(m)} (member)` : "a member";
    }
    const u = users.data?.find((x) => x.id === o.user);
    return u ? `${u.login} (user)` : "a user";
  }
  const err = (k: string) =>
    server[k] ? <p className="text-sm text-destructive">{server[k]}</p> : null;
  const now = new Date().toISOString();
  return (
    <section className="space-y-2">
      <h2 className="text-lg font-bold">Access keys</h2>
      <p className="text-sm text-muted-foreground">
        Each key acts for one member or user and is shown once. Renewing issues
        a successor with the same owner and tools; the old key keeps working for
        the grace period. Keys only work while the tenant allows access keys.
      </p>
      {projects.length === 0 ? (
        <p className="text-sm">No projects yet.</p>
      ) : (
        <>
          <div className="flex items-center gap-3">
            <Select value={project} onValueChange={setPicked}>
              <SelectTrigger className="w-72" aria-label="Project for keys">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {projects.map((x) => (
                  <SelectItem key={x.slug} value={x.slug}>
                    {projectLabel(x, projects)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button variant="outline" onClick={() => setCreating(true)}>
              New key
            </Button>
          </div>
          <Loaded data={keys.data} error={keys.error}>
            {(list) =>
              list.length === 0 ? (
                <p className="text-sm text-muted-foreground">No keys.</p>
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Key</TableHead>
                      <TableHead>Acts for</TableHead>
                      <TableHead>Expires</TableHead>
                      <TableHead>Last used</TableHead>
                      <TableHead className="text-right">Actions</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {list.map((k) => (
                      <TableRow key={k.id}>
                        <TableCell>
                          <div>{k.name}</div>
                          <div className="font-mono text-xs text-muted-foreground">
                            {k.prefix}…
                          </div>
                        </TableCell>
                        <TableCell>{ownerName(k.owner)}</TableCell>
                        <TableCell>
                          {k.expires_at
                            ? `${when(k.expires_at)}${k.expires_at <= now ? " (expired)" : ""}`
                            : "never"}
                        </TableCell>
                        <TableCell>{when(k.last_used_at)}</TableCell>
                        <TableCell className="text-right">
                          <Button
                            size="sm"
                            variant="ghost"
                            disabled={!k.owner}
                            title={k.owner ? undefined : "recreate this key with an owner"}
                            onClick={() => setRenewing(k)}
                          >
                            Renew
                          </Button>
                          {!k.owner && (
                            <p className="text-xs text-muted-foreground">
                              recreate this key with an owner
                            </p>
                          )}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )
            }
          </Loaded>
        </>
      )}
      <Dialog open={creating || renewing !== null} onOpenChange={(o) => !o && close()}>
        <DialogContent className="max-w-xl">
          {renewing ? (
            <form onSubmit={renew} className="space-y-3">
              <DialogHeader>
                <DialogTitle>Renew {renewing.name}</DialogTitle>
                <DialogDescription>
                  A new key with the same owner and tools is shown once. The
                  old key stops after the grace period (or its own expiry, if
                  sooner).
                </DialogDescription>
              </DialogHeader>
              <div className="space-y-1">
                <Label>Old key keeps working for</Label>
                <Select value={grace} onValueChange={setGrace}>
                  <SelectTrigger aria-label="Grace period">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {GRACE.map((g) => (
                      <SelectItem key={g.secs} value={String(g.secs)}>
                        {g.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              {err("owner")}
              {general && <p className="text-sm text-destructive">{general}</p>}
              <DialogFooter>
                <Button type="submit" disabled={busy}>
                  Renew
                </Button>
              </DialogFooter>
            </form>
          ) : (
            <form onSubmit={create} className="space-y-3">
              <DialogHeader>
                <DialogTitle>New access key for {project}</DialogTitle>
              </DialogHeader>
              <div className="space-y-1">
                <Label htmlFor="key-name">Name</Label>
                <Input
                  id="key-name"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  aria-invalid={!!server.name}
                />
                {err("name")}
              </div>
              <div className="space-y-1">
                <Label>Acts for</Label>
                <Select value={owner} onValueChange={setOwner}>
                  <SelectTrigger aria-label="Acts for">
                    <SelectValue placeholder="Pick a member or user" />
                  </SelectTrigger>
                  <SelectContent>
                    {members.map((m) => (
                      <SelectItem key={m.id} value={`member:${m.id}`}>
                        {personName(m)} (member, {m.role})
                      </SelectItem>
                    ))}
                    {(users.data ?? []).map((u) => (
                      <SelectItem key={u.id} value={`user:${u.id}`}>
                        {u.login} (user)
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                {err("owner") ?? (
                  <p className="text-xs text-muted-foreground">
                    They must be able to use this project. Without an expiry
                    the tenant's key cap applies.
                  </p>
                )}
              </div>
              {general && <p className="text-sm text-destructive">{general}</p>}
              <DialogFooter>
                <Button type="submit" disabled={busy}>
                  Create key
                </Button>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>
      <ShownOnce once={once} onClose={() => setOnce(null)} />
    </section>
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
  const members = useOp<Member[]>(client, `${base}/members`);
  const [once, setOnce] = useState<Once | null>(null);
  const grants = useOp<
    {
      id: string;
      client_name: string;
      project: string | null;
      subject_email: string | null;
      subject_login: string | null;
      last_used_at: string | null;
    }[]
  >(client, `${base}/grants`);
  const projects = useOp<ProjectRow[]>(client, `${base}/projects`);
  useRememberPage(!!t.data && !t.error);
  if (useMissingPage(t.status)) return <NotFoundPage />;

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
            back={{ href: consoleHref.tenants(), label: "Tenants" }}
            description={`Slug ${tenant.slug} (can't be changed) · ${tenant.status}`}
            actions={
              <>
                {/* The tenant's projects in the full builder. */}
                <Button asChild>
                  <a href={consoleHref.builder(tenant.slug)}>Open builder</a>
                </Button>
                {tenant.status === "active" ? (
                  <Button
                    variant="outline"
                    onClick={() => act(`${base}/suspend`)}
                  >
                    Suspend
                  </Button>
                ) : tenant.status === "suspended" ? (
                  <Button onClick={() => act(`${base}/resume`)}>Resume</Button>
                ) : null}
              </>
            }
          />
          <section className="space-y-2">
            <h2 className="text-lg font-bold">Projects</h2>
            {/* A failed refresh keeps the list, and whatever is being typed in it. */}
            {projects.data && projects.error && <ErrorBanner error={projects.error} onRetry={projects.reload} />}
            <Loaded data={projects.data} error={projects.data ? null : projects.error}>
              {(list) => (
                <ProjectTools
                  client={client}
                  tenant={tenant.slug}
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
          <AccessCard
            key={`access-${JSON.stringify(tenant.policy)}`}
            client={client}
            tenant={tenant}
            onSaved={t.reload}
          />
          <TenantIdCard
            key={`ref-${tenant.external_ref ?? ""}`}
            client={client}
            tenant={tenant}
            onSaved={t.reload}
          />
          {projects.data && members.data && (
            <AccessKeys
              client={client}
              base={base}
              projects={projects.data}
              members={members.data}
            />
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
                      <TableHead className="text-right">Actions</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {list.map((m) => (
                      <TableRow key={m.id}>
                        <TableCell>
                          {personName(m)}
                          {m.login && (
                            <Badge variant="secondary" className="ml-2">
                              password
                            </Badge>
                          )}
                        </TableCell>
                        <TableCell>{m.role}</TableCell>
                        <TableCell>{m.signed_in ? "Yes" : "Not yet"}</TableCell>
                        <TableCell className="text-right">
                          {m.login && (
                            <ResetLink
                              client={client}
                              base={base}
                              member={m}
                              onIssued={setOnce}
                            />
                          )}
                        </TableCell>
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
                          <TableCell>{g.subject_login ?? g.subject_email ?? "—"}</TableCell>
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
          <ShownOnce once={once} onClose={() => setOnce(null)} />
        </>
      )}
    </Loaded>
  );
}
