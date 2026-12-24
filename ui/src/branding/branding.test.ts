import { describe, expect, it, vi } from "vitest";

import { ConsoleError, makeConsoleClient } from "@/console/client";
import { brandApi, lookOf, type BrandApi, type ImageKind, type Settings } from "./client";
import { colorNote, draftOf, isChanged, save, unsaved, type Draft } from "./save";

const image = (kind: ImageKind, version: string, width = 64, height = 64) => ({
  url: `/brand/${kind}?v=${version}`,
  content_type: "image/png",
  width,
  height,
  size: 1024,
  version,
});

const before: Settings = {
  product_name: "Harborline",
  primary_color: "#17635a",
  theme: "choice",
  images: { logo: image("logo", "1"), icon: null, picture: null },
};

const file = (name: string) => new File(["x"], name, { type: "image/png" });
const draft = (over: Partial<Draft> = {}, images: Draft["images"] = {}): Draft => ({ ...draftOf(before), ...over, images });
const refused = (field: string, message: string) => new ConsoleError(422, "invalid", "Invalid", [{ field, message }]);

/** A server that remembers, and refuses what `refuse` names. */
function server(refuse: Partial<Record<ImageKind | "settings", Error>> = {}) {
  const sent: string[] = [];
  let now = before;
  const put = (kind: ImageKind, v: Settings["images"][ImageKind]) => (now = { ...now, images: { ...now.images, [kind]: v } });
  const api: BrandApi = {
    load: async () => now,
    saveSettings: async (s) => {
      sent.push("PUT settings");
      if (refuse.settings) throw refuse.settings;
      return (now = { ...now, ...s });
    },
    putImage: async (kind, f) => {
      sent.push(`PUT ${kind} ${f.name}`);
      if (refuse[kind]) throw refuse[kind];
      return put(kind, image(kind, "2"));
    },
    removeImage: async (kind) => {
      sent.push(`DELETE ${kind}`);
      return put(kind, null);
    },
    reset: async () => now,
  };
  return { api, sent };
}

describe("save", () => {
  it("sends nothing when nothing changed", async () => {
    const { api, sent } = server();
    expect(await save(before, draft({ product_name: " Harborline ", primary_color: "#17635A" }), api)).toEqual({ saved: before, errors: {} });
    expect(sent).toEqual([]);
  });

  it("sends images first, then the settings", async () => {
    const { api, sent } = server();
    const r = await save(before, draft({ product_name: "Lightship" }, { logo: file("new.png") }), api);
    expect(sent).toEqual(["PUT logo new.png", "PUT settings"]);
    expect(r.errors).toEqual({});
    expect(r.saved).toMatchObject({ product_name: "Lightship", images: { logo: { version: "2" } } });
  });

  it("keeps what worked when one image is refused", async () => {
    const { api, sent } = server({ icon: refused("icon", "The browser icon must be square. This one is 640 by 200.") });
    const r = await save(before, draft({ product_name: "Lightship" }, { logo: file("l.png"), icon: file("i.png") }), api);
    expect(sent).toEqual(["PUT logo l.png", "PUT icon i.png", "PUT settings"]);
    expect(r.errors).toEqual({ icon: "The browser icon must be square. This one is 640 by 200." });
    expect(r.saved).toMatchObject({ product_name: "Lightship", images: { logo: { version: "2" }, icon: null } });
  });

  it("doesn't send an image that is too big", async () => {
    const { api, sent } = server();
    const big = (kib: number) => new File([new Uint8Array(kib * 1024 + 1)], "big.png", { type: "image/png" });
    const r = await save(before, draft({ product_name: "Harbor" }, { logo: big(256), icon: big(64), picture: big(1024) }), api);
    expect(sent).toEqual(["PUT settings"]);
    expect(r.saved.product_name).toBe("Harbor");
    expect(r.errors).toEqual({
      logo: "The logo must be at most 256 KiB.",
      icon: "The browser icon must be at most 64 KiB.",
      picture: "The sign-in picture must be at most 1 MiB.",
    });
  });

  it("names everything that wasn't saved", () => {
    const d = draft({ product_name: "Harbor", primary_color: "green" }, { logo: file("a.png") });
    // Name and colour are sent together, so one refusal keeps both back.
    expect(unsaved(before, d, { primary_color: "no" })).toEqual(["product_name", "primary_color"]);
    expect(unsaved(before, d, { logo: "no" })).toEqual(["logo"]);
    expect(unsaved(before, d, {})).toEqual([]);
  });

  it("removes an image", async () => {
    const { api, sent } = server();
    const r = await save(before, draft({}, { logo: null }), api);
    expect(sent).toEqual(["DELETE logo"]);
    expect(r.saved.images.logo).toBeNull();
  });

  it("puts a refused name or colour under its field", async () => {
    const { api } = server({ settings: refused("primary_color", "Use a colour like #17635a.") });
    const r = await save(before, draft({ primary_color: "green" }), api);
    expect(r).toEqual({ saved: before, errors: { primary_color: "Use a colour like #17635a." } });
  });

  it("stops when the server can't be reached", async () => {
    const { api, sent } = server({ logo: new TypeError("Failed to fetch") });
    const r = await save(before, draft({ product_name: "Lightship" }, { logo: file("l.png") }), api);
    expect(sent).toEqual(["PUT logo l.png"]);
    expect(r).toEqual({ saved: before, errors: { page: "Failed to fetch" } });
  });

  it("clears an emptied name and colour", async () => {
    const { api } = server();
    const r = await save(before, draft({ product_name: " ", primary_color: "" }), api);
    expect(r.saved).toMatchObject({ product_name: null, primary_color: null });
  });
});

