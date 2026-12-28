import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { AppSignIn } from "./AppSignIn";

const text = (on?: boolean) => renderToStaticMarkup(createElement(AppSignIn, { documents: on })).replace(/<[^>]+>/g, "").replace(/&#x27;/g, "'");

describe("how apps identify themselves", () => {
  it("says no setup is needed when client ID documents are on", () => {
    expect(text(true)).toBe(
      "App sign-in: Claude, ChatGPT and other apps can identify themselves with a client ID document. No setup needed.",
    );
  });

  it("says apps register themselves when they are off", () => {
    expect(text(false)).toBe("App sign-in: Client ID documents are off on this server, so apps register themselves when they connect.");
  });

  it("says nothing when the server doesn't tell", () => {
    expect(text(undefined)).toBe("");
  });
});
