export interface EmbedForm {
  subject: string;
  email: string;
  name: string;
  role: "member" | "admin";
  ttl: number;
  returnTo: string;
}

/** The same rules the operator API applies, so a mistake shows before sending. */
export function embedErrors(f: EmbedForm): Partial<Record<"subject" | "email" | "name" | "returnTo", string>> {
  const e: Partial<Record<"subject" | "email" | "name" | "returnTo", string>> = {};
  const control = /[\u0000-\u001f\u007f-\u009f]/;
  const subject = f.subject.trim();
  if (!subject) e.subject = "Required: your platform's id for this person.";
  else if (subject.length > 255) e.subject = "At most 255 characters.";
  else if (control.test(subject)) e.subject = "No control characters.";
  const email = f.email.trim();
  if (email && !/^[^\s@]+@[^\s@.][^\s@]*\.[^\s@.]+$/.test(email)) e.email = "Use an address such as ana@example.com.";
  else if (email.length > 254) e.email = "At most 254 characters.";
  if (f.name.trim().length > 200 || control.test(f.name)) e.name = "At most 200 characters.";
  const r = f.returnTo.trim();
  if (r && (!r.startsWith("/") || r.startsWith("//") || r.startsWith("/\\") || control.test(r) || r.length > 2048)) {
    e.returnTo = "A path on the tenant's site, starting with one /.";
  }
  return e;
}

/** The request body: blank optional fields are left out. */
export function embedBody(f: EmbedForm) {
  const b: Record<string, unknown> = { subject: f.subject.trim(), role: f.role, ttl_secs: f.ttl };
  if (f.email.trim()) b.email = f.email.trim();
  if (f.name.trim()) b.name = f.name.trim();
  if (f.returnTo.trim()) b.return_to = f.returnTo.trim();
  return b;
}
