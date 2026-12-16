import { useRef } from "react";

import { cn } from "@/lib/utils";

export interface SegmentedOption<T extends string> {
  value: T;
  label?: string;
  count?: number;
}

/** The option an arrow key moves to, wrapping at either end; other keys keep `current`. */
export function nextValue<T extends string>(options: readonly { value: T }[], current: T, key: string): T {
  const step = key === "ArrowRight" ? 1 : key === "ArrowLeft" ? -1 : 0;
  if (!step || options.length === 0) return current;
  const i = options.findIndex((o) => o.value === current);
  return options[(i + step + options.length) % options.length]!.value;
}

/** A small filter switch (All / Enabled / Needs approval): one choice, arrow keys move it. */
export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
  className,
}: {
  value: T;
  options: SegmentedOption<T>[];
  onChange: (v: T) => void;
  /** Accessible name of the group. */
  label: string;
  className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  return (
    <div
      ref={ref}
      role="radiogroup"
      aria-label={label}
      className={cn("inline-flex h-8 items-center gap-0.5 rounded-md border border-input bg-muted p-0.5", className)}
      onKeyDown={(e) => {
        const next = nextValue(options, value, e.key);
        if (next === value) return;
        e.preventDefault();
        onChange(next);
        ref.current?.querySelector<HTMLButtonElement>(`[data-value="${CSS.escape(next)}"]`)?.focus();
      }}
    >
      {options.map((o) => {
        const on = o.value === value;
        return (
          <button
            key={o.value}
            type="button"
            role="radio"
            aria-checked={on}
            data-value={o.value}
            tabIndex={on ? 0 : -1}
            onClick={() => onChange(o.value)}
            className={cn(
              "inline-flex h-full shrink-0 items-center gap-1.5 whitespace-nowrap rounded-[5px] px-2.5 text-xs font-medium text-muted-foreground outline-none hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring",
              on && "bg-background text-foreground shadow-[0_0_0_1px_var(--input)]",
            )}
          >
            {o.label ?? o.value}
            {o.count !== undefined && <span className="font-mono text-[10.5px] text-faint tabular-nums">{o.count}</span>}
          </button>
        );
      })}
    </div>
  );
}
