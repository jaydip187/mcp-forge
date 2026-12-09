import { useState } from "react";
import { toast } from "sonner";

import { CopyBlock } from "@/components/CopyBlock";
import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { client, message, useLoad } from "../context";
import { verifySnippet, type VerifyInfo, type VerifyLang } from "../snippets";
import type { ProjectSummary, SampleAssertion } from "../types";
import { Loaded } from "./common";

const LANGS: { id: VerifyLang; title: string }[] = [
  { id: "node", title: "Node" },
  { id: "python", title: "Python" },
  { id: "go", title: "Go" },
  { id: "rust", title: "Rust" },
  { id: "java", title: "Java" },
];

function Setting({ name, value }: { name: string; value: string }) {
  return (
    <div className="space-y-1">
      <p className="text-xs font-medium text-muted-foreground">{name}</p>
      <CopyBlock code={value} label={name} inline />
    </div>
  );
}

function ToolVerify({ project, v, onSample }: { project: string; v: VerifyInfo; onSample: (s: SampleAssertion) => void }) {
  const [busy, setBusy] = useState(false);
  async function sample() {
    setBusy(true);
    try {
      onSample(
        await client.send<SampleAssertion>(
          "POST",
          `/projects/${encodeURIComponent(project)}/tools/${encodeURIComponent(v.tool)}/sample-assertion`,
        ),
      );
    } catch (e) {
      toast.error(message(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <span className="font-mono">{v.tool}</span>
          {!v.enabled && <Badge variant="outline">Off</Badge>}
        </CardTitle>
        <CardDescription>
          This tool sends a signed identity assertion (ES256 JWT) naming who the call is for. Its upstream should check it like this.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-5">
        <div className="grid gap-3 sm:grid-cols-2">
          <Setting name="JWKS URL" value={v.jwks_url} />
          <Setting name="Issuer" value={v.issuer} />
          <Setting name="Audience" value={v.audience} />
          <Setting name="Header" value={v.header} />
        </div>
        <p className="text-sm text-muted-foreground">
          Each assertion lasts {v.ttl_secs} seconds.{" "}
          {v.header.toLowerCase() === "authorization" ? "It arrives as Authorization: Bearer …." : `It arrives as the raw token in ${v.header}.`}
        </p>
        <div className="space-y-2">
          <p className="text-sm font-medium">Claims</p>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Claim</TableHead>
                <TableHead>Meaning</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {v.claims.map((c) => (
                <TableRow key={c.name}>
                  <TableCell className="font-mono align-top">{c.name}</TableCell>
                  <TableCell className={c.name === "sample" ? "whitespace-normal font-medium" : "whitespace-normal"}>{c.description}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
        <div className="space-y-2">
          <p className="text-sm font-medium">Examples</p>
          <Tabs defaultValue="node">
            <TabsList>
              {LANGS.map((l) => (
                <TabsTrigger key={l.id} value={l.id}>
                  {l.title}
                </TabsTrigger>
              ))}
            </TabsList>
            {LANGS.map((l) => (
              <TabsContent key={l.id} value={l.id}>
                <CopyBlock code={verifySnippet(l.id, v)} label={`${l.title} example`} />
              </TabsContent>
            ))}
          </Tabs>
        </div>
        <div className="flex items-center gap-3">
          <Button variant="outline" onClick={sample} disabled={busy || !v.enabled}>
            Get a sample token
          </Button>
          <p className="text-xs text-muted-foreground">
            {v.enabled ? "A real assertion for you, marked sample: true, to test your upstream's check." : "Turn the tool on to make a sample."}
          </p>
        </div>
      </CardContent>
    </Card>
  );
}

function SampleDialog({ sample, onClose }: { sample: SampleAssertion | null; onClose: () => void }) {
  return (
    <Dialog open={sample !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent
        className="max-w-2xl"
        showCloseButton={false}
        onEscapeKeyDown={(e) => e.preventDefault()}
        onInteractOutside={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>Sample token</DialogTitle>
          <DialogDescription>
            Shown once. Send it in the {sample?.http_header} header to test your upstream. It carries sample: true, which production upstreams must refuse.
          </DialogDescription>
        </DialogHeader>
        {sample && (
          <div className="max-h-[60vh] space-y-3 overflow-y-auto">
            <div className="space-y-1">
              <Label>Token</Label>
              <CopyBlock code={sample.token} label="sample token" />
            </div>
            <div className="space-y-1">
              <Label>Header</Label>
              <CopyBlock code={JSON.stringify(sample.header, null, 2)} label="decoded header" />
            </div>
            <div className="space-y-1">
              <Label>Claims</Label>
              <CopyBlock code={JSON.stringify(sample.claims, null, 2)} label="decoded claims" />
            </div>
          </div>
        )}
        <DialogFooter>
          <Button onClick={onClose}>Done</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** For upstream developers: how to check the identity assertions this workspace's tools send. */
export function Verify() {
  const projects = useLoad<ProjectSummary[]>("/projects");
  const [project, setProject] = useState<string | null>(null);
  const slug = project ?? projects.data?.[0]?.slug ?? null;
  const info = useLoad<VerifyInfo[]>(slug ? `/projects/${encodeURIComponent(slug)}/verify` : null);
  const [sample, setSample] = useState<SampleAssertion | null>(null);
  return (
    <>
      <PageHeader title="Verify" description="For tools that send an identity assertion: what their upstream needs to verify who each call is for." />
      <Loaded data={projects.data} error={projects.error}>
        {(list) => (
          <div className="max-w-xs space-y-2">
            <Label htmlFor="verify-project">Server</Label>
            <Select value={slug ?? undefined} onValueChange={setProject}>
              <SelectTrigger id="verify-project">
                <SelectValue placeholder="No servers" />
              </SelectTrigger>
              <SelectContent>
                {list.map((p) => (
                  <SelectItem key={p.slug} value={p.slug}>
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        )}
      </Loaded>
      {slug && (
        <Loaded data={info.data} error={info.error}>
          {(tools) =>
            tools.length === 0 ? (
              <EmptyState title="No tool here sends an identity assertion" description="Tools whose upstream verifies who is calling appear here." />
            ) : (
              <div className="space-y-4">
                {tools.map((v) => (
                  <ToolVerify key={v.tool} project={slug} v={v} onSample={setSample} />
                ))}
              </div>
            )
          }
        </Loaded>
      )}
      <SampleDialog sample={sample} onClose={() => setSample(null)} />
    </>
  );
}
