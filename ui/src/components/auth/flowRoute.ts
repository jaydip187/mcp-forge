/** Which agent and which source the sign-in panel's dot travels between on its `i`th trip. */
export function routeFor(i: number): { agent: 0 | 1 | 2; source: 0 | 1 | 2 | 3 } {
  return { agent: (i % 3) as 0 | 1 | 2, source: ((i * 3 + 1) % 4) as 0 | 1 | 2 | 3 };
}
