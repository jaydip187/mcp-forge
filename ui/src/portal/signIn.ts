/** Whether a user can sign in: not at all, once they open a link, or yes. */
export type SignIn = "none" | "invited" | "active";

export function signInLabel(s: SignIn): string {
  return { none: "No sign-in", invited: "Link sent", active: "Can sign in" }[s];
}

/** The link an administrator can make for them now. */
export function linkAction(s: SignIn): string {
  return s === "active" ? "Send reset link" : "Send set-password link";
}

/** The change-password page comes back with `?password=changed`: whether it
 * did, and the address without it, so a reload doesn't say it again. */
export function passwordChanged(path: string, search: string, hash: string): { changed: boolean; address: string } {
  const q = new URLSearchParams(search);
  const changed = q.get("password") === "changed";
  if (changed) q.delete("password");
  const rest = changed ? q.toString() : search.replace(/^\?/, "");
  return { changed, address: `${path}${rest && `?${rest}`}${hash}` };
}
