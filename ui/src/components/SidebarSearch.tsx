import { useEffect, useRef } from "react";
import { SearchIcon } from "lucide-react";

/** The projects whose name contains `q`, ignoring case and surrounding spaces. */
export function filterProjects<T extends { name: string }>(items: T[], q: string): T[] {
  const needle = q.trim().toLowerCase();
  if (!needle) return items;
  return items.filter((p) => p.name.toLowerCase().includes(needle));
}

/** Filters the sidebar's project list; Ctrl/Cmd+K focuses it. */
export function SidebarSearch({ value, onChange }: { value: string; onChange: (v: string) => void }) {
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        ref.current?.focus();
      }
    };
    window.addEventListener("keydown", on);
    return () => window.removeEventListener("keydown", on);
  }, []);
  return (
    <label className="flex h-8 items-center gap-2 rounded-md border border-input bg-background px-2.5 text-sm text-muted-foreground focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-ring">
      <SearchIcon className="size-3.5 shrink-0" aria-hidden="true" />
      <input
        ref={ref}
        type="search"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => e.key === "Escape" && onChange("")}
        placeholder="Search projects"
        aria-label="Search projects"
        className="min-w-0 flex-1 bg-transparent text-foreground outline-none placeholder:text-faint"
      />
      <kbd className="hidden rounded border border-border px-1 font-mono text-[10px] text-faint sm:inline">Ctrl K</kbd>
    </label>
  );
}
