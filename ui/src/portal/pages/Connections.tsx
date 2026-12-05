import { PlugIcon } from "lucide-react";
import { toast } from "sonner";

import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { client, message, useLoad } from "../context";
import type { Connection } from "../types";
import { Loaded, when } from "./common";

export function Connections() {
  const { data, error, reload } = useLoad<Connection[]>("/connections");
  async function connect(c: Connection) {
    try {
      const r = await client.send<{ authorize_url: string }>("POST", `/connections/${c.id}/start`);
      window.location.assign(r.authorize_url);
    } catch (e) {
      toast.error(message(e));
    }
  }
  async function disconnect(c: Connection) {
    try {
      await client.send("DELETE", `/connections/${c.id}`);
      toast.success(`${c.name} disconnected`);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  return (
    <>
      <PageHeader
        title="Connections"
        description="Accounts that tools use on your behalf. Each person connects their own; nobody else's calls use yours."
      />
      <Loaded data={data} error={error}>
        {(list) =>
          list.length === 0 ? (
            <EmptyState icon={PlugIcon} title="Nothing to connect" description="None of your MCP servers have tools that use your own account." />
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Account</TableHead>
                  <TableHead>Server</TableHead>
                  <TableHead>Status</TableHead>
                  <TableHead className="text-right">Actions</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {list.map((c) => (
                  <TableRow key={c.id}>
                    <TableCell>
                      <div className="font-medium">{c.name}</div>
                      {c.scopes.length > 0 && <div className="text-xs text-muted-foreground">{c.scopes.join(" ")}</div>}
                    </TableCell>
                    <TableCell>{c.project_name}</TableCell>
                    <TableCell>
                      {c.connected ? (
                        <Badge variant="secondary">Connected {when(c.connected_at)}</Badge>
                      ) : (
                        <Badge variant="outline">Not connected</Badge>
                      )}
                    </TableCell>
                    <TableCell className="text-right space-x-1">
                      <Button size="sm" variant={c.connected ? "ghost" : "default"} onClick={() => connect(c)}>
                        {c.connected ? "Reconnect" : "Connect"}
                      </Button>
                      {c.connected && (
                        <Button size="sm" variant="ghost" onClick={() => disconnect(c)}>
                          Disconnect
                        </Button>
                      )}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )
        }
      </Loaded>
    </>
  );
}
