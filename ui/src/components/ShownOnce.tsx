import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { when } from "@/portal/pages/common";

/** Something shown once (a sign-in link or an access key) with a copy button. */
export interface Once {
  title: string;
  label: string;
  value: string;
  expires_at: string | null;
  note: string;
}

/** Shows `once` until Done is pressed; Escape and outside clicks don't close it. */
export function ShownOnce({ once, onClose }: { once: Once | null; onClose: () => void }) {
  return (
    <Dialog open={once !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent
        className="max-w-xl"
        showCloseButton={false}
        onEscapeKeyDown={(e) => e.preventDefault()}
        onInteractOutside={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{once?.title}</DialogTitle>
          <DialogDescription>{once?.note}</DialogDescription>
        </DialogHeader>
        {once && (
          <div className="space-y-2">
            <Label htmlFor="once-value">{once.label}</Label>
            <div className="flex gap-2">
              <Input id="once-value" readOnly className="font-mono text-xs" value={once.value} onFocus={(e) => e.currentTarget.select()} />
              <Button
                variant="outline"
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(once.value);
                    toast.success("Copied");
                  } catch {
                    toast.error("Copy failed, select the text.");
                  }
                }}
              >
                Copy
              </Button>
            </div>
            <p className="text-sm text-muted-foreground">{once.expires_at ? `Expires ${when(once.expires_at)}.` : "Does not expire."}</p>
          </div>
        )}
        <DialogFooter>
          <Button onClick={onClose}>Done</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
