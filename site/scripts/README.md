# Maintaining the documentation

Edit the HTML between the body markers in each article under `site/docs`. The articles are the source for the site. The exception is `hosted/operator-endpoints.html`, which comes from the server's OpenAPI file and the dashboard's example helpers.

Use Node.js 22.18 or later from the repository root. Rebuild in this order.

```sh
node site/scripts/build-operator-reference.mjs
node site/scripts/split-docs.mjs --template-only
node site/scripts/build-docs-index.mjs
node --test site/scripts/docs.test.mjs site/js/closest.test.mjs site/js/anim.test.mjs
```

For a new page, add a title and any legacy section IDs to `docs-map.mjs`. The third entry on a group or page preserves its old directory if the sidebar label changes. Create the article at the resulting path with `<!-- body -->` and `<!-- /body -->` markers. Use unique `h3` IDs for the page outline and search links. Keep `--template-only` when refreshing the frame. The original single-page split is historical.

## Search and link previews

Add an entry to `docs-seo.mjs` for each new page before rebuilding. Keep existing URLs when expanding a guide. The template writes the canonical URL, social preview, structured data and sitemap. The separate index build updates in-page search. Commit the generated files alongside the source changes.

For homepage edits, keep the page title and description in sync with Open Graph and Twitter, and update the JSON-LD when a visible FAQ changes. See the [publication checklist](../../.github/SEO.md) for Search Console and repository settings.

## Downloadable examples

Keep the bundle and its test console screenshot in `site/examples/<slug>/`. Link the file as `<slug>.yaml` with the HTML download attribute in `site/docs/tutorials/example-library.html`. Include the data setup, a test prompt and expected output. Use a new demo database and environment references for credentials. Run `cargo test -p mcp-forge --test bundle_v2` to check that every project imports with read-only connections.

## Refreshing screenshots

1. Build the current UI and server. Use a disposable data directory for the Library tutorial and an isolated PostgreSQL database for Acme Studio. Use only fictional accounts and local demo values.
2. Follow the tutorials in order. Capture the running UI with the browser's screenshot tool. Most new full-page screenshots use a 1250 × 810 viewport at 1×. For a long dialog or result, capture the complete element. Check the result, including any notices, for private information. Capture key selection before issuance and the inventory after dismissing the one-time value.
3. Store the WebP file under `site/docs/img/examples`. Match the image dimensions, alt text and caption. The numbered outline coordinates are percentages of the image inside the link. Check alignment after every replacement. Opening the link should show the unmarked original.
4. Verify book 7 returns Kenneth Grahame, book 9 stops the chain, and the client key lists only book_card. Check the hosted catalog read with its own tenant key. Revoke the keys and stop the temporary services.

## Browser checks

Serve `site` over HTTP and open `/docs/`. Test search and direct links on a phone, tablet and desktop. Search for `Create an access key` and check that the matching API operation opens. Check copy buttons, theme switching, the mobile drawer and the previous and next links. The authentication player uses four common stages followed by the granted and denied alternatives. Test both outcomes, pause, replay, keyboard controls and reduced motion. All six transcript lines should remain readable without JavaScript.
