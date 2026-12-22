import { ApprovalList, type ApprovalLinks } from "@/components/ApprovalCard";
import { PageHeader } from "@/components/PageHeader";
import type { WaitingCall } from "@/lib/approvalList";
import type { ApprovalsSource } from "@/lib/approvals";
import { consoleHref } from "@/lib/nav";
import { ConsoleError, type ConsoleClient } from "./client";

/** Waiting calls in My projects, the only ones the operator's team answers. */
export function operatorApprovals(client: ConsoleClient): ApprovalsSource {
  const list = () => client.get<WaitingCall[]>("/approvals");
  return {
    // Opening another tenant drops requests in flight; ask again.
    list: () => list().catch((e: unknown) => (e instanceof ConsoleError && e.code === "target_changed" ? list() : Promise.reject(e))),
    answer: (id, approve) => client.send("POST", `/approvals/${encodeURIComponent(id)}/${approve ? "approve" : "deny"}`),
    page: consoleHref.approvals(),
  };
}

/** `home` is the My projects tenant; its projects open only with `canOpen` (tenants:read). */
export function Approvals({ home, canOpen }: { home: string; canOpen: boolean }) {
  const project = (c: WaitingCall) => `${consoleHref.builder(home)}p/${encodeURIComponent(c.project_id)}`;
  const links: ApprovalLinks = canOpen ? { project: (c) => `${project(c)}/calls`, tool: (c) => `${project(c)}/tools/${encodeURIComponent(c.tool_id)}` } : {};
  return (
    <>
      <PageHeader
        title="Approvals"
        description="Agent calls to My projects tools that require approval wait here. Approve to run the call, deny to refuse it. Tenants answer their own calls in their portal."
      />
      <ApprovalList links={links} empty="When an agent calls a tool in My projects that requires approval, the call appears here. Turn approval on in a tool's editor." />
    </>
  );
}
