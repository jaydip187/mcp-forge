import type { ComponentType, CSSProperties } from "react";

export interface SourceCard {
  href: string;
  title: string;
  description: string;
  icon: ComponentType<{ className?: string }>;
  /** One of the card tones: blue, purple, green, orange, pink, teal, indigo, red, amber. */
  tone: "blue" | "purple" | "green" | "orange" | "pink" | "teal" | "indigo" | "red" | "amber";
}

/** The site's coloured cards, as a choice of where tools come from. */
export function SourceCards({ cards }: { cards: SourceCard[] }) {
  return (
    <ul className="grid gap-3 sm:grid-cols-2">
      {cards.map((c) => (
        <li key={c.href}>
          <a
            href={c.href}
            style={{ "--tone": `var(--tone-${c.tone})` } as CSSProperties}
            className="flex h-full gap-3 rounded-2xl border-2 border-[color-mix(in_srgb,var(--tone)_35%,transparent)] bg-[color-mix(in_srgb,var(--tone)_6%,var(--background))] p-4 text-left outline-none transition-[transform,border-color] hover:-translate-y-0.5 hover:border-(--tone) focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            <span className="grid size-9 shrink-0 place-items-center rounded-lg bg-(--tone) text-white">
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
