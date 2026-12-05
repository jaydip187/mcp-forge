import { useState, type ReactNode } from "react";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** A member's `projects`: `null` for every server, else the chosen slugs. */
export function projectsValue(all: boolean, chosen: string[]): string[] | null {
  return all ? null : chosen;
}

function list(xs: string[]): string {
  return xs.length <= 1 ? (xs[0] ?? "") : `${xs.slice(0, -1).join(", ")} and ${xs[xs.length - 1]}`;
}

/** What removing something breaks, said before it happens. */
export function removalWarning(kind: "secret" | "key" | "member", name: string, usedBy: string[]): string {
  switch (kind) {
    case "secret":
      return `${usedBy.length ? `Tools on ${list(usedBy)} stop working until ${name} is set again.` : `No server uses ${name}.`} Its value can't be recovered.`;
    case "key":
      return `Programs using ${name} lose access at once.`;
    case "member":
      return `${name} loses access to this workspace.`;
  }
}

/** A button that asks before doing something that can't be undone. */
export function ConfirmButton({
  label,
  title,
  warning,
  onConfirm,
  children,
}: {
  label: string;
  title: string;
  warning: string;
  onConfirm: () => Promise<void> | void;
  children?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  return (
    <>
      <Button size="sm" variant="ghost" onClick={() => setOpen(true)}>
        {children ?? label}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            <DialogDescription>{warning}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>
              Cancel
            </Button>
            <Button
              variant="destructive"
              disabled={busy}
              onClick={async () => {
                setBusy(true);
                try {
                  await onConfirm();
                  setOpen(false);
                } finally {
                  setBusy(false);
                }
              }}
            >
              {label}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
