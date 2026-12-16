import type { ReactNode } from "react";

import { Logo } from "@/components/Logo";
import { FlowPanel } from "@/components/auth/FlowPanel";

/** Sign-in and first-run screens: the form on the left, how calls flow on the right (hidden on phones). */
export function AuthLayout({ title, description, children }: { title: string; description: ReactNode; children: ReactNode }) {
  return (
    <main className="grid min-h-svh bg-background min-[900px]:grid-cols-[minmax(0,1fr)_minmax(0,1.15fr)]">
      <section className="flex flex-col px-6 py-8 sm:px-10">
        <div className="flex items-center gap-2.5">
          <Logo className="size-7" />
          <span className="text-sm font-semibold tracking-tight">mcp-forge</span>
        </div>
        <div className="mx-auto my-auto w-full max-w-[360px] py-10">
          <h1 className="font-serif text-4xl font-normal tracking-tight">{title}</h1>
          <p className="mt-2 text-sm leading-relaxed text-muted-foreground">{description}</p>
          <div className="mt-8">{children}</div>
        </div>
        <p className="font-mono text-[11px] text-faint">{window.location.host}</p>
      </section>
      <FlowPanel />
    </main>
  );
}
