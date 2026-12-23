import { AppWindowIcon } from "lucide-react";
import { toast } from "sonner";

import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { client, message, useLoad, useSession } from "../context";
import type { Grant } from "../types";
import { Loaded, when } from "./common";

export function Apps() {
  const s = useSession();
  const admin = s.role === "admin";
  const { data, error, reload } = useLoad<Grant[]>("/grants");
  async function disconnect(g: Grant) {
    try {
      await client.send("DELETE", `/grants/${g.id}`);
      toast.success(`${g.client_name} disconnected`);
      reload();
    } catch (e) {
      toast.error(message(e));
    }
  }
  return (
    <>
      <PageHeader
        title="Connected apps"
        description={admin ? "AI apps people in this workspace have connected. Disconnecting one signs it out." : "AI apps you've connected. Disconnecting one signs it out."}
      />
      <Loaded data={data} error={error}>
        {(grants) =>
          grants.length === 0 ? (
            <EmptyState icon={AppWindowIcon} title="No connected apps" description="Apps appear here after someone adds an MCP server to them and signs in." />
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>App</TableHead>
                  <TableHead>Server</TableHead>
                  {admin && <TableHead>Person</TableHead>}
                  <TableHead>Last used</TableHead>
                  <TableHead className="text-right">Actions</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {grants.map((g) => (
                  <TableRow key={g.id}>
                    <TableCell>{g.client_name}</TableCell>
                    <TableCell>{g.project ?? "—"}</TableCell>
                    {admin && <TableCell>{g.subject_login ?? g.subject_email ?? "—"}</TableCell>}
                    <TableCell>{when(g.last_used_at)}</TableCell>
                    <TableCell className="text-right">
                      <Button size="sm" variant="ghost" onClick={() => disconnect(g)}>
                        Disconnect
                      </Button>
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
