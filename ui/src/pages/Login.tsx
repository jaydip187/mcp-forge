import { useState, type FormEvent } from "react";
import { ArrowRightIcon, ChevronDownIcon } from "lucide-react";

import { auth, operatorSession, type Whoami } from "@/api";
import { AuthLayout } from "@/components/AuthLayout";
import { Field } from "@/components/FormSection";
import { PasswordInput } from "@/components/PasswordInput";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { User } from "@/types";

type LoginProps =
  | { operator?: false; onSignedIn: (user: User) => void }
  | { operator: true; onSignedIn: (who: Whoami) => void };

export function Login(props: LoginProps) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      if (props.operator) {
        props.onSignedIn(await operatorSession.login(username.trim(), password));
      } else {
        const { user } = await auth.login({ username: username.trim(), password });
        props.onSignedIn(user);
      }
    } catch (err) {
      setPassword("");
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthLayout title="Sign in" description="Use your mcp-forge account to manage projects, tools and connections.">
      <form onSubmit={submit} className="grid gap-5" noValidate>
        <Field id="username" label="Username">
          <Input
            id="username"
            autoComplete="username"
            autoCapitalize="none"
            spellCheck={false}
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            autoFocus
            required
          />
        </Field>
        <Field id="password" label="Password">
          <PasswordInput
            id="password"
            autoComplete="current-password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            required
          />
        </Field>
        {error && (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <Button type="submit" size="lg" disabled={busy || !username.trim() || !password}>
          {busy ? "Signing in..." : "Sign in"}
          {!busy && <ArrowRightIcon aria-hidden="true" />}
        </Button>
        <details className="group border-t pt-4 text-sm text-muted-foreground">
          <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 rounded-sm font-medium hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring [&::-webkit-details-marker]:hidden">
            Forgot your password?
            <ChevronDownIcon className="size-3.5 group-open:rotate-180" aria-hidden="true" />
          </summary>
          <p className="mt-2 text-xs leading-relaxed">
            On the server, run <code className="font-mono">mcp-forge {props.operator ? "operator" : "user"} passwd &lt;name&gt;</code>.
          </p>
        </details>
      </form>
    </AuthLayout>
  );
}
