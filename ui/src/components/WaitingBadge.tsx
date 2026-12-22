import { SidebarMenuBadge } from "@/components/ui/sidebar";

/** How many calls wait for approval, beside a sidebar link. */
export function WaitingBadge({ count }: { count: number }) {
  if (count === 0) return null;
  return (
    <SidebarMenuBadge className="rounded-full bg-foreground px-1.5 font-semibold text-background peer-hover/menu-button:text-background peer-data-active/menu-button:text-background" aria-label={`${count} waiting`}>
      {count}
    </SidebarMenuBadge>
  );
}
