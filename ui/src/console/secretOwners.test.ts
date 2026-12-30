import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { asksOwners, dryRunBody, ownersAfter, projectBody, projectErrors, type ProjectForm } from "./addProject";
import {
  addedMessage,
  clearPicks,
  loadNames,
  noOwners,
  ownerFields,
  ownersProblem,
  setMode,
  setOwner,
  setValue,
  toSet,
  type OwnerForm,
} from "./secretOwners";

const each: OwnerForm = {
  mode: "each",
  picks: { A: { owner: "operator", value: "x" }, B: { owner: "tenant", value: "typed" }, GONE: { owner: "operator", value: "y" } },
};

describe("ownerFields", () => {
  it("adds nothing for Tenant, the default", () => {
    expect(ownerFields(noOwners, ["A"])).toEqual({});
    expect(ownerFields({ ...each, mode: "tenant" }, ["A", "B"])).toEqual({});
  });
  it("makes every secret and later ones the operator's", () => {
    expect(ownerFields({ mode: "operator", picks: {} }, ["A"])).toEqual({ secrets: { A: { owner: "operator" } }, new_secret_owner: "operator" });
  });
  it("sends each choice, for current names only, and no value for a tenant's", () => {
    expect(ownerFields(each, ["A", "B"])).toEqual({ secrets: { A: { owner: "operator", value: "x" }, B: { owner: "tenant" } }, new_secret_owner: "operator" });
  });
  it("starts a name without a pick as the tenant's, also one named like an object property", () => {
    expect(ownerFields({ mode: "each", picks: {} }, ["constructor"])).toEqual({
      secrets: { constructor: { owner: "tenant" } },
      new_secret_owner: "operator",
    });
  });
});

describe("the owner form", () => {
  it("drops typed values when the mode changes", () => {
    for (const mode of ["tenant", "operator"] as const) expect(setMode(each, mode)).toEqual({ mode, picks: {} });
    expect(setMode(each, "each")).toBe(each);
  });
  it("forgets the value of a name switched back to Tenant", () => {
    const back = setOwner(setOwner(each, "A", "tenant"), "A", "operator");
    expect(ownerFields(back, ["A"])).toEqual({ secrets: { A: { owner: "operator" } }, new_secret_owner: "operator" });
  });
  it("takes a value in Operator mode", () => {
    const f = setValue({ mode: "operator", picks: {} }, "A", "v");
    expect(ownerFields(f, ["A"])).toEqual({ secrets: { A: { owner: "operator", value: "v" } }, new_secret_owner: "operator" });
  });
  it("clears the picks and keeps the mode", () => {
    expect(clearPicks(each)).toEqual({ mode: "each", picks: {} });
  });
  it("waits for the names only when choosing for each", () => {
    expect(ownersProblem({ mode: "each", picks: {} }, null)).toBe("Get the secret names first, or choose Tenant.");
    expect(ownersProblem({ mode: "each", picks: {} }, [])).toBeNull();
    expect(ownersProblem({ mode: "operator", picks: {} }, null)).toBeNull();
    expect(ownersProblem(noOwners, null)).toBeNull();
  });
  it("splits what is left to set", () => {
    expect(toSet(noOwners, ["A"])).toEqual({ operator: [], tenant: ["A"] });
    expect(toSet(each, ["A", "B", "C"])).toEqual({ operator: [], tenant: ["B", "C"] });
    expect(toSet({ mode: "operator", picks: {} }, ["A", "B"])).toEqual({ operator: ["A", "B"], tenant: [] });
  });
  it("says what you still have to set", () => {
    expect(addedMessage({ mode: "operator", picks: {} }, ["A", "B"])).toBe("Added. You still have to set A, B on the tenant's page.");
    expect(addedMessage({ mode: "each", picks: { A: { owner: "operator", value: "" } } }, ["A", "B"])).toBe(
      "Added. You still have to set A on the tenant's page. The tenant manages B.",
    );
    expect(addedMessage(each, ["A", "B"])).toBe("Added. The tenant manages B.");
    expect(addedMessage(each, ["A"])).toBeNull();
  });
});

describe("loadNames", () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it("waits out the delay, so a superseded source is never asked for", async () => {
    const load = vi.fn(async () => ["A"]);
    const done = vi.fn();
    loadNames(load, done, 500)();
    await vi.advanceTimersByTimeAsync(1000);
    expect(load).not.toHaveBeenCalled();
    loadNames(load, done, 500);
    await vi.advanceTimersByTimeAsync(500);
    expect(done).toHaveBeenCalledWith({ names: ["A"], error: null });
  });
  it("ignores a slow answer after it was cancelled", async () => {
    let answer: (names: string[]) => void = () => {};
    const done = vi.fn();
    const cancel = loadNames(() => new Promise<string[]>((r) => (answer = r)), done, 0);
    await vi.advanceTimersByTimeAsync(0);
    cancel();
    answer(["OLD"]);
    await vi.advanceTimersByTimeAsync(0);
    expect(done).not.toHaveBeenCalled();
  });
  it("reports a failure", async () => {
    const done = vi.fn();
    loadNames(async () => Promise.reject(new Error("nope")), done, 0);
    await vi.advanceTimersByTimeAsync(0);
    expect(done).toHaveBeenCalledWith({ names: null, error: ["nope"] });
  });
  it("lists the details a refusal answers with", async () => {
    const done = vi.fn();
    const refused = Object.assign(new Error("not allowed"), { fields: [{ field: "tools[0]", message: "host x isn't allowed" }] });
    loadNames(async () => Promise.reject(refused), done, 0);
    await vi.advanceTimersByTimeAsync(0);
    expect(done).toHaveBeenCalledWith({ names: null, error: ["not allowed", "tools[0]: host x isn't allowed"] });
  });
});

describe("Add project", () => {
  const form: ProjectForm = { name: "", slug: "shop", source: "bundle", bundle: "version: 1", template: "", sourceId: "", version: null };

  it("asks who manages the secrets only where there can be some", () => {
    const linked: ProjectForm = { ...form, source: "existing" };
    expect(asksOwners(form, undefined)).toBe(true);
    expect(asksOwners({ ...form, source: "template" }, undefined)).toBe(true);
    expect(asksOwners({ ...form, source: "empty" }, ["A"])).toBe(false);
    expect(asksOwners(linked, ["A"])).toBe(true);
    expect(asksOwners(linked, [])).toBe(false);
    expect(asksOwners(linked, undefined)).toBe(false);
  });
  it("asks for the names without using the form's name or address", () => {
    const body = dryRunBody(form, "k3j");
    expect(body).toEqual({ ...projectBody(form), slug: "secret-names-k3j", name: "Secret names" });
    expect(projectErrors({ ...form, name: body.name, slug: body.slug }, [])).toEqual({});
  });
  it("starts over on another kind of source, and clears values on another source", () => {
    expect(ownersAfter(each, form, { source: "template" })).toBe(noOwners);
    for (const patch of [{ bundle: "version: 2" }, { template: "t" }, { sourceId: "id" }])
      expect(ownersAfter(each, form, patch)).toEqual({ mode: "each", picks: {} });
  });
  it("keeps the choices while other fields change", () => {
    expect(ownersAfter(each, form, { name: "n", slug: "s" })).toBe(each);
    expect(ownersAfter(each, form, { source: "bundle", bundle: "version: 1" })).toBe(each);
  });
});
