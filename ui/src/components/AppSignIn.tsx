/** How apps like Claude identify themselves when people connect them; nothing when the server doesn't say. */
export function AppSignIn({ documents }: { documents?: boolean }) {
  if (documents === undefined) return null;
  return (
    <p className="max-w-prose text-sm text-muted-foreground">
      <span className="font-medium text-foreground">App sign-in:</span>{" "}
      {documents
        ? "Claude, ChatGPT and other apps can identify themselves with a client ID document. No setup needed."
        : "Client ID documents are off on this server, so apps register themselves when they connect."}
    </p>
  );
}
