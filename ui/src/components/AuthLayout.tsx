import { useLayoutEffect, type ReactNode } from "react";

import { Logo } from "@/components/Logo";
import heroStack from "@/components/auth/hero-stack.png";
import { signInPicture, useBrand } from "@/lib/brand";
import { holdLight } from "@/lib/theme";
import { cn } from "@/lib/utils";

/** A short title and one or two sentences, in the coloured panel. */
export type AuthHelp = { title: string; text: ReactNode };

/** The frame of every sign-in page: the form, and a panel with a picture
 * and help. Always light. The server's own pages (`pages.rs`) look the same. */
export function AuthLayout({ title, description, help, children }: { title: string; description?: ReactNode; help: AuthHelp[]; children?: ReactNode }) {
  useLayoutEffect(holdLight, []);
  const look = useBrand();
  const { name, primary } = look;
  const picture = signInPicture(look, heroStack);
  return (
    <div className="flex min-h-svh flex-col bg-background text-[15px] text-foreground min-[760px]:grid min-[760px]:grid-cols-2">
      <main className="flex min-w-0 flex-1 flex-col px-5 pt-[26px] pb-[22px] min-[760px]:px-[clamp(20px,5vw,72px)] min-[760px]:pt-8 min-[760px]:pb-7">
        <p className="flex items-center gap-2.5 font-semibold tracking-tight">
          <Logo className="size-[30px]" />
          <span className="min-w-0 [overflow-wrap:anywhere]">{name}</span>
        </p>
        <div className="w-full pt-[30px] pb-[26px] min-[760px]:my-auto min-[760px]:max-w-[400px] min-[760px]:py-[26px]">
          <h1 className="text-2xl leading-[1.15] font-semibold tracking-[-0.03em] text-balance [overflow-wrap:anywhere] min-[760px]:text-[28px]">{title}</h1>
          {description && <p className="mt-2 text-muted-foreground [overflow-wrap:anywhere]">{description}</p>}
          <div className="mt-[22px] [&_[data-slot=button]]:h-11 [&_[data-slot=button]]:text-[15px] [&_input]:h-11 [&_input]:bg-white [&_input]:text-[15px] [&_input:focus-visible]:outline-solid">{children}</div>
        </div>
      </main>
      <aside className="flex min-w-0 flex-col bg-brand-tint px-5 py-[18px] min-[760px]:px-[clamp(20px,3vw,40px)] min-[760px]:py-7">
        <div className="hidden min-h-0 flex-1 place-items-center min-[760px]:grid">
          {picture && <img src={picture} alt="" className="h-auto max-h-[60vh] w-full max-w-[310px] object-contain" />}
        </div>
        <div className={cn("grid gap-x-[22px] gap-y-2.5 text-[12.5px] leading-[1.45] min-[760px]:grid-cols-2 min-[760px]:pt-5", !primary && "text-[#5b3421]")}>
          {help.map((h) => (
            <div key={h.title} className="min-w-0 [overflow-wrap:anywhere] [&_a]:text-brand [&_a]:underline [&_a]:underline-offset-2">
              <p className="font-semibold text-foreground">{h.title}</p>
              <p>{h.text}</p>
            </div>
          ))}
        </div>
      </aside>
    </div>
  );
}

/** Things to do, one under the other. */
export function AuthSteps({ steps }: { steps: { title: string; text?: ReactNode }[] }) {
  return (
    <ul className="mb-[22px]">
      {steps.map((s) => (
        <li key={s.title} className="border-t py-3 text-muted-foreground">
          <span className="block font-semibold text-foreground">{s.title}</span>
          {s.text}
        </li>
      ))}
    </ul>
  );
}
