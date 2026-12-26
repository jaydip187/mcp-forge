import { useState, type ComponentType, type ReactNode } from "react";
import { CheckIcon, CopyIcon, FileQuestionIcon, LockIcon, LogInIcon, ServerCrashIcon, TriangleAlertIcon, WifiOffIcon } from "lucide-react";

import { Button } from "@/components/ui/button";
import { errorDetails, errorKind, loadFailureKind, type StateKind } from "@/lib/errors";

const DEFAULTS: Record<StateKind, { code: string; icon: ComponentType<{ className?: string }>; title: string; description: string }> = {
  notFound: {
    code: "404",
    icon: FileQuestionIcon,
    title: "Page not found",
    description: "This page doesn't exist, or what it showed was deleted. Check the link, or start again from your projects.",
  },
  forbidden: {
    code: "403",
    icon: LockIcon,
    title: "You don't have access",
    description: "Your account can't open this page. Ask an admin of this server for access, and send them the link.",
  },
  server: {
    code: "500",
    icon: ServerCrashIcon,
    title: "Something went wrong on the server",
    description: "The server hit an error loading this page. Try again; if it keeps happening, copy the error for whoever runs this server.",
  },
  offline: {
    code: "Offline",
    icon: WifiOffIcon,
    title: "Can't reach the server",
    description: "The server isn't answering. Check that it's still running. This page retries every 5 seconds.",
  },
  unauthorized: {
    code: "401",
    icon: LogInIcon,
    title: "Your session ended",
    description: "You were signed out, perhaps after a while away or a server restart. Sign in again to carry on.",
  },
  unavailable: {
    code: "Unavailable",
    icon: TriangleAlertIcon,
    title: "This isn't available right now",
    description: "It may be switched off or still starting.",
  },
  crashed: {
    code: "Error",
    icon: TriangleAlertIcon,
    title: "This page stopped working",
    description: "Your saved work is safe. Reload to go on.",
  },
};

/** A whole page replaced by a state: icon, code, one sentence, what to do next. */
export function StatePage({
  kind,
  title,
  description,
  actions,
  details,
  fullScreen,
}: {
  kind: StateKind;
  title?: string;
  description?: ReactNode;
  actions?: ReactNode;
  /** A one-line error to copy (see `errorDetails`). */
  details?: string;
  /** Outside the app frame (the server is down before anything loaded). */
  fullScreen?: boolean;
}) {
  const d = DEFAULTS[kind];
  const Icon = d.icon;
  const body = (
    <div className="mx-auto flex max-w-md flex-col items-center text-center" role={kind === "offline" ? "status" : undefined}>
      <span className="grid size-11 place-items-center rounded-lg bg-background text-foreground ring-1 ring-input">
        <Icon className="size-5" />
      </span>
      <span className="mt-4 rounded-[4px] bg-brand-tint px-1.5 py-0.5 font-mono text-[10.5px] tracking-wide text-brand uppercase">{d.code}</span>
      <h1 className="mt-3 text-xl font-semibold tracking-tight text-balance">{title ?? d.title}</h1>
      <p className="mt-2 text-sm leading-relaxed text-pretty text-muted-foreground">{description ?? d.description}</p>
      {actions && <div className="mt-6 flex flex-wrap justify-center gap-2">{actions}</div>}
      {details && <CopyDetails text={details} />}
    </div>
  );
  return fullScreen ? (
    <main className="grid min-h-svh place-items-center bg-background p-6">{body}</main>
  ) : (
    <div className="grid min-h-[60vh] place-items-center py-12">{body}</div>
  );
}

function CopyDetails({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="mt-6 flex w-full items-center gap-2 rounded-md border border-input bg-muted py-1.5 pr-1.5 pl-3 text-left">
      <code className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground" title={text}>
        {text}
      </code>
      <Button
        type="button"
        size="xs"
        variant="outline"
        onClick={() => {
          void navigator.clipboard?.writeText(text).then(() => setCopied(true));
        }}
      >
        {copied ? <CheckIcon /> : <CopyIcon />} {copied ? "Copied" : "Copy error"}
      </Button>
    </div>
  );
}

/**
 * A page whose main load failed: the state the error calls for (404, 403,
 * 500, offline), or the plain message for anything else. `what` names the
 * thing that was being opened, for the 404 sentence.
 */
export function LoadFailed({
  error,
  what,
  back,
  onRetry,
}: {
  error: unknown;
  what: string;
  back: { href: string; label: string };
  onRetry?: () => void;
}) {
  const kind = loadFailureKind(error);
  const backButton = (
    <Button asChild variant={kind === "server" || kind === "offline" ? "outline" : "default"}>
      <a href={back.href}>{back.label}</a>
    </Button>
  );
  const retry = onRetry && (kind === "server" || kind === "offline") && (
    <Button type="button" onClick={onRetry}>
      Try again
    </Button>
  );
  return (
    <StatePage
      kind={kind}
      description={kind === "notFound" ? `This ${what} doesn't exist. It may have been deleted, or the link is wrong.` : errorKind(error) ? undefined : String(error instanceof Error ? error.message : error)}
      actions={
        <>
          {retry}
          {backButton}
        </>
      }
      details={kind === "server" ? errorDetails(error) : undefined}
    />
  );
}
