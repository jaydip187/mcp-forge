import { useEffect, useState, type FormEvent } from "react";
import { CopyIcon, LayersIcon } from "lucide-react";
import { toast } from "sonner";

import { operator } from "@/api";
import { Field } from "@/components/FormSection";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { consoleHref } from "@/lib/nav";
import { usePermissions } from "@/lib/permissions";

import { SecretOwnerPicker, useSecretNames } from "./SecretOwnerPicker";
import { ALLOW_LATER, clearPicks, noOwners, ownerFields, ownersProblem, toSet } from "./secretOwners";

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * A My projects project's two ways to tenants: a one-time copy into a
 * tenant, or the next published version of a template. Secrets go by name.
 */
export function ProjectShare({ home, project, canTemplates }: { home: string; project: { slug: string; name: string }; canTemplates: boolean }) {
  const [open, setOpen] = useState<"copy" | "template" | null>(null);
  return (
    <div className="flex flex-wrap gap-2">
      <Button variant="outline" size="sm" onClick={() => setOpen("copy")}>
        <CopyIcon /> Copy to tenant
      </Button>
      {canTemplates && (
        <Button variant="outline" size="sm" onClick={() => setOpen("template")}>
          <LayersIcon /> Make template
        </Button>
      )}
      {open === "copy" && <CopyDialog home={home} project={project} onClose={() => setOpen(null)} />}
      {open === "template" && <TemplateDialog home={home} project={project} onClose={() => setOpen(null)} />}
    </div>
  );
}

function Names({ names }: { names: string[] }) {
  return names.map((s) => (
    <code key={s} className="mr-1">
      {s}
    </code>
  ));
}

