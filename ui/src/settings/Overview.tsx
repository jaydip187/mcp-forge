import { DownloadIcon, TriangleAlertIcon } from "lucide-react";

import type { Whoami } from "@/api";
import { CopyBlock } from "@/components/CopyBlock";
import { Panel } from "@/components/Panel";
import { Segmented } from "@/components/Segmented";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { consoleHref } from "@/lib/nav";
import { Prose } from "./ApiReference";
import { LANGS, snippet, type Lang } from "./examples";
import { SCOPES } from "./scopes";
import type { Operation } from "./spec";

const ERRORS: { status: string; means: string; todo: string }[] = [
  { status: "400", means: "The request couldn't be read", todo: "Check that the body is valid JSON and has the right types." },
  { status: "401", means: "The token is missing or doesn't work", todo: "Check the header. The token may have expired, or been regenerated or revoked." },
  { status: "403", means: "The token lacks a permission", todo: "Create a token with the permission listed for the endpoint." },
  { status: "404", means: "There is no such tenant, project or item", todo: "Check the slug or id, and whether the address wants one or the other." },
  { status: "409", means: "It clashes with how things are now", todo: "Read the message: the name may be taken, or the item in use." },
  { status: "422", means: "A value isn't accepted", todo: "`fields` lists every field with a problem and what is wrong." },
  { status: "429", means: "Too many requests", todo: "Wait as long as the `Retry-After` header says, when there is one." },
];

const ERROR_EXAMPLE = JSON.stringify(
  { error: { code: "validation", message: "…", type: "…", fields: [{ field: "slug", message: "…" }] } },
  null,
  2,
);

function download(doc: unknown) {
  const url = URL.createObjectURL(new Blob([JSON.stringify(doc, null, 2)], { type: "application/json" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = "mcp-forge-openapi.json";
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function Overview({
  doc,
  baseUrl,
  operations,
  who,
  lang,
  onLang,
}: {
  /** The API description as the server sent it. */
  doc: unknown;
  baseUrl: string;
  operations: Operation[];
  who: Whoami;
  lang: Lang;
  onLang: (l: Lang) => void;
}) {
  const whoami = operations.find((o) => o.id === "whoami");
  return (
    <div className="space-y-6">
      <Panel
        title="Start here"
        bodyClassName="space-y-5 p-4"
        actions={
          <Button size="sm" variant="outline" onClick={() => download(doc)}>
            <DownloadIcon /> Download API description
          </Button>
        }
      >
        <div className="space-y-2">
          <h3 className="text-sm font-medium">Address</h3>
          <CopyBlock inline code={`${baseUrl}/operator/v1`} label="API address" />
        </div>
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-sm font-medium">First request</h3>
            <Segmented value={lang} options={[...LANGS]} onChange={onLang} label="Example language" />
          </div>
          <p className="max-w-[70ch] text-sm text-muted-foreground">
            <a className="text-foreground underline underline-offset-4" href={consoleHref.settings("tokens")}>
              Create a token
            </a>
            , put it in the environment variable <code className="font-mono text-xs">MCP_FORGE_TOKEN</code>, then ask the API who you are. The curl examples are for
            macOS, Linux and Git Bash.
          </p>
          {whoami && <CopyBlock code={snippet(lang, whoami, baseUrl, {})} label="first request" />}
        </div>
        <p className="max-w-[70ch] text-sm text-muted-foreground">
          The download is an OpenAPI file with every endpoint. Postman, Insomnia and client generators can import it.
        </p>
      </Panel>

      <Alert>
        <TriangleAlertIcon />
        <AlertTitle>A token works on every tenant</AlertTitle>
        <AlertDescription>
          <p>Its permissions limit what it can do, not where. Keep tokens on your own servers. Never give one to a customer or put one in a web page or app.</p>
        </AlertDescription>
      </Alert>

      <Panel title="Ways to sign in">
        <Facts
          rows={[
            ["API token", "For your programs. Send `Authorization: Bearer mcpop_…` with every request. It has only the permissions you give it."],
            ["Dashboard session", "What you are using now. It is only for this dashboard; don't build on its cookie."],
            ["MCP access key", "Starts with `mcpf_`. It opens one project's MCP server for an MCP client. It can't call this API, and an API token can't open an MCP server."],
            ["Bootstrap token", "Set in the server's configuration to get started, with every permission. It isn't in the token list; remove it from the configuration once you have a token or account."],
          ]}
        />
      </Panel>

      <Panel title="When a request fails" bodyClassName="space-y-4 p-4">
        <p className="max-w-[70ch] text-sm text-muted-foreground">
          Every error has the same shape. Use <code className="font-mono text-xs">code</code> in programs and show <code className="font-mono text-xs">message</code> to
          people.
        </p>
        <CopyBlock code={ERROR_EXAMPLE} label="error shape" />
        <dl className="divide-y rounded-lg border text-sm">
          {ERRORS.map((e) => (
            <div key={e.status} className="grid gap-x-4 gap-y-0.5 px-3 py-2.5 sm:grid-cols-[3rem_minmax(0,16rem)_1fr]">
              <dt className="font-mono text-xs leading-5 font-semibold">{e.status}</dt>
              <dd>{e.means}</dd>
              <dd className="text-muted-foreground">
                <Prose text={e.todo} />
              </dd>
            </div>
          ))}
        </dl>
      </Panel>

      <Panel title="Permissions">
        <Facts mono rows={Object.entries(SCOPES).map(([s, text]) => [s, `${text}${who.scopes.includes(s) ? "" : " Your account doesn't have this."}`])} />
      </Panel>
    </div>
  );
}

function Facts({ rows, mono }: { rows: [string, string][]; mono?: boolean }) {
  return (
    <dl className="divide-y text-sm">
      {rows.map(([name, text]) => (
        <div key={name} className="grid gap-x-4 gap-y-1 px-4 py-3 sm:grid-cols-[12rem_1fr]">
          <dt className={mono ? "font-mono text-xs leading-5" : "font-medium"}>{name}</dt>
          <dd className="max-w-[70ch] text-muted-foreground">
            <Prose text={text} />
          </dd>
        </div>
      ))}
    </dl>
  );
}
