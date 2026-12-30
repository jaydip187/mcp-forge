import { useEffect, useRef, useState } from "react";

import { PasswordInput } from "@/components/PasswordInput";
import { Segmented } from "@/components/Segmented";
import { Button } from "@/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

import {
  loadNames,
  pickOf,
  setMode,
  setOwner,
  setValue,
  type LoadedNames,
  type OwnerForm,
  type SecretOwner,
} from "./secretOwners";

/**
 * The secret names of one source, loaded while `key` names it (null: not
 * wanted, or no source yet). Another key drops the earlier answer.
 */
export function useSecretNames(key: string | null, load: () => Promise<string[]>, delay = 0) {
  const [state, setState] = useState<(LoadedNames & { key: string }) | null>(null);
  const [tick, setTick] = useState(0);
  const latest = useRef(load);
  latest.current = load;
  const current = key !== null && state?.key === key ? state : null;
  const loaded = !!current?.names;
  useEffect(() => {
    // A source no longer wanted forgets its failure, so it isn't shown while asking again.
    if (key === null) return setState((s) => (s?.error ? null : s));
    if (loaded) return;
    return loadNames(() => latest.current(), (r) => setState({ key, ...r }), delay);
  }, [key, loaded, delay, tick]);
  return {
    names: current?.names ?? null,
    error: current?.error ?? null,
    busy: key !== null && !current,
    /** Forgets what was loaded or failed, so it is asked for again. */
    reload: () => (setState(null), setTick((t) => t + 1)),
  };
}

const MODES = [
  { value: "tenant", label: "Tenant" },
  { value: "operator", label: "Operator" },
  { value: "each", label: "Choose for each" },
] as const;

/** "Who manages the secrets?", and one row per secret unless the tenant does. */
export function SecretOwnerPicker({
  names,
  form,
  onChange,
  onNeedNames,
  busy,
  error,
  canSetValues,
  waiting,
}: {
  names: string[] | null;
  form: OwnerForm;
  onChange: (form: OwnerForm) => void;
  /** Asks for the names again after a failure. */
  onNeedNames: () => void;
  busy: boolean;
  error: string[] | null;
  /** Without the `secrets:write` scope there are no value fields. */
  canSetValues: boolean;
  /** Shown while there is no source to take names from. */
  waiting?: string;
}) {
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium">Who manages the secrets?</span>
        <Segmented
          label="Who manages the secrets?"
          options={[...MODES]}
          value={form.mode}
          onChange={(mode) => onChange(setMode(form, mode))}
        />
      </div>
      {form.mode !== "tenant" && (
        <>
          {error ? (
            <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">
              <div>
                <p>Couldn't get the secret names:</p>
                {error.map((l) => (
                  <p key={l}>{l}</p>
                ))}
              </div>
              <Button type="button" variant="outline" size="sm" onClick={onNeedNames}>
                Try again
              </Button>
            </div>
          ) : busy ? (
            <p role="status" className="text-sm text-muted-foreground">
              Getting the secret names…
            </p>
          ) : names === null ? (
            <p className="text-sm text-muted-foreground">{waiting}</p>
          ) : names.length === 0 ? (
            <p className="text-sm text-muted-foreground">This project uses no secrets now. Ones added later are yours.</p>
          ) : (
            <>
              <ul className="max-h-56 space-y-2 overflow-y-auto p-1">
                {names.map((name) => {
                  const { owner, value } = pickOf(form, name);
                  return (
                    <li key={name} className="grid min-w-0 items-center gap-2 sm:grid-cols-[minmax(0,1fr)_8rem_minmax(0,1fr)]">
                      <span className="break-all font-mono text-xs">{name}</span>
                      {form.mode === "each" ? (
                        <Select value={owner} onValueChange={(v) => onChange(setOwner(form, name, v as SecretOwner))}>
                          <SelectTrigger className="w-full" aria-label={`Who manages ${name}`}>
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem value="tenant">Tenant</SelectItem>
                            <SelectItem value="operator">Operator</SelectItem>
                          </SelectContent>
                        </Select>
                      ) : (
                        <span className="text-sm text-muted-foreground">Operator</span>
                      )}
                      {owner === "operator" && canSetValues && (
                        <PasswordInput
                          aria-label={`Value for ${name}`}
                          what={`value for ${name}`}
                          placeholder="value, optional"
                          autoComplete="new-password"
                          spellCheck={false}
                          value={value}
                          onChange={(e) => onChange(setValue(form, name, e.target.value))}
                        />
                      )}
                    </li>
                  );
                })}
              </ul>
              <p className="text-xs text-muted-foreground">
                {canSetValues ? "Optional. You can set it later on the tenant's page." : "Values are set on the tenant's page by someone allowed to write secrets."}
              </p>
            </>
          )}
        </>
      )}
    </div>
  );
}
