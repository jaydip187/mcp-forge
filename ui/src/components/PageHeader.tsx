import type { ReactNode } from "react";
import { ArrowLeftIcon } from "lucide-react";

/** The top of every page: where you are, what this page is for, and its main actions. */
export function PageHeader({
  title,
  description,
  actions,
  back,
  children,
}: {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  back?: { href: string; label: string };
  children?: ReactNode;
}) {
  return (
    <header className="@container/page-heading min-w-0 space-y-4">
      {back && (
        <a
          href={back.href}
          className="-ml-1 inline-flex items-center gap-1.5 rounded-md px-1 text-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
        >
          <ArrowLeftIcon className="size-4" /> {back.label}
        </a>
      )}
      <div className="flex flex-col gap-3 @min-[38rem]/page-heading:flex-row @min-[38rem]/page-heading:flex-wrap @min-[38rem]/page-heading:items-start @min-[38rem]/page-heading:justify-between">
        <div className="min-w-0 space-y-1.5 @min-[38rem]/page-heading:flex-[1_1_20rem]">
          <h1 className="text-[clamp(1.65rem,3vw,2.25rem)] leading-tight font-semibold tracking-tight text-balance wrap-anywhere">{title}</h1>
          {description && <p className="max-w-[62ch] text-sm leading-relaxed text-muted-foreground">{description}</p>}
        </div>
        {actions && <div className="flex min-w-0 max-w-full flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children}
    </header>
  );
}
