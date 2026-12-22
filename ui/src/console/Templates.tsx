import { useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { NotFoundPage } from "@/components/NotFoundPage";
import { useMissingPage, useRememberPage } from "@/lib/missingPage";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Textarea } from "@/components/ui/textarea";
import { Loaded, when } from "@/portal/pages/common";
import type { ConsoleClient } from "./client";
import { errText, useOp } from "./useOp";
import { stageLine, type RolloutStage } from "./stage";

interface Template {
  id: string;
  slug: string;
  name: string;
  description: string | null;
  rollout: string;
}

interface Version {
  version: number;
  status: "draft" | "published" | string;
  label: string | null;
  changelog: string | null;
  created_at: string;
  published_at: string | null;
}

export function Templates({ client }: { client: ConsoleClient }) {
  const { data, error } = useOp<Template[]>(client, "/templates");
  return (
    <>
      <PageHeader title="Templates" description="MCP servers you offer to tenants. Publishing a version rolls it out per the template's rollout setting." />
      <Loaded data={data} error={error}>
        {(list) => (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Template</TableHead>
                <TableHead>Slug</TableHead>
                <TableHead>Rollout</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {list.map((t) => (
                <TableRow key={t.id}>
                  <TableCell>
                    <a className="font-medium underline-offset-4 hover:underline" href={`#/templates/${encodeURIComponent(t.slug)}`}>
                      {t.name}
                    </a>
                  </TableCell>
                  <TableCell className="font-mono">{t.slug}</TableCell>
                  <TableCell>{t.rollout}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </Loaded>
    </>
  );
}

export function TemplatePage({ client, slug }: { client: ConsoleClient; slug: string }) {
  const base = `/templates/${encodeURIComponent(slug)}`;
  const t = useOp<Template>(client, base);
  const versions = useOp<Version[]>(client, `${base}/versions`);
  const rollout = useOp<{ latest: number | null; instances: Record<string, number>; running: boolean; stage: RolloutStage | null }>(client, `${base}/rollout`);
  const [doc, setDoc] = useState("");
  const [label, setLabel] = useState("");
  useRememberPage(!!t.data && !t.error);
  if (useMissingPage(t.status)) return <NotFoundPage />;

  async function run(method: "POST" | "DELETE", path: string, body?: unknown, done?: string) {
    try {
      await client.send(method, path, body);
      if (done) toast.success(done);
      versions.reload();
      rollout.reload();
      return true;
    } catch (e) {
      toast.error(errText(e));
      return false;
    }
  }

  return (
    <Loaded data={t.data} error={t.error}>
      {(tpl) => (
        <>
          <PageHeader title={tpl.name} back={{ href: "#/templates", label: "Templates" }} description={tpl.description ?? `Rollout: ${tpl.rollout}`} />
          <Loaded data={rollout.data} error={rollout.error}>
            {(r) => (
              <p className="text-sm">
                Latest published: <strong>{r.latest ?? "none"}</strong>
                {" · "}
                {Object.entries(r.instances)
                  .map(([v, n]) => `${n} on v${v}`)
                  .join(", ") || "no instances"}
                {r.running && (
                  <Badge variant="outline" className="ml-2">
                    Rolling out
                  </Badge>
                )}
                {r.stage && (
                  <span className="mt-2 flex items-center gap-3">
                    <span className="text-muted-foreground">{stageLine(r.stage)}</span>
                    {r.stage.phase === "canary" && r.latest !== null && (
                      <Button size="sm" onClick={() => run("POST", `${base}/rollout/promote`, undefined, `v${r.latest} promoted to everyone`)}>
                        Promote
                      </Button>
                    )}
                  </span>
                )}
              </p>
            )}
          </Loaded>
          <section className="space-y-2">
            <h2 className="text-lg font-bold">Versions</h2>
            <Loaded data={versions.data} error={versions.error}>
              {(list) => (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Version</TableHead>
                      <TableHead>Status</TableHead>
                      <TableHead>Label</TableHead>
                      <TableHead>Published</TableHead>
                      <TableHead className="text-right">Actions</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {list.map((v) => (
                      <TableRow key={v.version}>
                        <TableCell>v{v.version}</TableCell>
                        <TableCell>
                          <Badge variant={v.status === "published" ? "secondary" : "outline"}>{v.status}</Badge>
                        </TableCell>
                        <TableCell>{v.label ?? "—"}</TableCell>
                        <TableCell>{v.published_at ? when(v.published_at) : "—"}</TableCell>
                        <TableCell className="space-x-2 text-right">
                          {v.status === "draft" && (
                            <>
                              <Button size="sm" onClick={() => run("POST", `${base}/versions/${v.version}/publish`, undefined, `v${v.version} published`)}>
                                Publish
                              </Button>
                              <Button size="sm" variant="ghost" onClick={() => run("DELETE", `${base}/versions/${v.version}`)}>
                                Delete draft
                              </Button>
                            </>
                          )}
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </Loaded>
          </section>
          <Card>
            <CardHeader>
              <CardTitle>New draft</CardTitle>
              <CardDescription>Paste the template document. It's checked now and can be published later.</CardDescription>
            </CardHeader>
            <CardContent className="space-y-3">
              <div className="space-y-2">
                <Label htmlFor="v-label">Label</Label>
                <Input id="v-label" value={label} onChange={(e) => setLabel(e.target.value)} />
              </div>
              <Textarea className="min-h-56 font-mono text-xs" value={doc} onChange={(e) => setDoc(e.target.value)} aria-label="Template document" />
              <Button
                disabled={!doc.trim()}
                onClick={async () => {
                  if (await run("POST", `${base}/versions`, { document: doc, label: label || null }, "Draft added")) {
                    setDoc("");
                    setLabel("");
                  }
                }}
              >
                Add draft
              </Button>
            </CardContent>
          </Card>
        </>
      )}
    </Loaded>
  );
}
