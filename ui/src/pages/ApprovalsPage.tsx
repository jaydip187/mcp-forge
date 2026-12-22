import { ApprovalList } from "@/components/ApprovalCard";
import { PageHeader } from "@/components/PageHeader";
import { href } from "@/lib/router";

const links = {
  tool: (c: { project_id: string; tool_id: string }) => href.tool(c.project_id, c.tool_id),
  project: (c: { project_id: string }) => href.project(c.project_id, "calls"),
};

/** Calls from agents waiting for a person to approve them, across all projects. */
export function ApprovalsPage() {
  return (
    <div className="space-y-6">
      <PageHeader
        title="Approvals"
        description="Agent calls to tools that require approval wait here. Approve to run the call, deny to refuse it. Calls nobody answers in time are refused."
      />
      <ApprovalList links={links} empty="When an agent calls a tool that requires approval, the call appears here. Turn approval on in a tool's editor." />
    </div>
  );
}
