import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

/** The email of someone being added, with what's wrong or what it's for. */
export function EmailField({
  id,
  value,
  onChange,
  error,
  hint,
  required = true,
  label = "Email",
}: {
  id: string;
  value: string;
  onChange: (v: string) => void;
  error?: string;
  hint?: string;
  required?: boolean;
  label?: string;
}) {
  const note = error ?? hint;
  return (
    <div className="space-y-2">
      <Label htmlFor={id}>{label}</Label>
      <Input
        id={id}
        type="email"
        autoComplete="off"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        required={required}
        aria-invalid={!!error}
        aria-describedby={note ? `${id}-note` : undefined}
      />
      {note && (
        <p key={error ? "error" : "hint"} id={`${id}-note`} role={error ? "alert" : undefined} className={error ? "text-sm text-destructive" : "text-xs text-muted-foreground"}>
          {note}
        </p>
      )}
    </div>
  );
}
