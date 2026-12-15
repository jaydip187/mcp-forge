import { CircleAlertIcon, RotateCwIcon, WifiOffIcon } from "lucide-react";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** A failed load inside a page or panel: what went wrong, and Try again when it can be retried. */
export function ErrorBanner({ error, onRetry, className }: { error: unknown; onRetry?: () => void; className?: string }) {
  const message = error instanceof Error ? error.message : String(error);
  return (
    <div
      role="alert"
      className={cn(
        "flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md border border-destructive/30 bg-destructive/6 px-3.5 py-2.5 text-sm text-destructive",
        className,
      )}
    >
      <CircleAlertIcon className="size-4 shrink-0" aria-hidden="true" />
      <p className="min-w-0 flex-1">{message}</p>
      {onRetry && (
        <Button type="button" size="xs" variant="outline" onClick={onRetry} className="border-destructive/30 text-destructive">
          <RotateCwIcon /> Try again
        </Button>
      )}
    </div>
  );
}

/** Shown above the page while the server doesn't answer; the page underneath stays as it was. */
export function OfflineBanner({ onRetry }: { onRetry: () => void }) {
  return (
    <div role="status" className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-warning/30 bg-warning/10 px-[18px] py-2 text-sm md:px-10">
      <WifiOffIcon className="size-4 shrink-0 text-warning" aria-hidden="true" />
      <p className="min-w-0 flex-1">Can't reach the server. Your changes on this page are kept; retrying every 5 seconds.</p>
      <Button type="button" size="xs" variant="outline" onClick={onRetry}>
        <RotateCwIcon /> Retry now
      </Button>
    </div>
  );
}
