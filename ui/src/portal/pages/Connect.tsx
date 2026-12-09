import { CopyBlock } from "@/components/CopyBlock";
import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useLoad } from "../context";
import { href } from "../routes";
import { connectSnippet, connectSnippets, KEY_PLACEHOLDER, type ConnectKind } from "../snippets";
import type { ConnectEntry } from "../types";
import { Loaded } from "./common";

const METHOD_LABEL: Record<ConnectEntry["methods"][number], string> = {
  oauth: "Sign-in (OAuth)",
  external_jwt: "External tokens",
  api_key: "Access keys",
};

const KEY_SNIPPETS: { kind: ConnectKind; title: string; hint: string }[] = [
  { kind: "curl", title: "curl", hint: "Lists the server's tools: a quick check that the key works." },
  { kind: "claude-desktop", title: "Claude Desktop", hint: "In claude_desktop_config.json; needs Node.js for mcp-remote." },
  { kind: "generic-json", title: "Generic JSON", hint: "For clients that read an mcpServers file and send headers." },
];

function ProjectConnect({ entry }: { entry: ConnectEntry }) {
  const keys = entry.methods.includes("api_key");
  const signIn = entry.methods.includes("oauth");
  return (
    <Card>
      <CardHeader>
        <CardTitle>{entry.name}</CardTitle>
        <CardDescription className="flex flex-wrap items-center gap-2">
          {entry.methods.length === 0 ? (
            <span>No method is on, so nothing can connect. Turn one on in Access.</span>
          ) : (
            entry.methods.map((m) => (
              <Badge key={m} variant="secondary">
                {METHOD_LABEL[m]}
              </Badge>
            ))
          )}
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-4">
        <div className="space-y-1.5">
          <p className="text-sm font-medium">Endpoint</p>
          <CopyBlock code={entry.endpoint} label={`${entry.name} endpoint`} inline />
        </div>
        {keys && (
          <div className="space-y-2">
            <p className="text-sm font-medium">With an access key</p>
            <p className="text-sm text-muted-foreground">
              Replace <code className="font-mono">{KEY_PLACEHOLDER}</code> with the user's key. Keys are shown only when created on{" "}
              <a className="underline" href={href({ page: "keys" })}>
                Access keys
              </a>
              ; send the snippet with the key.
            </p>
            <Tabs defaultValue="curl">
              <TabsList>
                {KEY_SNIPPETS.map((s) => (
                  <TabsTrigger key={s.kind} value={s.kind}>
                    {s.title}
                  </TabsTrigger>
                ))}
              </TabsList>
              {KEY_SNIPPETS.map((s) => (
                <TabsContent key={s.kind} value={s.kind} className="space-y-2">
                  <p className="text-xs text-muted-foreground">{s.hint}</p>
                  <CopyBlock code={connectSnippet(s.kind, entry.endpoint)} label={`${s.title} snippet`} />
                </TabsContent>
              ))}
            </Tabs>
          </div>
        )}
        {signIn && (
          <div className="space-y-2">
            <p className="text-sm font-medium">With sign-in</p>
            <p className="text-sm text-muted-foreground">People who sign in add the endpoint to their app; it asks them to sign in.</p>
            <Tabs defaultValue="claude">
              <TabsList>
                {connectSnippets(entry.project, entry.endpoint).map((s) => (
                  <TabsTrigger key={s.id} value={s.id}>
                    {s.title}
                  </TabsTrigger>
                ))}
              </TabsList>
              {connectSnippets(entry.project, entry.endpoint).map((s) => (
                <TabsContent key={s.id} value={s.id} className="space-y-2">
                  <p className="text-xs text-muted-foreground">{s.hint}</p>
                  <CopyBlock code={s.code} label={`${s.title} snippet`} />
                </TabsContent>
              ))}
            </Tabs>
          </div>
        )}
      </CardContent>
    </Card>
  );
}

/** Per server: where it lives and how to connect with the methods that are on. */
export function Connect() {
  const { data, error } = useLoad<ConnectEntry[]>("/connect");
  return (
    <>
      <PageHeader title="Connect" description="What to hand a user or a developer so their client reaches your MCP servers." />
      <Loaded data={data} error={error}>
        {(list) =>
          list.length === 0 ? (
            <EmptyState title="No servers yet" description="Servers appear here once your provider adds them." />
          ) : (
            <div className="space-y-4">
              {list.map((e) => (
                <ProjectConnect key={e.project} entry={e} />
              ))}
            </div>
          )
        }
      </Loaded>
    </>
  );
}
