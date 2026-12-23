import { useState, type FormEvent } from "react";

import { auth, operatorSession, type Whoami } from "@/api";
import { AuthLayout } from "@/components/AuthLayout";
import { Field } from "@/components/FormSection";
import { PasswordInput } from "@/components/PasswordInput";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { OPERATOR_FORGOT } from "@/lib/operatorLogin";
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
    <AuthLayout
      title={props.operator ? "Operator sign-in" : "Sign in"}
      description={props.operator ? "For the team that runs this mcp-forge install." : "Use your mcp-forge account."}
      help={
        props.operator
          ? [
              { title: "Forgot your password?", text: "Someone with access to the server can reset it." },
              { title: "Looking for your tools?", text: <a href="/login">Go to the main sign-in</a> },
            ]
          : [
              {
                title: "Forgot your password?",
                text: (
                  <>
                    Someone with access to the server runs <code className="font-mono">mcp-forge user passwd &lt;username&gt;</code>.
                  </>
                ),
              },
              { title: "No account yet?", text: "An administrator of this server can add you." },
            ]
      }
    >
      <form onSubmit={submit} className="grid gap-4" noValidate>
        {error && (
          <Alert variant="destructive" role="alert">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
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
        <Button type="submit" size="lg" disabled={busy || !username.trim() || !password}>
          {busy ? "Signing in..." : "Sign in"}
        </Button>
        {props.operator && (
          <p className="text-sm">
            <a href={OPERATOR_FORGOT} className="font-medium text-primary hover:underline">
              Forgot your password?
            </a>
          </p>
        )}
      </form>
    </AuthLayout>
  );
}
