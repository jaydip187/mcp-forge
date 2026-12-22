import { ApprovalList } from "@/components/ApprovalCard";
import { PageHeader } from "@/components/PageHeader";
import type { WaitingCall } from "@/lib/approvalList";
import type { ApprovalsSource } from "@/lib/approvals";
import { client, useSession } from "../context";
import { href } from "../routes";

export const portalApprovals: ApprovalsSource = {
  list: () => client.get<WaitingCall[]>("/approvals"),
  answer: (id, approve) => client.send("POST", `/approvals/${encodeURIComponent(id)}/${approve ? "approve" : "deny"}`),
  page: href({ page: "approvals" }),
};

const links = { project: (c: WaitingCall) => href({ page: "server", slug: c.project_slug }) };

export function Approvals() {
  const admin = useSession().role === "admin";
  return (
    <>
      <PageHeader
        title="Approvals"
        description={
          admin
            ? "Calls to tools that need approval wait here, from everyone in this workspace. Approve to run the call, deny to refuse it. Calls nobody answers in time are refused."
            : "Your calls to tools that need approval wait here. Approve to run the call, deny to refuse it. Calls you don't answer in time are refused."
        }
      />
      <ApprovalList
        links={links}
        empty={
          admin
            ? "When an AI app calls a tool that needs approval, the call appears here. Your provider decides which tools need it."
            : "When your AI app calls a tool that needs approval, the call appears here."
        }
      />
    </>
  );
}
