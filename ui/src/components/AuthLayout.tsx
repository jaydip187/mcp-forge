import type { ReactNode } from "react";
import { ServerIcon } from "lucide-react";

import { Logo } from "@/components/Logo";
import { ThemeToggle } from "@/components/ThemeToggle";
import heroStack from "@/components/auth/hero-stack.png";

export function AuthLayout({ title, description, children }: { title: string; description: ReactNode; children: ReactNode }) {
  return (
    <div className="flex min-h-svh flex-col bg-background">
      <header className="border-b bg-sidebar">
        <div className="mx-auto flex h-16 w-full max-w-[36rem] items-center gap-3 px-4 sm:px-8 min-[960px]:max-w-6xl">
          <div className="flex shrink-0 items-center gap-2.5">
            <Logo className="size-8" />
            <span className="font-semibold tracking-tight">mcp-forge</span>
          </div>
          <div className="ml-auto flex min-w-0 items-center gap-2 border-r pr-3 text-faint">
            <ServerIcon className="hidden size-3.5 shrink-0 sm:block" aria-hidden="true" />
            <span className="truncate font-mono text-[11px]" title={window.location.host}>{window.location.host}</span>
          </div>
          <ThemeToggle />
        </div>
      </header>
      <main className="mx-auto flex w-full max-w-[36rem] flex-1 items-start px-4 py-8 sm:px-8 sm:py-12 md:items-center min-[960px]:max-w-6xl">
        <div className="grid w-full overflow-hidden rounded-2xl border border-input bg-card min-[960px]:grid-cols-[minmax(0,0.92fr)_minmax(0,1.08fr)]">
          <section aria-labelledby="auth-heading" className="min-[960px]:col-start-1 min-[960px]:row-start-1 flex min-w-0 flex-col justify-center p-6 sm:p-10 lg:p-12">
            <h1 id="auth-heading" className="text-[clamp(2.1rem,4vw,3.25rem)] leading-[1.03] font-semibold tracking-[-0.055em]">{title}</h1>
            <p className="mt-3 max-w-[42ch] text-sm leading-relaxed text-muted-foreground">{description}</p>
            <div className="mt-7 [&_input]:h-11 [&_button[type=submit]]:h-11">{children}</div>
          </section>
          <div className="dot-texture row-start-1 grid place-items-center border-b bg-background p-3 min-[960px]:col-start-2 min-[960px]:border-b-0 min-[960px]:border-l min-[960px]:p-10">
            <img
              src={heroStack}
              alt="mcp-forge connects an AI agent to the GitHub API."
              className="h-24 w-auto max-w-full object-contain min-[960px]:h-auto min-[960px]:w-full min-[960px]:max-w-80"
            />
          </div>
        </div>
      </main>
    </div>
  );
}
