import { test } from "node:test";
import assert from "node:assert/strict";

const { searchDocs, closestPages } = await import("./closest.js");

const idx = [
  { path: "introduction/installation.html", title: "Installation", headings: ["First run"], text: "Install with one command and sign in." },
  { path: "hosted/sign-in.html", title: "Sign-in", headings: ["Single sign-on (SSO)", "Passwords"], text: "How people sign in to a tenant." },
  { path: "hosted/tenants.html", title: "Tenants", headings: ["Create a tenant"], text: "Each tenant has its own people." },
  { path: "sources/sql.html", title: "SQL", headings: ["Saved queries"], text: "Publish a query with typed parameters." },
];

test("a title match ranks above heading and text matches", () => {
  const r = searchDocs(idx, "sign");
  assert.equal(r[0].path, "hosted/sign-in.html");
  assert.ok(r.some((e) => e.path === "introduction/installation.html"), "text match still listed");
});

test("search ignores case", () => {
  assert.equal(searchDocs(idx, "SQL")[0].path, "sources/sql.html");
});

test("no match, no results; empty query, no results", () => {
  assert.deepEqual(searchDocs(idx, "zzz"), []);
  assert.deepEqual(searchDocs(idx, "   "), []);
});

test("at most eight results", () => {
  const many = Array.from({ length: 20 }, (_, i) => ({ path: `p${i}.html`, title: `Tool ${i}`, headings: [], text: "" }));
  assert.equal(searchDocs(many, "tool").length, 8);
});

test("a missing docs path suggests the closest pages", () => {
  const r = closestPages(idx, "/mcp-forge/docs/hosting/sso-setup");
  assert.ok(r.length <= 3);
  assert.ok(r.some((e) => e.path === "hosted/sign-in.html"), JSON.stringify(r.map((e) => e.path)));
});

test("closest pages always offers something", () => {
  assert.equal(closestPages(idx, "/mcp-forge/docs/qqq").length, 3);
});

test("near spellings of a group count, and so does the page text", () => {
  const plain = [
    { path: "introduction/installation.html", title: "Installation", headings: [], text: "Install it." },
    { path: "hosted/overview.html", title: "Overview", headings: [], text: "Many tenants." },
    { path: "hosted/sign-in.html", title: "Sign-in", headings: ["Passwords"], text: "Tenants can use SSO with their identity provider." },
  ];
  const r = closestPages(plain, "/mcp-forge/docs/hosting/sso-setup");
  assert.equal(r[0].path, "hosted/sign-in.html");
  assert.equal(r[1].path, "hosted/overview.html");
});
