import { AuthLayout, AuthSteps } from "@/components/AuthLayout";
import { Button } from "@/components/ui/button";
import { OPERATOR_LOGIN } from "@/lib/operatorLogin";

/** Operators' passwords are reset on the server only. */
export function OperatorForgot() {
  return (
    <AuthLayout
      title="Reset an operator password"
      description="This is done on the server, not in the browser."
      help={[{ title: "Not an operator?", text: <a href="/login">Go to the main sign-in</a> }]}
    >
      <AuthSteps
        steps={[
          {
            title: "Ask someone with access to the server",
            text: (
              <>
                They run this command with your username:
                <code className="mt-1 block font-mono text-[13px] text-foreground">mcp-forge operator passwd &lt;username&gt;</code>
              </>
            ),
          },
          { title: "Sign in with the new password" },
        ]}
      />
      <Button asChild size="lg" className="w-full">
        <a href={OPERATOR_LOGIN}>Back to operator sign-in</a>
      </Button>
    </AuthLayout>
  );
}
