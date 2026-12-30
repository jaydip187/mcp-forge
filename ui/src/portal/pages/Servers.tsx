import { useState } from "react";
import { toast } from "sonner";

import { CopyBlock } from "@/components/CopyBlock";
import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { client, message, useLoad, useSession } from "../context";
import { href } from "../routes";
import { connectSnippets } from "../snippets";
import type { ProjectDetail, ProjectSummary } from "../types";
import { Loaded } from "./common";
import { serverStatus, toolWait, WAITING } from "../secrets";
import { canBuild } from "../selfService";
import { DeleteServer, ImportBundle, NewServer } from "./SelfService";

export function Servers() {
  const session = useSession();
  const { data, error, reload } = useLoad<ProjectSummary[]>("/projects");
  return (
    <>
      <PageHeader
        title="MCP servers"
        description="Open one to connect it to an AI app or choose its tools."
        actions={canBuild(session) ? <NewServer onCreated={reload} /> : undefined}
      />
      <Loaded data={data} error={error}>
        {(projects) => (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Server</TableHead>
                <TableHead>Tools on</TableHead>
                <TableHead>Status</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {projects.map((p) => (
                <TableRow key={p.slug}>
                  <TableCell>
                    <a className="font-medium underline-offset-4 hover:underline" href={href({ page: "server", slug: p.slug })}>
                      {p.name}
                    </a>
                  </TableCell>
                  <TableCell>
                    {p.enabled_tools} / {p.tools}
                  </TableCell>
                  <TableCell>
                    <ServerStatus project={p} />
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </Loaded>
    </>
  );
}

function ServerStatus({ project }: { project: ProjectSummary }) {
  const status = serverStatus(project);
  if (status === "ready") return <Badge variant="secondary">Ready</Badge>;
  return <Badge variant="outline">{status === "setup" ? "Needs setup" : WAITING}</Badge>;
}

export function ServerPage({ slug }: { slug: string }) {
  const s = useSession();
  const { data, error, reload } = useLoad<ProjectDetail>(`/projects/${encodeURIComponent(slug)}`);
  const [busy, setBusy] = useState<string | null>(null);

  async function toggle(tool: string, enabled: boolean) {
    setBusy(tool);
    try {
      await client.send("PATCH", `/projects/${encodeURIComponent(slug)}/tools/${encodeURIComponent(tool)}`, { enabled });
      reload();
    } catch (e) {
      toast.error(message(e));
    } finally {
      setBusy(null);
    }
  }

  return (
    <Loaded data={data} error={error}>
      {(p) => {
        const snippets = connectSnippets(p.slug, p.mcp_url);
        const missing = p.secrets.filter((x) => !x.set);
        return (
          <>
            <PageHeader
              title={p.name}
              back={{ href: href({ page: "servers" }), label: "MCP servers" }}
              description={p.template ? `From template ${p.template.slug}, version ${p.template.version}.` : undefined}
              actions={
                canBuild(s) && !p.template ? (
                  <>
                    <ImportBundle slug={p.slug} onImported={reload} />
                    <DeleteServer slug={p.slug} name={p.name} />
                  </>
                ) : undefined
              }
            />
            <Card>
              <CardHeader>
                <CardTitle>Connect</CardTitle>
                <CardDescription>Add this server to your AI app. It asks you to sign in the first time.</CardDescription>
              </CardHeader>
              <CardContent>
                <Tabs defaultValue={snippets[0]?.id}>
                  <TabsList>
                    {snippets.map((x) => (
                      <TabsTrigger key={x.id} value={x.id}>
                        {x.title}
                      </TabsTrigger>
                    ))}
                  </TabsList>
                  {snippets.map((x) => (
                    <TabsContent key={x.id} value={x.id} className="space-y-2">
                      <p className="text-sm text-muted-foreground">{x.hint}</p>
                      <CopyBlock code={x.code} label={`Copy ${x.title} setup`} />
                    </TabsContent>
                  ))}
                </Tabs>
              </CardContent>
            </Card>
            {missing.length > 0 && (
              <p className="rounded-lg border border-warning/40 bg-warning/10 p-3 text-sm">
                Waiting on {missing.map((m) => m.name).join(", ")}.{" "}
                {s.role === "admin" ? (
                  <a className="underline" href={href({ page: "secrets" })}>
                    Set it on the Secrets page.
                  </a>
                ) : (
                  "Ask an administrator to set it."
                )}
              </p>
            )}
            <section className="space-y-3">
              <h2 className="text-lg font-bold">Tools</h2>
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Tool</TableHead>
                    <TableHead className="w-24 text-right">On</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {p.tools.map((t) => (
                    <TableRow key={t.name}>
                      <TableCell className="whitespace-normal">
                        <div className="flex items-center gap-2 font-mono text-sm">
                          {t.name}
                          {toolWait(t) && <Badge variant="outline">{toolWait(t)}</Badge>}
                        </div>
                        {t.description && <p className="mt-0.5 text-sm text-muted-foreground">{t.description}</p>}
                      </TableCell>
                      <TableCell className="text-right">
                        <Switch
                          checked={t.enabled}
                          disabled={s.role !== "admin" || busy === t.name}
                          onCheckedChange={(v) => toggle(t.name, v)}
                          aria-label={`${t.enabled ? "Turn off" : "Turn on"} ${t.name}`}
                        />
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </section>
          </>
        );
      }}
    </Loaded>
  );
}
