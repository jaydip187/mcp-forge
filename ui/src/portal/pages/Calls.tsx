import { useState } from "react";

import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { projectLabel } from "@/lib/projectPick";
import { useLoad } from "../context";
import type { CallEntry, ProjectSummary } from "../types";
import { Loaded, when } from "./common";

const STATUS: Record<string, string> = { ok: "OK", error: "Failed", unknown_tool: "Unknown tool", not_approved: "Not approved", limited: "Limited" };

export function Calls() {
  const projects = useLoad<ProjectSummary[]>("/projects");
  const [project, setProject] = useState<string | null>(null);
  const [status, setStatus] = useState("all");
  const slug = project ?? projects.data?.[0]?.slug ?? null;
  const query = slug ? `/calls?project=${encodeURIComponent(slug)}&limit=100${status === "all" ? "" : `&status=${status}`}` : null;
  const calls = useLoad<CallEntry[]>(query);
  return (
    <>
      <PageHeader title="Calls" description="The latest tool calls AI apps made to your servers." />
      <div className="flex flex-wrap gap-4">
        <Loaded data={projects.data} error={projects.error}>
          {(list) => (
            <div className="w-56 space-y-2">
              <Label htmlFor="calls-project">Server</Label>
              <Select value={slug ?? undefined} onValueChange={setProject}>
                <SelectTrigger id="calls-project">
                  <SelectValue placeholder="No servers" />
                </SelectTrigger>
                <SelectContent>
                  {list.map((p) => (
                    <SelectItem key={p.slug} value={p.slug}>
                      {projectLabel(p, list)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          )}
        </Loaded>
        <div className="w-40 space-y-2">
          <Label htmlFor="calls-status">Status</Label>
          <Select value={status} onValueChange={setStatus}>
            <SelectTrigger id="calls-status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">All</SelectItem>
              <SelectItem value="ok">OK</SelectItem>
              <SelectItem value="error">Failed</SelectItem>
              <SelectItem value="unknown_tool">Unknown tool</SelectItem>
              <SelectItem value="not_approved">Not approved</SelectItem>
              <SelectItem value="limited">Limited</SelectItem>
            </SelectContent>
          </Select>
        </div>
      </div>
      {slug && (
        <Loaded data={calls.data} error={calls.error}>
          {(list) =>
            list.length === 0 ? (
              <p className="text-sm text-muted-foreground">No calls yet.</p>
            ) : (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>When</TableHead>
                    <TableHead>Tool</TableHead>
                    <TableHead>App</TableHead>
                    <TableHead>Status</TableHead>
                    <TableHead className="text-right">Took</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {list.map((c) => (
                    <TableRow key={c.id}>
                      <TableCell>{when(c.ts)}</TableCell>
                      <TableCell className="font-mono">{c.tool_name}</TableCell>
                      <TableCell>{c.client ?? c.api_key ?? "—"}</TableCell>
                      <TableCell title={c.error ?? undefined}>
                        <Badge variant={c.status === "ok" ? "secondary" : "destructive"}>{STATUS[c.status] ?? c.status}</Badge>
                      </TableCell>
                      <TableCell className="text-right">{c.duration_ms} ms</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )
          }
        </Loaded>
      )}
    </>
  );
}
