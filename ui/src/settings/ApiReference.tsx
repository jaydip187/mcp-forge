import { useEffect, useState } from "react";
import { ChevronRightIcon, SearchIcon, SearchXIcon } from "lucide-react";

import type { Whoami } from "@/api";
import { CopyBlock } from "@/components/CopyBlock";
import { EmptyState } from "@/components/EmptyState";
import { MethodLabel } from "@/components/RequestLine";
import { Segmented } from "@/components/Segmented";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { consoleHref } from "@/lib/nav";
import { cn } from "@/lib/utils";
import { fillPath, LANGS, requestUrl, snippet, type ApiContext, type Lang } from "./examples";
import { forTab, search, tabOf, type ApiTab, type Operation } from "./spec";

/** Plain text in which `backticks` mark code. Never read as HTML. */
export function Prose({ text }: { text: string }) {
  return (
    <>
      {text.split("`").map((part, i) =>
        i % 2 ? (
          <code key={i} className="font-mono text-[0.9em] break-words text-foreground">
            {part}
          </code>
        ) : (
          part
        ),
      )}
    </>
  );
}

const show = (v: unknown) => (typeof v === "string" ? v : JSON.stringify(v, null, 2));

/** One tab's endpoints by category, searchable, each opening in place. */
export function ApiReference({
  tab,
  op,
  operations,
  baseUrl,
  ctx,
  who,
  lang,
  onLang,
}: {
  tab: ApiTab;
  /** The endpoint named in the address. */
  op?: string;
  operations: Operation[];
  baseUrl: string;
  ctx: ApiContext;
  who: Whoami;
  lang: Lang;
  onLang: (l: Lang) => void;
}) {
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const linked = op === undefined ? undefined : operations.find((o) => o.id === op);
  const missing = op !== undefined && !linked;
  const elsewhere = linked && tabOf(linked) !== tab ? linked : undefined;

  useEffect(() => {
    if (op === undefined) return;
    setQuery("");
    setOpen((s) => new Set(s).add(op));
    // After the row has opened.
    const f = requestAnimationFrame(() => document.getElementById(`op-${op}`)?.scrollIntoView({ block: "start" }));
    return () => cancelAnimationFrame(f);
  }, [op]);

  const groups = forTab(search(operations, query), tab);
  const count = groups.reduce((n, g) => n + g.operations.length, 0);
  const toggle = (id: string) =>
    setOpen((s) => {
      const next = new Set(s);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  return (
    <div className="space-y-6">
      {(missing || elsewhere) && (
        <Alert>
          <AlertTitle>{elsewhere ? `“${elsewhere.name}” is on another tab` : "That endpoint doesn't exist"}</AlertTitle>
          <AlertDescription>
            {elsewhere ? (
              <a className="underline underline-offset-4" href={consoleHref.settings(tabOf(elsewhere), elsewhere.id)}>
                Open it
              </a>
            ) : (
              <p>
                Nothing here is called <code className="font-mono text-xs">{op}</code>. It may have been renamed; search for it below.
              </p>
            )}
          </AlertDescription>
        </Alert>
      )}
      <div className="flex flex-wrap items-center gap-3">
        <div className="relative w-full sm:w-80">
          <SearchIcon className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" aria-hidden="true" />
          <Input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search endpoints" aria-label="Search endpoints" className="pl-9" />
        </div>
        <span className="text-sm text-muted-foreground" aria-live="polite">
          {count} {count === 1 ? "endpoint" : "endpoints"}
        </span>
        <Segmented value={lang} options={[...LANGS]} onChange={onLang} label="Example language" className="sm:ml-auto" />
      </div>
      {count === 0 && <EmptyState icon={SearchXIcon} title="No endpoint matches" description="Try fewer words, or look on the other API tab." />}
      {groups.map((g) => (
        <section key={g.category} className="space-y-2">
          <h2 className="text-sm font-semibold">{g.category}</h2>
          <ul className="divide-y overflow-hidden rounded-xl border border-input bg-card">
            {g.operations.map((o) => (
              <li key={o.id} id={`op-${o.id}`} className="scroll-mt-20">
                <button
                  type="button"
                  aria-expanded={open.has(o.id)}
                  aria-controls={`op-${o.id}-details`}
                  onClick={() => toggle(o.id)}
                  className="flex w-full flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3 text-left outline-none hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
                >
                  <ChevronRightIcon className={cn("size-4 shrink-0 text-muted-foreground transition-transform", open.has(o.id) && "rotate-90")} aria-hidden="true" />
                  <MethodLabel method={o.method} className="w-[4.5em] shrink-0 text-sm" />
                  <span className="text-sm font-medium">{o.name}</span>
                  {o.level === "install" && <Badge variant="secondary">All tenants</Badge>}
                  {o.level === "home" && <Badge variant="secondary">My projects</Badge>}
                  <span className="w-full min-w-0 pl-7 font-mono text-xs break-all text-muted-foreground lg:ml-auto lg:w-auto lg:max-w-[55%] lg:pl-0 lg:text-right">
                    {fillPath(o.path, ctx)}
                  </span>
                </button>
                {open.has(o.id) && <Details op={o} baseUrl={baseUrl} ctx={ctx} who={who} lang={lang} />}
              </li>
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

function Details({ op, baseUrl, ctx, who, lang }: { op: Operation; baseUrl: string; ctx: ApiContext; who: Whoami; lang: Lang }) {
  const lacking = op.scopes.filter((s) => !who.scopes.includes(s));
  return (
    <div id={`op-${op.id}-details`} className="space-y-5 border-t bg-background px-4 py-5 sm:pl-11">
      <p className="max-w-[70ch] text-sm leading-relaxed">
        <Prose text={op.description} />
      </p>
      <CopyBlock inline code={requestUrl(op, baseUrl, ctx)} label="URL" />
      <Part title="Permission">
        <p className="text-sm">
          {op.scopes.length === 0
            ? "Any valid token."
            : op.scopes.map((s, i) => (
                <span key={s}>
                  {i > 0 && " and "}
                  <code className="font-mono text-xs">{s}</code>
                </span>
              ))}
          {lacking.length > 0 && <span className="text-muted-foreground"> Your account doesn't have {lacking.length === 1 ? "this" : "all of these"}.</span>}
        </p>
      </Part>
      <Part title="Headers">
        <Rows
          rows={[
            { name: "Authorization", note: "required", text: "`Bearer` and an API token" },
            ...(op.requestType ? [{ name: "Content-Type", note: "required", text: `\`${op.requestType}\`` }] : []),
          ]}
        />
      </Part>
      {op.params.length > 0 && (
        <Part title="Parameters">
          <Rows
            rows={op.params.map((p) => ({
              name: p.name,
              note: [p.in, p.required ? "required" : "optional", p.default !== undefined && `default ${p.default}`].filter(Boolean).join(" · "),
              text: p.description,
            }))}
          />
        </Part>
      )}
      {op.fields.length > 0 && (
        <Part title="Body fields">
          <Rows rows={op.fields.map((f) => ({ name: f.name, note: `${f.type}${f.required ? " · required" : ""}`, text: f.description }))} />
        </Part>
      )}
      <Part title="Example request">
        <CopyBlock code={snippet(lang, op, baseUrl, ctx)} label="example request" />
      </Part>
      {op.responses.map((r) => (
        <Part key={r.status} title={`Answer ${r.status}`}>
          <p className="text-sm text-muted-foreground">{r.description}.</p>
          {r.example !== undefined && (
            <div className="max-h-96 overflow-y-auto rounded-lg">
              <CopyBlock code={show(r.example)} label={`answer ${r.status}`} />
            </div>
          )}
        </Part>
      ))}
      <a className="inline-block text-sm text-muted-foreground underline underline-offset-4 hover:text-foreground" href={consoleHref.settings(tabOf(op), op.id)}>
        Link to this endpoint
      </a>
    </div>
  );
}

function Part({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="space-y-2">
      <h3 className="text-xs font-semibold text-muted-foreground">{title}</h3>
      {children}
    </section>
  );
}

function Rows({ rows }: { rows: { name: string; note: string; text: string }[] }) {
  return (
    <dl className="divide-y rounded-lg border text-sm">
      {rows.map((r) => (
        <div key={r.name} className="grid gap-x-4 gap-y-0.5 px-3 py-2 sm:grid-cols-[minmax(0,14rem)_1fr]">
          <dt className="min-w-0">
            <code className="font-mono text-xs break-all">{r.name}</code>
            <span className="block text-xs text-muted-foreground">{r.note}</span>
          </dt>
          <dd className="min-w-0 text-muted-foreground">
            <Prose text={r.text} />
          </dd>
        </div>
      ))}
    </dl>
  );
}
