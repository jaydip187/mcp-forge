import { Field } from "@/components/FormSection";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { usePermissions } from "@/lib/permissions";
import type { SqlParam } from "@/types";

/**
 * Who fills a SQL or NoSQL param in: the agent, or the server with the
 * tenant's ID (hosted only). Hidden self-hosted unless a param already has a
 * source, so an imported bundle still shows it.
 */
export function ParamSourceField({ id, param, onChange }: { id: string; param: SqlParam; onChange: (patch: Partial<SqlParam>) => void }) {
  const { operator } = usePermissions();
  if (!operator && !param.source) return null;
  return (
    <Field
      id={id}
      label="Filled by"
      hint={
        param.source === "tenant_id"
          ? "The server puts the tenant's ID here (set on the tenant in the console). The agent never sees or sets it."
          : undefined
      }
    >
      <Select
        value={param.source ?? "agent"}
        onValueChange={(v) => onChange(v === "tenant_id" ? { source: "tenant_id", required: true, description: null } : { source: null })}
      >
        <SelectTrigger id={id} className="w-full sm:w-64">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="agent">The agent</SelectItem>
          <SelectItem value="tenant_id">The tenant's ID</SelectItem>
        </SelectContent>
      </Select>
    </Field>
  );
}
