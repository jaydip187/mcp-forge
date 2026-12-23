import { CopyBlock } from "@/components/CopyBlock";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { PAYLOAD_PEOPLE, payloadExample } from "@/lib/payload";
import type { VerifyInfo } from "@/lib/verify";

/** What the upstream receives: an example payload, how each person is named, and every field. */
export function PayloadGuide({ v, project }: { v: VerifyInfo; project?: string }) {
  return (
    <div className="space-y-4">
      <div className="space-y-2">
        <p className="text-sm font-medium">What your API receives</p>
        <p className="text-sm text-muted-foreground">An example for a user, once decoded. The names and ids are made up.</p>
        <CopyBlock code={payloadExample(v, project)} label="example payload" />
      </div>
      <div className="space-y-2">
        <p className="text-sm font-medium">Who the call is for</p>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Person</TableHead>
              <TableHead>sub</TableHead>
              <TableHead>login</TableHead>
              <TableHead>email</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {PAYLOAD_PEOPLE.map((p) => (
              <TableRow key={p.sub}>
                <TableCell className="align-top whitespace-normal">{p.who}</TableCell>
                <TableCell className="align-top font-mono whitespace-normal">{p.sub}</TableCell>
                <TableCell className="align-top">{p.login ? "Yes" : "No"}</TableCell>
                <TableCell className="align-top">{p.email}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
        <p className="text-sm text-muted-foreground">
          Recognise people by sub together with tenant_id. A user keeps the same sub with a key and when signed in. Don't rely on login or
          email: they can be missing.
        </p>
      </div>
      <div className="space-y-2">
        <p className="text-sm font-medium">Every field</p>
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Field</TableHead>
              <TableHead>Meaning</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {v.claims.map((c) => (
              <TableRow key={c.name}>
                <TableCell className="align-top font-mono">{c.name}</TableCell>
                <TableCell className={c.name === "sample" ? "font-medium whitespace-normal" : "whitespace-normal"}>{c.description}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}
