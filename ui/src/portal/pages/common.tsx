import type { ReactNode } from "react";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";

/** Shows `error`, a skeleton while `data` loads, then `children(data)`. */
export function Loaded<T>({
  data,
  error,
  children,
}: {
  data: T | null;
  error: string | null;
  children: (d: T) => ReactNode;
}) {
  if (error)
    return (
      <Alert variant="destructive">
        <AlertDescription>{error}</AlertDescription>
      </Alert>
    );
  if (data === null) return <Skeleton className="h-32 w-full" aria-label="Loading" />;
  return <>{children(data)}</>;
}

export function when(iso: string | null): string {
  if (!iso) return "never";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString();
}
