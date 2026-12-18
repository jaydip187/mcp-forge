import type { ComponentType } from "react";

export interface SourceCard {
  href: string;
  title: string;
  description: string;
  icon: ComponentType<{ className?: string }>;
}

/** Source choices within the available panel width. */
export function SourceCards({ cards }: { cards: SourceCard[] }) {
  return (
    <ul className="grid gap-3 grid-cols-[repeat(auto-fit,minmax(min(100%,15rem),1fr))]">
      {cards.map((c) => (
        <li key={c.href}>
          <a
            href={c.href}
            className="group flex h-full items-start gap-3 rounded-xl border border-input bg-background p-4 text-left outline-none transition-colors hover:border-brand/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-brand-tint text-brand motion-safe:transition-transform motion-safe:group-hover:scale-105">
              <c.icon className="size-4.5" />
            </span>
            <span className="min-w-0">
              <span className="block text-sm font-semibold">{c.title}</span>
              <span className="mt-0.5 block text-[13px] leading-relaxed text-muted-foreground">{c.description}</span>
            </span>
          </a>
        </li>
      ))}
    </ul>
  );
}
