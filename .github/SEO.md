# Search and discovery after a site release

## Check the published version

The [Pages workflow](workflows/pages.yml) deploys the contents of `site/` when site changes land on `master`. After deployment, open the [homepage](https://jaydip187.github.io/mcp-forge/#guides) and test the six guide links. Check that the [sitemap](https://jaydip187.github.io/mcp-forge/sitemap.xml) includes the new articles.

## Google Search Console

1. In [Search Console](https://search.google.com/search-console/), select or add the URL-prefix property `https://jaydip187.github.io/mcp-forge/`. If verification is required, place the HTML verification file supplied by Google in `site/`, deploy it, then select Verify. Keep the verification file in place.
2. In Sitemaps, submit `sitemap.xml` under that prefix. Check the processing status and any errors.
3. Inspect the homepage and the OpenAPI, Postman and PostgreSQL guides. Check the indexed URL, crawl status and selected canonical. Request indexing for key updated pages if needed.

Google looks for [robots.txt at the host root](https://developers.google.com/crawling/docs/robots-txt/create-robots-txt). This project publishes under `/mcp-forge/`. Its copy of `robots.txt` cannot control the host. If you maintain the separate `jaydip187.github.io` site, preserve its existing rules and add this line to its root `robots.txt` if absent.

```text
Sitemap: https://jaydip187.github.io/mcp-forge/sitemap.xml
```

## Help developers find the examples

- In the GitHub repository’s About settings, retain the project homepage and add `openapi`, `swagger`, `model-context-protocol` and `mcp-server` to the existing topics.
- Check the MCP Registry entry against [server.json](../server.json). Check Awesome MCP Servers for an existing listing before submitting.
- Share examples where project announcements are welcome. For a developer article, show how the [OpenAPI example](https://jaydip187.github.io/mcp-forge/docs/sources/openapi-and-imports.html#example-spec) fixes the organization while letting the agent pick a repository. Include the actual test result.

## Measure the first month

Record the release date. After a week, check indexing and sitemap errors. After 28 days, compare clicks, impressions and click-through rate with the previous 28 days in the [Performance report](https://support.google.com/webmasters/answer/7576553). Inspect individual pages and queries. Separate searches for the project name from searches such as “OpenAPI to MCP” and “PostgreSQL MCP server”. Use the questions people search for to choose the next example or clarify a title.
