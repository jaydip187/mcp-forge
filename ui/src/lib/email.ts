/** What's wrong with an email address someone typed; the server's rule. */
export function emailError(typed: string): string | undefined {
  const e = typed.trim();
  if (!e) return "Required.";
  const parts = e.split("@");
  const [local, domain = ""] = parts;
  const ok = parts.length === 2 && local && domain.includes(".") && !domain.startsWith(".") && !domain.endsWith(".");
  if (!ok || new TextEncoder().encode(e).length > 254 || /[\s\p{Cc}]/u.test(e)) return "An email address such as ana@example.com.";
  return undefined;
}
