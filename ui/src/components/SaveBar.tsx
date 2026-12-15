import { Button } from "@/components/ui/button";

/** Sticks to the bottom of an editor while there are unsaved changes. */
export function SaveBar({
  dirty,
  saving,
  onDiscard,
  onSave,
  saveLabel = "Save",
}: {
  dirty: boolean;
  saving: boolean;
  onDiscard: () => void;
  onSave: () => void;
  saveLabel?: string;
}) {
  if (!dirty) return null;
  return (
    <div className="sticky bottom-0 z-10 -mx-[18px] mt-8 flex items-center justify-between gap-3 border-t bg-background/90 px-[18px] py-3 backdrop-blur md:-mx-10 md:px-10">
      <p className="flex items-center gap-2 text-sm text-muted-foreground">
        <span className="size-1.5 rounded-full bg-warning" aria-hidden="true" />
        Unsaved changes
      </p>
      <div className="flex gap-2">
        <Button type="button" variant="outline" onClick={onDiscard} disabled={saving}>
          Discard
        </Button>
        <Button type="button" onClick={onSave} disabled={saving}>
          {saving ? "Saving…" : saveLabel}
        </Button>
      </div>
    </div>
  );
}