function CopyDialog({ home, project, onClose }: { home: string; project: { slug: string; name: string }; onClose: () => void }) {
  const [tenants, setTenants] = useState<{ slug: string; name: string }[] | null>(null);
  const [tenant, setTenant] = useState("");
  const [slug, setSlug] = useState(project.slug);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [tried, setTried] = useState(false);
  const [done, setDone] = useState<{ tenant: string; slug: string; chose: boolean; left: { operator: string[]; tenant: string[] } } | null>(null);
  const { who } = usePermissions();
  const [owners, setOwners] = useState(noOwners);
  // The names come from a dry run, under an address of its own so that a taken slug doesn't stop it.
  const asked = useSecretNames(tenant && owners.mode !== "tenant" && !done ? tenant : null, () =>
    operator.copySecrets(home, project.slug, { tenant, slug: `secret-names-${Date.now().toString(36)}` }),
  );

  useEffect(() => {
    operator.tenants().then(
      (r) => setTenants(r.items),
      (e) => setErr(message(e)),
    );
  }, []);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (ownersProblem(owners, asked.names)) return;
    setBusy(true);
    setErr(null);
    try {
      const r = await operator.copyProject(home, project.slug, { tenant, slug: slug.trim() || undefined, ...ownerFields(owners, asked.names ?? []) });
      setDone({ tenant, slug: r.project.slug, chose: owners.mode !== "tenant", left: toSet(owners, r.secrets) });
      setOwners(noOwners);
      toast.success(`Copied to ${tenant}`);
    } catch (e) {
      setErr(message(e));
    } finally {
      setBusy(false);
    }
  }

  const problem = (tried && ownersProblem(owners, asked.names)) || err;

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Copy {project.name} to a tenant</DialogTitle>
          <DialogDescription>A one-time copy of its tools, auth, connections and settings. Later edits here don't reach the copy.</DialogDescription>
        </DialogHeader>
        {done ? (
          <div className="space-y-3 text-sm">
            <p>
              Copied as <code>{done.slug}</code> in <code>{done.tenant}</code>.{" "}
              <a className="underline underline-offset-2" href={`${consoleHref.builder(done.tenant)}`}>
                Open it
              </a>
            </p>
            {done.left.operator.length > 0 && (
              <Alert>
                <AlertDescription>
                  You still have to set these on{" "}
                  <a className="underline underline-offset-2" href={consoleHref.tenant(done.tenant)}>
                    the tenant's page
                  </a>{" "}
                  before their tools can call out: <Names names={done.left.operator} />
                </AlertDescription>
              </Alert>
            )}
            {done.left.tenant.length > 0 && (
              <Alert>
                <AlertDescription>
                  {done.chose ? `${done.tenant} manages these itself: ` : `Set these secrets in ${done.tenant} before its tools can call out: `}
                  <Names names={done.left.tenant} />
                </AlertDescription>
              </Alert>
            )}
            {done.chose && done.left.operator.length + done.left.tenant.length > 0 && <p>{ALLOW_LATER}</p>}
            <DialogFooter>
              <Button onClick={onClose}>Done</Button>
            </DialogFooter>
          </div>
        ) : (
          <form onSubmit={submit} className="space-y-4">
            <Field id="copy-tenant" label="Tenant">
              <Select value={tenant} onValueChange={(t) => (setTenant(t), setOwners(clearPicks))} disabled={!tenants}>
                <SelectTrigger id="copy-tenant" className="w-full">
                  <SelectValue placeholder={tenants ? "Pick a tenant" : "Loading…"} />
                </SelectTrigger>
                <SelectContent>
                  {(tenants ?? []).map((t) => (
                    <SelectItem key={t.slug} value={t.slug}>
                      {t.name} ({t.slug})
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            <Field id="copy-slug" label="Project slug in that tenant">
              <Input id="copy-slug" value={slug} onChange={(e) => setSlug(e.target.value)} />
            </Field>
            {tenant && (
              <SecretOwnerPicker
                names={asked.names}
                form={owners}
                onChange={(f) => (setOwners(f), setErr(null), setTried(false))}
                onNeedNames={asked.reload}
                busy={asked.busy}
                error={asked.error}
                canSetValues={!!who?.scopes.includes("secrets:write")}
              />
            )}
            {problem && (
              <p className="text-sm text-destructive" role="alert">
                {problem}
              </p>
            )}
            <DialogFooter>
              <Button type="button" variant="ghost" onClick={onClose}>
                Cancel
              </Button>
              <Button type="submit" disabled={!tenant || busy}>
                {busy ? "Copying…" : "Copy"}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}

function TemplateDialog({ home, project, onClose }: { home: string; project: { slug: string; name: string }; onClose: () => void }) {
  const [template, setTemplate] = useState(project.slug);
  const [name, setName] = useState(project.name);
  const [changelog, setChangelog] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setErr(null);
    try {
      const r = await operator.makeTemplate(home, project.slug, {
        template: template.trim(),
        name: name.trim() || undefined,
        changelog: changelog.trim() || undefined,
      });
      toast.success(`Published ${r.template.slug} version ${r.version.version}`);
      onClose();
      location.hash = `#/templates/${encodeURIComponent(r.template.slug)}`;
    } catch (e) {
      setErr(message(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Make a template from {project.name}</DialogTitle>
          <DialogDescription>
            Publishes this project as the next version of a template (made if new). Its sealed secrets become slots each tenant fills in; tenants on the
            template get the update by its rollout.
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={submit} className="space-y-4">
          <Field id="tpl-slug" label="Template slug" hint="An existing template gets a new version.">
            <Input id="tpl-slug" value={template} onChange={(e) => setTemplate(e.target.value)} required />
          </Field>
          <Field id="tpl-name" label="Name (new templates only)">
            <Input id="tpl-name" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <Field id="tpl-changelog" label="What changed">
            <Input id="tpl-changelog" value={changelog} onChange={(e) => setChangelog(e.target.value)} />
          </Field>
          {err && (
            <p className="text-sm text-destructive" role="alert">
              {err}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button type="submit" disabled={!template.trim() || busy}>
              {busy ? "Publishing…" : "Publish"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
