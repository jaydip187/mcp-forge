import { ExternalLinkIcon } from "lucide-react";

import { CopyBlock } from "@/components/CopyBlock";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type { verifyInfoFor } from "@/lib/authKinds";
import { VERIFY_LANGS, verifySnippet } from "@/lib/verify";

function Setting({ name, value }: { name: string; value: string }) {
  return (
    <div className="space-y-1">
      <p className="text-xs font-medium text-muted-foreground">{name}</p>
      <CopyBlock code={value} label={name} inline />
    </div>
  );
}

/** For the upstream's developers: how to check the identity assertions this config sends. */
export function IdentityVerify({ v, verifyUrl }: { v: ReturnType<typeof verifyInfoFor>; verifyUrl: string }) {
  return (
    <details className="mt-3 w-full rounded-lg border bg-muted/30 px-3 py-2 text-sm">
      <summary className="cursor-pointer font-medium">How to verify</summary>
      <div className="mt-3 space-y-4">
        <p className="text-muted-foreground">
          Each call carries a signed JWT (ES256) naming who it is for.{" "}
          {v.header.toLowerCase() === "authorization"
            ? "It arrives as Authorization: Bearer <token>."
            : `It arrives as the raw token in ${v.header}, with the secret as Authorization: Bearer <secret>.`}{" "}
          It expires after {v.ttl_secs} seconds. Your API should check the signature against the JWKS, then iss, aud and exp,
          and refuse any token with sample: true.
        </p>
        <div className="grid gap-3 sm:grid-cols-2">
          <Setting name="JWKS URL" value={v.jwks_url} />
          <Setting name="Issuer" value={v.issuer} />
          <Setting name="Audience" value={v.audience} />
          <Setting name="Header" value={v.header} />
        </div>
        <p className="text-muted-foreground">
          {v.tools.length ? (
            <>
              Used by: <span className="font-mono">{v.tools.join(", ")}</span>
            </>
          ) : (
            "No tools use this yet."
          )}
        </p>
        <div className="space-y-2">
          <p className="font-medium">Claims</p>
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
                  <TableCell className="align-top font-mono">{c.name}</TableCell>
                  <TableCell className={c.name === "sample" ? "whitespace-normal font-medium" : "whitespace-normal"}>{c.description}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
        <div className="space-y-2">
          <p className="font-medium">Examples</p>
          <Tabs defaultValue="node">
            <TabsList>
              {VERIFY_LANGS.map((l) => (
                <TabsTrigger key={l.id} value={l.id}>
                  {l.title}
                </TabsTrigger>
              ))}
            </TabsList>
            {VERIFY_LANGS.map((l) => (
              <TabsContent key={l.id} value={l.id}>
                <CopyBlock code={verifySnippet(l.id, v)} label={`${l.title} example`} />
              </TabsContent>
            ))}
          </Tabs>
        </div>
        <a className="inline-flex items-center gap-1 underline" href={verifyUrl} target="_blank" rel="noreferrer">
          Get a sample token on the portal's Verify page <ExternalLinkIcon className="size-3.5" />
        </a>
        <p className="text-xs text-muted-foreground">Sample tokens are made for a signed-in tenant admin, so they come from the portal.</p>
      </div>
    </details>
  );
}
