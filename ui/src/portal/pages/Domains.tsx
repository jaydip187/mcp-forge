import { useState } from "react";
import { GlobeIcon } from "lucide-react";
import { toast } from "sonner";

import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { ConfirmButton } from "../confirm";
import { client, message, useLoad } from "../context";
import type { Domain } from "../types";
import { Loaded, when } from "./common";

/** The DNS records to publish for one domain. */
function Records({ d }: { d: Domain }) {
  return (
    <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
      <dt className="text-muted-foreground">CNAME</dt>
      <dd className="font-mono break-all">
        {d.domain} → {d.cname_target}
      </dd>
      <dt className="text-muted-foreground">TXT</dt>
      <dd className="font-mono break-all">
        {d.txt_name} = "{d.txt_value}"
      </dd>
    </dl>
  );
}

export function Domains() {
  const { data, error, reload } = useLoad<Domain[]>("/domains");
  const [domain, setDomain] = useState("");
  const [busy, setBusy] = useState(false);
  async function add(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      await client.send("POST", "/domains", { domain });
      toast.success(`${domain} added: publish its DNS records, then check it`);
      setDomain("");
      reload();
    } catch (err) {
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  async function verify(d: Domain) {
    try {
      const r = await client.send<Domain>("POST", `/domains/${encodeURIComponent(d.domain)}/verify`);
      if (r.verified) toast.success(`${d.domain} is verified`);
      else toast.error(r.last_error ?? `${d.domain} isn't verified yet`);
      reload();
    } catch (err) {
      toast.error(message(err));
    }
  }
  async function remove(d: Domain) {
    try {
      await client.send("DELETE", `/domains/${encodeURIComponent(d.domain)}`);
      toast.success(`${d.domain} removed`);
      reload();
    } catch (err) {
      toast.error(message(err));
    }
  }
  return (
    <>
      <PageHeader
        title="Domains"
        description="Serve this workspace on your own domain. Publish the two DNS records shown, then check the domain; it's checked again every hour for 7 days."
      />
      <form onSubmit={add} className="mb-6 flex max-w-xl items-end gap-2">
        <div className="flex-1 space-y-2">
          <Label htmlFor="domain">Domain</Label>
          <Input id="domain" placeholder="mcp.example.com" value={domain} onChange={(e) => setDomain(e.target.value)} required />
        </div>
        <Button type="submit" disabled={busy || !domain.trim()}>
          Add domain
        </Button>
      </form>
      <Loaded data={data} error={error}>
        {(list) =>
          list.length === 0 ? (
            <EmptyState icon={GlobeIcon} title="No custom domains" description="Your workspace is reachable at its usual address." />
          ) : (
            <div className="space-y-4">
              {list.map((d) => (
                <div key={d.domain} className="rounded-lg border p-4 space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="font-medium">{d.domain}</span>
                      {d.verified ? <Badge variant="secondary">Verified {when(d.verified_at)}</Badge> : <Badge variant="outline">Not verified</Badge>}
                    </div>
                    <div className="flex gap-1">
                      {!d.verified && (
                        <Button size="sm" onClick={() => verify(d)}>
                          Check now
                        </Button>
                      )}
                      <ConfirmButton
                        label="Remove"
                        title={`Remove ${d.domain}?`}
                        warning="The workspace stops answering on this domain. Apps configured with it stop working."
                        onConfirm={() => remove(d)}
                      />
                    </div>
                  </div>
                  {!d.verified && (
                    <>
                      <Records d={d} />
                      {d.last_error && <p className="text-sm text-muted-foreground">Last check: {d.last_error}</p>}
                    </>
                  )}
                </div>
              ))}
            </div>
          )
        }
      </Loaded>
    </>
  );
}
