import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { CheckIcon, ShieldCheckIcon, XIcon } from "lucide-react";
import { toast } from "sonner";

import { EmptyState } from "@/components/EmptyState";
import { ErrorBanner } from "@/components/ErrorBanner";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { answerError, countdown, secondsLeft, type WaitingCall } from "@/lib/approvalList";
import { useApprovals } from "@/lib/approvals";

/** Pages a card links to, where the person can open them. */
export interface ApprovalLinks {
  tool?: (c: WaitingCall) => string;
  project?: (c: WaitingCall) => string;
}

/** The waiting calls, oldest first; says so when there are none or they can't be loaded. */
export function ApprovalList({ empty, links = {} }: { empty: string; links?: ApprovalLinks }) {
  const { pending, loadedAt, error, reload } = useApprovals();
  return (
    <div className="space-y-3">
      {error && <ErrorBanner error={`Couldn't check for waiting calls: ${error}`} onRetry={() => void reload()} />}
      {pending === null && !error && <Skeleton className="h-32 w-full" aria-label="Loading" />}
      {pending?.length === 0 && !error && <EmptyState icon={ShieldCheckIcon} title="Nothing waiting" description={empty} />}
      {pending && pending.length > 0 && (
        <ul className="space-y-3">
          {pending.map((c, i) => (
            <li key={c.id}>
              <ApprovalCard call={c} place={i} loadedAt={loadedAt} links={links} />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function useNow(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return now;
}

/** How long the buttons rest after a card moved. */
const REST_MS = 700;

/** True just after `place` changed: a click meant for the card that was here must not answer this one. */
function useJustMoved(place: number): boolean {
  const [moved, setMoved] = useState(false);
  const last = useRef(place);
  useLayoutEffect(() => {
    if (last.current === place) return;
    last.current = place;
    setMoved(true);
    const t = window.setTimeout(() => setMoved(false), REST_MS);
    return () => window.clearTimeout(t);
  }, [place]);
  return moved;
}

function ApprovalCard({ call: c, place, loadedAt, links }: { call: WaitingCall; place: number; loadedAt: number; links: ApprovalLinks }) {
  const { answer, reload } = useApprovals();
  // The list may be newer than the last tick.
  const left = secondsLeft(c, loadedAt, Math.max(useNow(), loadedAt));
  const [sending, setSending] = useState(false);
  const moved = useJustMoved(place);
  const busy = sending || moved;

  async function send(approve: boolean) {
    setSending(true);
    try {
      await answer(c.id, approve);
      toast.success(approve ? `Approved: ${c.tool_name} is running` : `Denied: ${c.tool_name} won't run`);
    } catch (e) {
      toast.error(answerError(e));
    } finally {
      await reload();
      setSending(false);
    }
  }

  return (
    <article className="rounded-lg border border-input bg-background p-4" aria-label={`${c.tool_name} waiting for approval`}>
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <MaybeLink href={links.tool?.(c)} className="font-mono font-medium break-all">
              {c.tool_name}
            </MaybeLink>
            <Badge variant="warning">
              <span className="size-1.5 rounded-full bg-current" aria-hidden="true" /> Waiting
            </Badge>
            <MaybeLink href={links.project?.(c)} className="text-sm break-words text-muted-foreground">
              {c.project_name}
            </MaybeLink>
          </div>
          <p className="text-xs break-words text-muted-foreground">
            {c.asked_by && `Asked by ${c.asked_by} · `}
            {c.client ?? "An agent"} · asked {new Date(c.created_at).toLocaleTimeString()}
            {c.asked_client && " · also asked in the agent's app"}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <Badge variant="outline" className="font-mono tabular-nums" title="Refused automatically when this reaches zero">
            {countdown(left)}
          </Badge>
          <Button variant="outline" size="sm" disabled={busy} onClick={() => void send(false)}>
            <XIcon /> Deny
          </Button>
          <Button size="sm" disabled={busy} onClick={() => void send(true)}>
            <CheckIcon /> Approve
          </Button>
        </div>
      </div>
      {/* The server cuts long arguments and sends them as text. */}
      {typeof c.arguments === "string" && (
        <p className="mt-3 text-xs text-warning">Too long to show in full: only the first part is below. Approving runs the call with everything the agent sent.</p>
      )}
      {/* Focusable, so long arguments can be scrolled from the keyboard. */}
      <pre
        tabIndex={0}
        aria-label="Arguments"
        className="mt-3 max-h-60 overflow-auto rounded-md border bg-muted p-3 font-mono text-xs break-all whitespace-pre-wrap outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        {typeof c.arguments === "string" ? c.arguments : JSON.stringify(c.arguments, null, 2)}
      </pre>
    </article>
  );
}

function MaybeLink({ href, className, children }: { href?: string; className: string; children: string }) {
  return href ? (
    <a href={href} className={`${className} hover:underline`}>
      {children}
    </a>
  ) : (
    <span className={className}>{children}</span>
  );
}
