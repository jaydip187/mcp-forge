import { Input } from "@/components/ui/input";
import { fullUsername } from "@/lib/username";

/** A new username: the name is typed, the tenant after it is fixed. */
export function UsernameField({
  id,
  value,
  slug,
  onChange,
  invalid,
  required,
}: {
  id: string;
  value: string;
  slug: string;
  onChange: (value: string) => void;
  invalid?: boolean;
  required?: boolean;
}) {
  const full = fullUsername(value, slug);
  return (
    <>
      <div className="flex items-center gap-2">
        <Input
          id={id}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          placeholder="a username or email"
          autoComplete="off"
          maxLength={254}
          required={required}
          aria-invalid={invalid}
          aria-describedby={`${id}-saved`}
          className="min-w-0 flex-1"
        />
        {slug && (
          <span className="max-w-[50%] truncate font-mono text-sm text-muted-foreground" title={`-${slug}`}>
            -{slug}
          </span>
        )}
      </div>
      <p id={`${id}-saved`} className="text-xs break-all text-muted-foreground" aria-live="polite">
        {full ? (
          <>
            Will be saved as <span className="font-mono text-foreground">{full}</span>
          </>
        ) : (
          "The tenant's slug is added at the end."
        )}
      </p>
    </>
  );
}
