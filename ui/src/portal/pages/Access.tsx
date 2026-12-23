import { useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { Card, CardContent } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import { client, message, useLoad } from "../context";
import type { Inbound, Methods } from "../types";
import { Loaded } from "./common";

const METHODS: { id: keyof Methods; label: string; about: string }[] = [
  {
    id: "oauth",
    label: "Sign-in (OAuth)",
    about: "Apps such as Claude ask the person to sign in to this workspace. For admins, and users who can sign in.",
  },
  {
    id: "external_jwt",
    label: "External tokens",
    about: "Tokens from your provider's own authorization server.",
  },
  {
    id: "api_key",
    label: "Access keys",
    about: "Keys you create for users and scripts on Access keys. Turning this off stops every key at once.",
  },
];

/** Which ways in the workspace's MCP servers accept, within what the provider allows. */
export function Access() {
  const { data, error, reload } = useLoad<Inbound>("/inbound");
  const [saving, setSaving] = useState<keyof Methods | null>(null);
  const [local, setLocal] = useState<Inbound | null>(null);
  const shown = local ?? data;

  async function set(id: keyof Methods, on: boolean) {
    setSaving(id);
    try {
      const next = await client.send<Inbound>("PATCH", "/inbound", { [id]: on });
      setLocal(next);
      toast.success(`${METHODS.find((m) => m.id === id)!.label} turned ${on ? "on" : "off"}`);
    } catch (e) {
      toast.error(message(e));
      reload();
    } finally {
      setSaving(null);
    }
  }

  return (
    <>
      <PageHeader title="Access" description="How apps and programs may reach your MCP servers. A call works only if its method is on here." />
      <Loaded data={shown} error={error}>
        {(d) => (
          <Card>
            <CardContent className="divide-y">
              {METHODS.filter((m) => m.id !== "external_jwt" || d.external_jwt_available).map((m) => {
                const allowed = d.ceiling[m.id];
                const id = `method-${m.id}`;
                return (
                  <div key={m.id} className="flex items-start justify-between gap-6 py-4 first:pt-0 last:pb-0">
                    <div className="space-y-1">
                      <label htmlFor={id} className="text-sm font-medium">
                        {m.label}
                      </label>
                      <p className="text-sm text-muted-foreground">{m.about}</p>
                      {m.id === "api_key" && allowed && d.ceiling.key_max_days !== null && (
                        <p className="text-xs text-muted-foreground">Your provider limits new keys to {d.ceiling.key_max_days} days.</p>
                      )}
                      {!allowed && <p className="text-xs font-medium text-muted-foreground">Not allowed by your provider</p>}
                    </div>
                    <Switch
                      id={id}
                      checked={allowed && d.choice[m.id]}
                      disabled={!allowed || saving !== null}
                      onCheckedChange={(v) => set(m.id, v)}
                    />
                  </div>
                );
              })}
            </CardContent>
          </Card>
        )}
      </Loaded>
    </>
  );
}
