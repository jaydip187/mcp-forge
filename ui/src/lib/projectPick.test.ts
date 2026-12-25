import { describe, expect, it } from "vitest";

import { keepPick, NO_PICK, projectLabel } from "./projectPick";

const kit = { slug: "kit", name: "Kit" };
const orders = { slug: "orders", name: "Orders" };
const copy = { slug: "orders-copy", name: "Orders" };

describe("keepPick", () => {
  it("stays on the project shown when the list changes", () => {
    const shown = keepPick(NO_PICK, [orders]);
    expect(shown.slug).toBe("orders");
    expect(keepPick(shown, [kit, orders]).slug).toBe("orders");
  });

  it("waits for a project that was just added", () => {
    const added = { slug: "kit", seen: false };
    expect(keepPick(added, [orders])).toEqual(added);
    expect(keepPick(added, [kit, orders])).toEqual({ slug: "kit", seen: true });
  });

  it("moves on and stays there when the project is gone", () => {
    const moved = keepPick({ slug: "gone", seen: true }, [orders]);
    expect(keepPick(moved, [kit, orders]).slug).toBe("orders");
    expect(keepPick(moved, [])).toEqual(NO_PICK);
  });

  it("returns the same object when nothing changed", () => {
    const shown = keepPick(NO_PICK, [orders]);
    expect(keepPick(shown, [kit, orders])).toBe(shown);
    expect(keepPick(NO_PICK, [])).toBe(NO_PICK);
  });
});

describe("projectLabel", () => {
  it("adds the slug only when another project has the same name", () => {
    const all = [kit, orders, copy];
    expect(all.map((p) => projectLabel(p, all))).toEqual(["Kit", "Orders (orders)", "Orders (orders-copy)"]);
  });
});