describe("isChanged", () => {
  it("counts chosen and removed images", () => {
    expect(isChanged(before, draft())).toBe(false);
    expect(isChanged(before, draft({ theme: "dark" }))).toBe(true);
    expect(isChanged(before, draft({}, { icon: file("i.png") }))).toBe(true);
    expect(isChanged(before, draft({}, { logo: null }))).toBe(true);
    expect(isChanged(before, draft({}, { icon: null }))).toBe(false);
  });
});

describe("colorNote", () => {
  it("says when a colour was adjusted so it can be read", () => {
    expect(colorNote("#17635a", "light")).toBeNull();
    expect(colorNote("#17635a", "choice")).toMatch(/^On dark pages links use #[0-9a-f]{6}, a lighter shade, so they can be read\.$/);
    expect(colorNote("#fff3b0", "light")).toMatch(/^Links use #[0-9a-f]{6}, a darker shade, so they can be read\.$/);
    expect(colorNote("gree", "choice")).toBeNull();
  });
});

describe("lookOf", () => {
  const none = { product_name: null, primary_color: null, theme: "choice", images: { logo: null, icon: null, picture: null } } as const;

  it("is what the server puts in the page", () => {
    expect(lookOf(before)).toMatchObject({
      name: "Harborline", tenant: null, branded: true, logo: "/brand/logo?v=1", icon: "/brand/logo?v=1",
      picture: null, primary: "#17635a", theme: "choice", powered_by: null,
    });
    expect(lookOf({ ...before, images: { ...before.images, icon: image("icon", "9") } }).icon).toBe("/brand/icon?v=9");
  });

  it("asks the server for a drawn icon", () => {
    const wide = { ...before, images: { ...before.images, logo: image("logo", "1", 120, 60) } };
    expect(lookOf(wide).icon).toMatch(/^\/brand\/icon/);
    expect(lookOf(none)).toMatchObject({ name: "mcp-forge", branded: false, logo: null, primary: null });
    expect(lookOf(none).icon).toMatch(/^\/brand\/icon/);
  });
});

describe("brandApi", () => {
  function api(answer: () => Response) {
    const calls: [string, RequestInit | undefined][] = [];
    const doFetch = vi.fn(async (url: string, init?: RequestInit) => (calls.push([url, init]), answer()));
    const signedOut = vi.fn();
    return { calls, signedOut, api: brandApi(makeConsoleClient({ fetch: doFetch, onSignedOut: signedOut }), doFetch) };
  }

  it("sends the file itself", async () => {
    const { api: a, calls } = api(() => Response.json(before));
    const f = file("logo.png");
    expect(await a.putImage("logo", f)).toEqual(before);
    expect(calls[0]?.[0]).toBe("/operator/v1/branding/logo");
    expect(calls[0]?.[1]).toMatchObject({ method: "PUT", body: f, credentials: "same-origin" });
    expect(new Headers(calls[0]?.[1]?.headers).get("x-mcp-forge")).toBe("1");
  });

  it("carries the server's field message", async () => {
    const { api: a } = api(() => Response.json({ error: { code: "invalid", message: "Invalid", fields: [{ field: "icon", message: "Too big." }] } }, { status: 422 }));
    await expect(a.putImage("icon", file("i.png"))).rejects.toMatchObject({ status: 422, fields: [{ field: "icon", message: "Too big." }] });
  });

  it("signs out when the session ended", async () => {
    const { api: a, signedOut } = api(() => Response.json({ error: { code: "unauthorized", message: "Sign in" } }, { status: 401 }));
    await expect(a.putImage("icon", file("i.png"))).rejects.toMatchObject({ status: 401 });
    expect(signedOut).toHaveBeenCalled();
  });
});
