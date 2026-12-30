import { AlertTriangleIcon, ServerIcon } from "lucide-react";

import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Card, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { EmptyState } from "@/components/EmptyState";
import { useLoad, useSession } from "../context";
import { href } from "../routes";
import type { ProjectSummary } from "../types";
import { serverStatus, WAITING } from "../secrets";
import { Loaded } from "./common";

export function Overview() {
  const s = useSession();
  const { data, error } = useLoad<ProjectSummary[]>("/projects");
  const missing = new Set((data ?? []).flatMap((p) => p.missing_secrets));
  return (
    <>
      <PageHeader
        title={s.tenant.name}
        description={
          s.role === "admin"
            ? "Your MCP servers, what they still need, and who can use them."
            : "The MCP servers you can connect to your AI apps."
        }
      />
      {s.role === "admin" && missing.size > 0 && (
        <a href={href({ page: "secrets" })} className="block rounded-lg border border-warning/40 bg-warning/10 p-4 text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <span className="flex items-center gap-2 font-medium">
            <AlertTriangleIcon className="size-4 text-warning" /> Some tools need a secret before they work
          </span>
          <span className="mt-1 block text-muted-foreground">Set {[...missing].join(", ")} on the Secrets page.</span>
        </a>
      )}
      <Loaded data={data} error={error}>
        {(projects) =>
          projects.length === 0 ? (
            <EmptyState
              icon={ServerIcon}
              title="No MCP servers yet"
              description="Your provider hasn't set any up for this workspace, or none are shared with you."
            />
          ) : (
            <div className="grid gap-4 sm:grid-cols-2">
              {projects.map((p) => (
                <a key={p.slug} href={href({ page: "server", slug: p.slug })} className="rounded-lg outline-none focus-visible:ring-2 focus-visible:ring-ring">
                  <Card className="h-full transition-colors hover:bg-accent/40">
                    <CardHeader>
                      <CardTitle className="flex items-center gap-2">
                        {p.name}
                        {serverStatus(p) !== "ready" && (
                          <Badge variant="outline" className="border-warning/50 text-warning">
                            {serverStatus(p) === "setup" ? "Needs setup" : WAITING}
                          </Badge>
                        )}
                      </CardTitle>
                      <CardDescription>
                        {p.enabled_tools} of {p.tools} tools on
                      </CardDescription>
                    </CardHeader>
                  </Card>
                </a>
              ))}
            </div>
          )
        }
      </Loaded>
    </>
  );
}
