/** What to say when a value was typed where a reference belongs. Hosted mode only takes `sealed:`. */
export function notAReference(what: "secret" | "connection string", hosted: boolean): string {
  const start = `That looks like a ${what}, not a reference.`;
  if (hosted) return `${start} Save it as a tenant secret and use sealed:NAME.`;
  return what === "secret"
    ? `${start} Use env:NAME or keyring:NAME.`
    : `${start} Put it in an environment variable or the keyring and use env:NAME or keyring:NAME.`;
}
