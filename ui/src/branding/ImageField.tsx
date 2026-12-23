import { useEffect, useRef, useState, type ReactNode } from "react";

import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type { SavedImage } from "./client";

export interface Shown {
  /** Empty until the browser could read a chosen file. */
  url: string;
  /** Unknown until the browser has read a chosen file. */
  width?: number;
  height?: number;
  size: number;
  name?: string;
}

/** The image a field shows now: the chosen file, else the saved one. */
export function useShown(file: File | null | undefined, saved: SavedImage | null): Shown | null {
  const [chosen, setChosen] = useState<Shown | null>(null);
  useEffect(() => {
    if (!file) return setChosen(null);
    let live = true;
    const base = { url: "", size: file.size, name: file.name };
    setChosen(base);
    // The server refuses more than 1 MiB; don't read a film into the page.
    if (file.size > 4 * 1024 * 1024) return;
    // A data address: the page's rules allow no `blob:` images.
    const reader = new FileReader();
    const img = new Image();
    reader.onload = () => {
      img.src = String(reader.result);
    };
    img.onload = () => live && setChosen({ ...base, url: img.src, width: img.naturalWidth, height: img.naturalHeight });
    reader.readAsDataURL(file);
    return () => {
      live = false;
    };
  }, [file]);
  if (file === null) return null;
  return file ? chosen : saved;
}

function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kib = bytes / 1024;
  return kib < 1024 ? `${Math.round(kib)} KiB` : `${(kib / 1024).toFixed(1)} MiB`;
}

export function ImageField({
  id,
  label,
  hint,
  shown,
  file,
  saved,
  empty,
  emptyText,
  ground,
  error,
  disabled,
  onChange,
}: {
  id: string;
  label: string;
  hint: string;
  shown: Shown | null;
  file: File | null | undefined;
  saved: SavedImage | null;
  /** What stands in when there is no image, and its description. */
  empty: ReactNode;
  emptyText: string;
  /** The colour behind the image, instead of white. */
  ground?: string;
  error?: string;
  disabled?: boolean;
  onChange: (file: File | null | undefined) => void;
}) {
  const input = useRef<HTMLInputElement>(null);
  const facts = shown && [shown.width && `${shown.width} × ${shown.height}`, size(shown.size)].filter(Boolean).join(", ");
  const removing = file === null && saved !== null;
  return (
    <div role="group" aria-labelledby={`${id}-label`} aria-describedby={error ? `${id}-error ${id}-hint` : `${id}-hint`} className="grid min-w-0 gap-1.5">
      <span id={`${id}-label`} className="text-sm font-medium">
        {label}
      </span>
      <div className={cn("flex items-center gap-3.5 rounded-lg border bg-card p-3", error && "border-destructive")}>
        <span className="grid size-15 shrink-0 place-items-center overflow-hidden rounded-md border bg-white p-1" style={{ background: ground }}>
          {shown?.url ? <img src={shown.url} alt="" className="max-h-full max-w-full object-contain" /> : !shown && empty}
        </span>
        <div className="min-w-0 flex-1">
          <p className="text-sm wrap-anywhere">
            {shown ? (
              <>
                {shown.name && <span className="font-medium">{shown.name} </span>}
                <span className="text-muted-foreground">{facts}</span>
              </>
            ) : (
              <span className="font-medium">{removing ? "Removed when you save" : emptyText}</span>
            )}
          </p>
          <div className="mt-1.5 flex flex-wrap gap-1.5">
            <Button type="button" variant="outline" size="sm" disabled={disabled} onClick={() => input.current?.click()}>
              {shown ? "Replace" : "Choose a file"}
              <span className="sr-only">: {label}</span>
            </Button>
            {(file || removing) && (
              <Button type="button" variant="ghost" size="sm" disabled={disabled} onClick={() => onChange(undefined)}>
                Undo<span className="sr-only">: {label}</span>
              </Button>
            )}
            {file === undefined && saved && (
              <Button type="button" variant="ghost" size="sm" disabled={disabled} onClick={() => onChange(null)}>
                Remove<span className="sr-only">: {label}</span>
              </Button>
            )}
          </div>
          <input
            ref={input}
            id={id}
            type="file"
            accept="image/png,image/webp"
            hidden
            onChange={(e) => {
              const f = e.target.files?.[0];
              // So the same file can be chosen again.
              e.target.value = "";
              if (f) onChange(f);
            }}
          />
        </div>
      </div>
      {error && (
        <p id={`${id}-error`} className="text-xs text-destructive" role="alert">
          {error}
        </p>
      )}
      <p id={`${id}-hint`} className="text-xs leading-relaxed text-muted-foreground">
        {hint}
      </p>
    </div>
  );
}
