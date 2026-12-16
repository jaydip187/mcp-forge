import type { ComponentType, ReactNode } from "react";

import { Logo } from "@/components/Logo";
import { ThemeToggle } from "@/components/ThemeToggle";
import { Separator } from "@/components/ui/separator";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarProvider,
  SidebarTrigger,
  useSidebar,
} from "@/components/ui/sidebar";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";

export interface ShellNav {
  id: string;
  label: string;
  href: string;
  icon: ComponentType<{ className?: string }>;
}

function Nav({ items, active }: { items: ShellNav[]; active: string }) {
  const { setOpenMobile } = useSidebar();
  return (
    <SidebarMenu>
      {items.map((n) => (
        <SidebarMenuItem key={n.id}>
          <SidebarMenuButton asChild isActive={n.id === active}>
            <a href={n.href} onClick={() => setOpenMobile(false)}>
              <n.icon />
              <span>{n.label}</span>
            </a>
          </SidebarMenuButton>
        </SidebarMenuItem>
      ))}
    </SidebarMenu>
  );
}

/**
 * The tenant portal's frame: sidebar, top bar, page. The operator console
 * is the main app in operator mode and uses the builder's frame (App.tsx).
 */
export function Shell({
  title,
  logo,
  subtitle,
  nav,
  active,
  footer,
  children,
}: {
  title: string;
  /** A tenant logo URL shown instead of the mcp-forge mark. */
  logo?: string;
  subtitle?: string;
  nav: ShellNav[];
  active: string;
  footer?: ReactNode;
  children: ReactNode;
}) {
  return (
    <TooltipProvider>
      <SidebarProvider>
        <Sidebar>
          <SidebarHeader className="px-3 pt-3.5 pb-2">
            <a href="#/" className="flex min-w-0 items-center gap-2.5 rounded-md px-1 py-1 outline-none focus-visible:ring-2 focus-visible:ring-ring">
              {logo ? <img src={logo} alt="" className="size-7 shrink-0 object-contain" /> : <Logo className="size-7 shrink-0" />}
              <span className="min-w-0">
                <span className="block truncate text-sm font-semibold tracking-tight">{title}</span>
                {subtitle && <span className="block truncate font-mono text-[11px] text-faint">{subtitle}</span>}
              </span>
            </a>
          </SidebarHeader>
          <SidebarContent>
            <SidebarGroup>
              <Nav items={nav} active={active} />
            </SidebarGroup>
          </SidebarContent>
          {footer && <SidebarFooter className="border-t border-sidebar-border">{footer}</SidebarFooter>}
        </Sidebar>
        <SidebarInset>
          <header className="sticky top-0 z-10 flex h-13 items-center gap-2 border-b bg-background/85 px-3 backdrop-blur sm:px-5">
            <SidebarTrigger className="-ml-1 min-[900px]:hidden" />
            <Separator orientation="vertical" className="mr-1 data-vertical:self-center data-vertical:h-4 min-[900px]:hidden" />
            <span className="min-w-0 flex-1 truncate text-sm font-medium">{nav.find((n) => n.id === active)?.label}</span>
            <ThemeToggle />
          </header>
          <main className="mx-auto w-full max-w-[1400px] space-y-8 px-[18px] pt-6 pb-16 md:px-10 md:pt-8">{children}</main>
        </SidebarInset>
        <Toaster />
      </SidebarProvider>
    </TooltipProvider>
  );
}

/** A full-page message (loading, errors). */
export function Centered({ children }: { children: ReactNode }) {
  return <div className="grid min-h-svh place-items-center p-6 text-center text-sm text-muted-foreground">{children}</div>;
}
