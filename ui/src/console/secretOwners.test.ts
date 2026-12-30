import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ProjectSecret } from "@/types";

import { asksOwners, dryRunBody, ownersAfter, projectBody, projectErrors, type ProjectForm } from "./addProject";
import {
  addedMessage,
  clearPicks,
  doneMessage,
  focusOrder,
  lastOnly,
  loadNames,
  noOwners,
  ownerFields,
  ownersProblem,
  ownerWarning,
  removeWarning,
  rowActions,
  secretRequest,
  secretState,
  setupLines,
  setupSections,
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
    expect(addedMessage({ mode: "operator", picks: {} }, ["A", "B"], true)).toBe("Added. You still have to set A, B on the tenant's page.");
    expect(addedMessage({ mode: "each", picks: { A: { owner: "operator", value: "" } } }, ["A", "B"], true)).toBe(
      "Added. You still have to set A on the tenant's page. The tenant manages B.",
    );
    expect(addedMessage(each, ["A", "B"], true)).toBe("Added. The tenant manages B.");
    for (const linked of [true, false]) {
      expect(addedMessage(each, ["A"], linked)).toBeNull();
      expect(addedMessage(noOwners, ["A"], linked)).toBeNull();
    }
  });
  it("says that only a linked project turns its tools on by itself", () => {
    expect(addedMessage({ mode: "operator", picks: {} }, ["A"], false)).toBe(
      "Added. You still have to set A on the tenant's page. Tools whose secret isn't set yet came in turned off. Once it is set, allow them on the tenant's page.",
    );
  });
});

describe("ownerWarning", () => {
  const used = { name: "DB_URL", used: true, set: true };
  it("says the operator's value is deleted when the tenant takes over", () => {
    expect(ownerWarning(used, "tenant", false)).toBe("Your value of DB_URL is deleted. Tools that use it won't work until the tenant sets their own.");
  });
  it("says the tenant keeps theirs when the operator takes over", () => {
    expect(ownerWarning(used, "operator", false)).toBe(
      "The tenant's own value stays with them, but this project stops using it. Tools that use it won't work until you set DB_URL.",
    );
  });
  it("adds that a linked project turns tools off", () => {
    for (const to of ["tenant", "operator"] as const)
      expect(ownerWarning(used, to, true)).toBe(`${ownerWarning(used, to, false)} They turn off until then.`);
  });
  it("says nothing about tools for one no tool uses", () => {
    const unused = { ...used, used: false };
    expect(ownerWarning(unused, "tenant", true)).toBe("Your value of DB_URL is deleted. No tool uses it now.");
    expect(ownerWarning(unused, "operator", true)).toBe("The tenant's own value stays with them, but this project stops using it. No tool uses it now.");
  });
  it("mentions no value where none was set", () => {
    const unset = { ...used, set: false };
    expect(ownerWarning(unset, "tenant", false)).toBe("Tools that use it won't work until the tenant sets their own.");
    expect(ownerWarning(unset, "operator", true)).toBe("Tools that use it won't work until you set DB_URL. They turn off until then.");
    expect(ownerWarning({ ...unset, used: false }, "tenant", true)).toBe("No tool uses it now.");
  });
});

describe("doneMessage", () => {
  const off = { linked: false, toolsOff: true, value: "v" };
  it("says to allow the tools once a value is saved", () => {
    const allow = "Allow the tools that need it: ones that are off stay off.";
    for (const action of ["set", "replace"] as const) expect(doneMessage(action, "DB_URL", off)).toBe(`DB_URL saved. ${allow}`);
    expect(doneMessage("restore", "DB_URL", { ...off, value: "" })).toBe(`DB_URL restored. ${allow}`);
    expect(doneMessage("to-operator", "DB_URL", off)).toBe(`You manage DB_URL. ${allow}`);
  });
  it("leaves that out where there is nothing to allow", () => {
    expect(doneMessage("set", "DB_URL", { ...off, linked: true })).toBe("DB_URL saved");
    expect(doneMessage("set", "DB_URL", { ...off, toolsOff: false })).toBe("DB_URL saved");
    expect(doneMessage("to-operator", "DB_URL", { ...off, value: "" })).toBe("You manage DB_URL");
    expect(doneMessage("remove", "DB_URL", off)).toBe("DB_URL removed");
    expect(doneMessage("to-tenant", "DB_URL", off)).toBe("The tenant manages DB_URL");
  });
});

