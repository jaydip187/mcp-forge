/** The login the server saves for `typed` in a tenant: always ends with `-{slug}`. Empty until both are known. */
export function fullUsername(typed: string, slug: string): string {
  let name = typed.trim();
  const suffix = `-${slug}`;
  if (name.toLowerCase().endsWith(suffix)) name = name.slice(0, -suffix.length).trimEnd();
  return name && slug ? name + suffix : "";
}

/** Shown under a new tenant's slug. */
export function slugWarning(slug: string): string {
  return `You can't change this later. It's part of the tenant's address and is added to every username, like ${fullUsername("ravi", slug || "acme")}.`;
}
