import { useCallback, useEffect, useState } from "react";
import { SendIcon } from "lucide-react";
import { toast } from "sonner";

import { ApiError, onSaved, operator, type SharePreview } from "@/api";
import { Panel } from "@/components/Panel";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import type { Assignment, LinkIssue, LinkStatus } from "@/types";

import { setupSections } from "./secretOwners";
import { issueLines, needsPoll, publishSummary, STATUS } from "./shared";
import { errText } from "./useOp";

const POLL_MS = 2000;

export function LinkBadge({ status }: { status: LinkStatus }) {
  const s = STATUS[status];
  return <Badge variant={s.variant}>{s.label}</Badge>;
}

/** Why a tenant isn't up to date, and where to clear a conflicting local value. */
export function LinkIssueText({ tenant, projectId, issue }: { tenant: string; projectId: string; issue: LinkIssue | null }) {
  const lines = issueLines(issue);
  if (lines.length === 0) return null;
  return (
    <div className="space-y-1 text-sm text-muted-foreground">
      {lines.map((l) => (
        <p key={l}>{l}</p>
      ))}
      {setupSections(issue).map((s) => (
        <p key={s.title}>
          <span className="font-medium text-foreground">{s.title}:</span> <span className="break-all font-mono text-xs">{s.names.join(", ")}</span>
        </p>
      ))}
      {!!issue?.overrides?.length && (
        <a className="text-brand underline-offset-4 hover:underline" href={`#/t/${encodeURIComponent(tenant)}/p/${encodeURIComponent(projectId)}`}>
          Reset it in {tenant}
        </a>
      )}
    </div>
  );
}

/**
 * On a My projects project: its published version, what isn't published yet,
 * and how each tenant that has it is doing.
 */