describe("lastOnly", () => {
  it("saves one at a time, and of those chosen meanwhile only the last", async () => {
    const answers: (() => void)[] = [];
    const saved: string[] = [];
    const idle = vi.fn();
    const choose = lastOnly((v: string) => (saved.push(v), new Promise<void>((r) => answers.push(r))), idle);
    void choose("a");
    void choose("b");
    void choose("c");
    expect(saved).toEqual(["a"]);
    answers[0]?.();
    await vi.waitFor(() => expect(saved).toEqual(["a", "c"]));
    expect(idle).not.toHaveBeenCalled();
    answers[1]?.();
    await vi.waitFor(() => expect(idle).toHaveBeenCalledTimes(1));
    void choose("d");
    expect(saved).toEqual(["a", "c", "d"]);
  });
});

describe("focusOrder", () => {
  const row = { name: "DB_URL", used: true };
  it("leaves a row that goes away: to the next one, or the heading", () => {
    const unused = { ...row, used: false };
    expect(focusOrder("to-tenant", unused, true, "NEXT")).toEqual(["secret-more-NEXT", "project-secrets"]);
    expect(focusOrder("to-tenant", unused, true)).toEqual(["project-secrets"]);
    expect(focusOrder("to-tenant", unused, false, "NEXT")).toEqual(["secret-to-tenant-DB_URL", "secret-more-DB_URL"]);
    expect(focusOrder("to-tenant", row, true, "NEXT")).toEqual(["secret-to-tenant-DB_URL", "secret-more-DB_URL"]);
  });
  it("returns to the button that opened the dialog when nothing changed", () => {
    expect(focusOrder("set", row, false)).toEqual(["secret-set-DB_URL", "secret-more-DB_URL"]);
    expect(focusOrder("remove", row, false)).toEqual(["secret-remove-DB_URL", "secret-more-DB_URL"]);
  });
  it("goes to the row's menu after a set or remove, whose button goes away", () => {
    for (const action of ["set", "remove"] as const) expect(focusOrder(action, row, true)).toEqual(["secret-more-DB_URL"]);
  });
  it("stays on Replace, which remains", () => {
    expect(focusOrder("replace", row, true)).toEqual(["secret-replace-DB_URL", "secret-more-DB_URL"]);
  });
});

describe("setupLines", () => {
  const error = "set A, B to turn on get, list";
  it("names only the held tools where the sections name the secrets", () => {
    expect(setupLines({ error, operator_secrets: ["A"], secrets: ["B"], tools: ["get", "list"] })).toEqual(["Turned off until set: get, list"]);
  });
  it("keeps any other message", () => {
    expect(setupLines(null)).toEqual([]);
    expect(setupLines({ error: "not allowed", secrets: ["B"] })).toEqual(["not allowed"]);
    expect(setupLines({ error, operator_secrets: ["A"] })).toEqual([error]);
  });
});

