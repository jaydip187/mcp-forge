import { PageHeader } from "@/components/PageHeader";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useLoad } from "../context";
import { inDays } from "../keyLife";
import type { MyKey } from "../types";
import { Loaded, when } from "./common";

/** The keys that act for the signed-in person. An administrator makes and revokes them. */
export function MyKeys() {
  const { data, error } = useLoad<MyKey[]>("/my-keys");
  return (
    <>
      <PageHeader title="My keys" description="Access keys that act for you. Ask your administrator to add or revoke one." />
      <Loaded data={data} error={error}>
        {(keys) =>
          keys.length === 0 ? (
            <p className="text-sm text-muted-foreground">You have no access keys. Apps you connect by signing in don't need one.</p>
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Server</TableHead>
                  <TableHead>Starts with</TableHead>
                  <TableHead>Created</TableHead>
                  <TableHead>Expiry</TableHead>
                  <TableHead>Last used</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {keys.map((k) => (
                  <TableRow key={`${k.project}/${k.prefix}`}>
                    <TableCell className="font-medium">{k.name}</TableCell>
                    <TableCell>{k.project}</TableCell>
                    <TableCell className="font-mono">{k.prefix}…</TableCell>
                    <TableCell>{when(k.created_at)}</TableCell>
                    <TableCell title={k.expires_at ? when(k.expires_at) : undefined}>{inDays(k.expires_at)}</TableCell>
                    <TableCell>{when(k.last_used_at)}</TableCell>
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
