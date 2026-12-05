import { useState } from "react";

import { PageHeader } from "@/components/PageHeader";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Loaded, when } from "@/portal/pages/common";
import type { ConsoleClient } from "./client";
import { useOp } from "./useOp";

interface Entry {
  id: string;
  at: string;
  actor: string;
  action: string;
  tenant_id: string | null;
  target: string | null;
}

export function Audit({ client }: { client: ConsoleClient }) {
  const [tenant, setTenant] = useState("");
  const [filter, setFilter] = useState("");
  const { data, error } = useOp<Entry[]>(client, `/audit?limit=200${filter ? `&tenant=${encodeURIComponent(filter)}` : ""}`);
  return (
    <>
      <PageHeader title="Audit log" description="Every change made through the operator API and tenant portals. Values are never recorded." />
      <form
        className="flex items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          setFilter(tenant.trim());
        }}
      >
        <div className="space-y-2">
          <Label htmlFor="audit-tenant">Tenant (slug)</Label>
          <Input id="audit-tenant" value={tenant} onChange={(e) => setTenant(e.target.value)} placeholder="All tenants" />
        </div>
      </form>
      <Loaded data={data} error={error}>
        {(list) => (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>When</TableHead>
                <TableHead>Who</TableHead>
                <TableHead>What</TableHead>
                <TableHead>Target</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {list.map((a) => (
                <TableRow key={a.id}>
                  <TableCell>{when(a.at)}</TableCell>
                  <TableCell className="font-mono text-xs">{a.actor}</TableCell>
                  <TableCell className="font-mono text-xs">{a.action}</TableCell>
                  <TableCell className="font-mono text-xs">{a.target ?? "—"}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        )}
      </Loaded>
    </>
  );
}