export function SharedProject({ projectId, canPublish = false, canRetry = false }: { projectId: string; canPublish?: boolean; canRetry?: boolean }) {
  const [preview, setPreview] = useState<SharePreview | null>(null);
  const [rows, setRows] = useState<Assignment[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [retrying, setRetrying] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const reload = useCallback(() => setTick((t) => t + 1), []);

  useEffect(() => {
    let live = true;
    operator.previewShared(projectId).then(
      (p) => live && (setPreview(p), setError(null)),
      (e: unknown) => live && setError(errText(e)),
    );
    return () => {
      live = false;
    };
  }, [projectId, tick]);

  // Edits on the page below change what there is to publish.
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = onSaved(() => {
      clearTimeout(timer);
      timer = setTimeout(reload, 300);
    });
    return () => {
      stop();
      clearTimeout(timer);
    };
  }, [reload]);

  // Again while an update is on its way; a tenant switch or leaving ends it.
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const load = () =>
      operator.assignments(projectId).then(
        ({ items }) => {
          if (!live) return;
          setRows(items);
          if (needsPoll(items)) timer = setTimeout(load, POLL_MS);
        },
        (e: unknown) => live && setError(errText(e)),
      );
    void load();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [projectId, tick]);

  async function review() {
    setBusy(true);
    setNote(null);
    try {
      setPreview(await operator.previewShared(projectId));
      setError(null);
      setOpen(true);
    } catch (e) {
      setError(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function publish() {
    if (!preview) return;
    setBusy(true);
    setNote(null);
    try {
      const { version } = await operator.publishShared(projectId, preview.revision);
      toast.success(`Published version ${version}`);
      setOpen(false);
      reload();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        // Never publish something nobody reviewed: show the new preview.
        try {
          setPreview(await operator.previewShared(projectId));
          setNote("The project changed since this preview. Check the changes again, then publish.");
        } catch (again) {
          setNote(errText(again));
        }
      } else setNote(errText(e));
    } finally {
      setBusy(false);
    }
  }

  async function retry(r: Assignment) {
    setRetrying(r.project_id);
    try {
      const now = await operator.retryAssignment(r.tenant, r.project_id);
      setRows((all) => all?.map((x) => (x.project_id === now.project_id ? now : x)) ?? null);
      if (now.status === "failed") toast.error(`${r.tenant} still can't take this version`);
      else toast.success(`${r.tenant} is on version ${now.version}`);
    } catch (e) {
      toast.error(errText(e));
    } finally {
      setRetrying(null);
    }
  }

  const state = !preview
    ? null
    : preview.version === null
      ? "Not published yet. Tenants can be given this project once you publish it."
      : preview.changed
        ? `Tenants are on version ${preview.version}. You have changes they don't have yet.`
        : `Version ${preview.version} is published, and nothing has changed since.`;

  return (
    <Panel
      title="Shared with tenants"
      actions={
        canPublish && (
          <Button size="sm" disabled={busy || !preview} onClick={() => void review()}>
            <SendIcon /> Publish changes
          </Button>
        )
      }
      bodyClassName="space-y-3 p-4"
    >
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : state ? (
        <p className="text-sm">{state}</p>
      ) : (
        <Skeleton className="h-5 w-80 max-w-full" />
      )}
      <p className="text-sm text-muted-foreground">Saving changes this project's own MCP address right away. Tenants change only when you publish.</p>
      {rows && rows.length > 0 && (
        <ul className="divide-y rounded-lg border" aria-label="Tenants with this project">
          {rows.map((r) => (
            <li key={r.project_id} className="space-y-1 px-3 py-2">
              <div className="flex flex-wrap items-center gap-2">
                <a className="text-sm font-medium underline-offset-4 hover:underline" href={`#/tenants/${encodeURIComponent(r.tenant)}`}>
                  {r.tenant}
                </a>
                <span className="text-sm text-muted-foreground">{r.version > 0 ? `version ${r.version}` : "being set up"}</span>
                <LinkBadge status={r.status} />
                {canRetry && r.status === "failed" && (
                  <Button size="sm" variant="outline" className="ml-auto" disabled={retrying === r.project_id} onClick={() => void retry(r)}>
                    {retrying === r.project_id ? "Retrying…" : "Retry"}
                  </Button>
                )}
              </div>
              <LinkIssueText tenant={r.tenant} projectId={r.project_id} issue={r.issue} />
            </li>
          ))}
        </ul>
      )}
      {preview && (
        <Dialog open={open} onOpenChange={(o) => !busy && setOpen(o)}>
          <DialogContent className="max-h-[85vh] max-w-xl overflow-y-auto">
            <DialogHeader>
              <DialogTitle>{preview.changed ? `Publish version ${(preview.version ?? 0) + 1}` : "Nothing to publish"}</DialogTitle>
              <DialogDescription>
                {!preview.changed
                  ? `Version ${preview.version} already has everything in this project.`
                  : preview.targets.length === 0
                    ? "No tenant has this project yet, so nobody is affected. You can add it to tenants afterwards."
                    : `Updates ${preview.targets.length === 1 ? "1 tenant" : `${preview.targets.length} tenants`}: ${preview.targets.join(", ")}. Their own secrets and overrides stay.`}
              </DialogDescription>
            </DialogHeader>
            {note && (
              <Alert variant="destructive">
                <AlertDescription>{note}</AlertDescription>
              </Alert>
            )}
            {preview.changed && <PreviewBody preview={preview} />}
            <DialogFooter>
              <Button variant="ghost" onClick={() => setOpen(false)} disabled={busy}>
                {preview.changed ? "Cancel" : "Close"}
              </Button>
              {preview.changed && (
                <Button onClick={() => void publish()} disabled={busy}>
                  {busy ? "Publishing…" : "Publish changes"}
                </Button>
              )}
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}
    </Panel>
  );
}

function PreviewBody({ preview }: { preview: SharePreview }) {
  const lost = preview.removed_tools.filter((t) => t.overrides.length > 0);
  return (
    <div className="space-y-4 text-sm">
      {publishSummary(preview.changes).map((c) => (
        <div key={c.label} className="space-y-1">
          <h3 className="font-semibold">{c.label}</h3>
          {(["added", "updated", "removed"] as const).map(
            (k) =>
              c[k].length > 0 && (
                <p key={k}>
                  <span className={k === "removed" ? "text-destructive" : "text-muted-foreground"}>{k === "added" ? "New" : k === "updated" ? "Changed" : "Removed"}:</span>{" "}
                  <span className="font-mono text-xs break-words">{c[k].join(", ")}</span>
                </p>
              ),
          )}
        </div>
      ))}
      {lost.length > 0 && (
        <Alert variant="destructive">
          <AlertDescription>
            {lost.map((t) => (
              <p key={t.key}>
                Removing {t.name} also drops the overrides of {t.overrides.map((o) => o.tenant).join(", ")}.
              </p>
            ))}
          </AlertDescription>
        </Alert>
      )}
      {preview.secret_names.length > 0 && (
        <p>
          Each tenant sets its own value for: <span className="font-mono text-xs break-words">{preview.secret_names.join(", ")}</span>
        </p>
      )}
    </div>
  );
}
