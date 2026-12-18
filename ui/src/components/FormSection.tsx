import type { ReactNode } from "react";

import { Label } from "@/components/ui/label";

/** A group of form fields: what it's for on the left, the fields on the right (one column on phones). */
export function Section({ title, description, children }: { title: string; description: string; children: ReactNode }) {
  return (
    <section className="@container/form-section min-w-0 border-b pb-6 last:border-b-0">
      <div className="grid min-w-0 gap-4 @min-[48rem]/form-section:grid-cols-[12rem_minmax(0,1fr)] @min-[48rem]/form-section:gap-6">
        <div className="space-y-1">
          <h2 className="text-sm font-semibold">{title}</h2>
          <p className="text-[13px] leading-relaxed text-muted-foreground">{description}</p>
        </div>
        <div className="@container/fields grid min-w-0 gap-5">{children}</div>
      </div>
    </section>
  );
}

export function Field({ id, label, error, hint, children }: { id: string; label: string; error?: string; hint?: string; children: ReactNode }) {
  return (
    <div className="grid min-w-0 gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      {children}
      {error ? (
        <p className="text-xs text-destructive" role="alert">
          {error}
        </p>
      ) : (
        hint && <p className="text-xs leading-relaxed text-muted-foreground">{hint}</p>
      )}
    </div>
  );
}