describe("a secret's row", () => {
  const row: ProjectSecret = { name: "DB_URL", owner: "operator", set: true, used: true, version: 2, set_at: "2026-12-30T10:00:00Z", restorable_until: null };
  const unset: ProjectSecret = { ...row, set: false, version: null, set_at: null };
  const theirs: ProjectSecret = { ...unset, owner: "tenant" };
  const now = new Date("2026-12-30T12:00:00Z");
  const can = { canWrite: true, tenantChanged: false, now };

  it("says whether it is set, and when only for the operator's", () => {
    expect(secretState(row, () => "30 Dec")).toBe("Set 30 Dec (v2)");
    expect(secretState(unset, () => "")).toBe("Not set");
    expect(secretState({ ...theirs, set: true }, () => "")).toBe("Set");
    expect(secretState(theirs, () => "")).toBe("Not set");
  });
  it("offers Set, or Replace and Remove, for the operator's", () => {
    expect(rowActions(unset, can)).toEqual({ buttons: ["set"], menu: [{ action: "to-tenant", disabled: false }] });
    expect(rowActions(row, can)).toEqual({ buttons: ["replace", "remove"], menu: [{ action: "to-tenant", disabled: false }] });
  });
  it("offers Restore only while there is a previous value", () => {
    const restorable = { ...row, restorable_until: "2027-01-06T10:00:00Z" };
    expect(rowActions(restorable, can).menu.map((m) => m.action)).toEqual(["restore", "to-tenant"]);
    expect(rowActions(restorable, { ...can, now: new Date("2027-02-01T00:00:00Z") }).menu.map((m) => m.action)).toEqual(["to-tenant"]);
  });
  it("only lets the operator take over a tenant's", () => {
    expect(rowActions({ ...theirs, set: true }, can)).toEqual({ buttons: [], menu: [{ action: "to-operator", disabled: false }] });
  });
  it("can't take over once the tenant added tools of their own", () => {
    expect(rowActions(theirs, { ...can, tenantChanged: true }).menu).toEqual([{ action: "to-operator", disabled: true }]);
  });
  it("offers nothing without secrets:write", () => {
    for (const r of [row, unset, theirs]) expect(rowActions(r, { ...can, canWrite: false })).toEqual({ buttons: [], menu: [] });
  });
  it("warns what removing breaks", () => {
    expect(removeWarning(row, false)).toBe(
      "Your value of DB_URL and its previous version are deleted and can't be recovered. Tools that use it won't work until you set it again.",
    );
    expect(removeWarning(row, true)).toBe(`${removeWarning(row, false)} They turn off until then.`);
    expect(removeWarning({ ...row, used: false }, true)).toBe(
      "Your value of DB_URL and its previous version are deleted and can't be recovered. No tool uses it now.",
    );
  });
});

describe("secretRequest", () => {
  it("sends a value only to set it or to take a secret over", () => {
    for (const action of ["set", "replace"] as const)
      expect(secretRequest(action, "DB_URL", "v")).toEqual({ method: "PUT", path: "/DB_URL", body: { value: "v" } });
    expect(secretRequest("remove", "DB_URL", "v")).toEqual({ method: "DELETE", path: "/DB_URL" });
    expect(secretRequest("restore", "DB_URL", "v")).toEqual({ method: "POST", path: "/DB_URL/restore" });
    expect(secretRequest("to-tenant", "DB_URL", "v")).toEqual({ method: "PATCH", path: "", body: { secrets: { DB_URL: { owner: "tenant" } } } });
  });
  it("takes a secret over with or without a value, in one request", () => {
    expect(secretRequest("to-operator", "DB_URL", "v")).toEqual({ method: "PATCH", path: "", body: { secrets: { DB_URL: { owner: "operator", value: "v" } } } });
    expect(secretRequest("to-operator", "DB_URL", "")).toEqual({ method: "PATCH", path: "", body: { secrets: { DB_URL: { owner: "operator" } } } });
  });
  it("escapes the name in the path", () => {
    expect(secretRequest("remove", "a/b", "").path).toBe("/a%2Fb");
  });
});

describe("setupSections", () => {
  it("says who has to set which", () => {
    expect(setupSections({ error: "e", operator_secrets: ["A"], secrets: ["B", "C"] })).toEqual([
      { title: "You need to set", names: ["A"] },
      { title: "The tenant needs to set", names: ["B", "C"] },
    ]);
    expect(setupSections({ error: "e", operator_secrets: [], secrets: ["B"] })).toEqual([{ title: "The tenant needs to set", names: ["B"] }]);
  });
  it("says nothing for another kind of problem", () => {
    expect(setupSections(null)).toEqual([]);
    expect(setupSections({ error: "not allowed", secrets: ["B"] })).toEqual([]);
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
