import type { ReactNode } from "react";

import { cn } from "@/lib/utils";

/** A bordered box for one group of content, with an optional header row (title left, actions right). */
export function Panel({
  title,
  actions,
  className,
  bodyClassName,
  children,
}: {
  title?: ReactNode;
  actions?: ReactNode;
  className?: string;
  bodyClassName?: string;
  children: ReactNode;
}) {
  return (
    <section className={cn("min-w-0 overflow-hidden rounded-xl border border-input bg-card", className)}>
      {(title || actions) && (
        <header className="flex min-h-11 flex-wrap items-center justify-between gap-2 border-b bg-muted px-4 py-2">
          {title && <h2 className="text-sm font-semibold">{title}</h2>}
          {actions && <div className="ml-auto flex min-w-0 flex-wrap items-center gap-2">{actions}</div>}
        </header>
      )}
      <div className={cn("min-w-0 overflow-x-auto", bodyClassName)}>{children}</div>
    </section>
  );
}
