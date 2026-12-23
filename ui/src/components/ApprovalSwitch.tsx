import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { useFeatures } from "@/lib/permissions";

/** The "Require approval" switch of the tool editors. */
export function ApprovalSwitch({ id, checked, onChange }: { id: string; checked: boolean; onChange: (v: boolean) => void }) {
  // Hosted: a tenant answers in its portal, the operator's team in the dashboard for My projects.
  const { approvals } = useFeatures();
  return (
    <div className="flex items-start gap-2">
      <Switch id={id} checked={checked} onCheckedChange={onChange} className="mt-0.5" />
      <div className="grid gap-0.5">
        <Label htmlFor={id}>Require approval</Label>
        <p className="text-xs text-muted-foreground">
          {approvals
            ? "Agent calls wait until a person approves them, in the dashboard under Approvals, or in the agent's app when it can ask."
            : "Agent calls wait until a person approves them on the Approvals page (the tenant's portal, or this dashboard for My projects) or in the agent's app when it can ask."}{" "}
          Test console runs don't wait.
        </p>
      </div>
    </div>
  );
}
