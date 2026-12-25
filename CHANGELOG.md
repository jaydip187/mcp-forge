# Changelog

## 0.6.2 (2026-12-25)

- In hosted mode, taking database rights (`db_connections`, `curated_write`, `run_sql`) from a tenant now stops its existing tools on their next call. Before, rights were only checked when a tool was saved. Without `curated_write`, tools that read keep working. If a tenant already lacks a right its tools need, those tools stop after this update until you turn the right on.

## 0.6.1 (2026-12-25)

- Redis tools work again by themselves after Redis restarts or drops the connection. Before, they failed until mcp-forge was restarted.
- In hosted mode, a tenant's page keeps showing the project you chose when its list refreshes. Before, it could switch to another one, so a click could change the wrong project's tool.
- Project pickers show the address name too when two projects have the same name.
- In hosted mode, the sign-in and database forms suggest `sealed:` secrets, the only kind that works there.

## 0.6.0 (2026-12-25)

### New in hosted mode

- **Approvals.** A call that needs approval waits until someone allows it, in the tenant portal, the operator dashboard or the API. A webhook can announce it.
- **A new sign-in.** One sign-in page serves every tenant, administrators can let users sign in with a password, and people can change their own.
- **Your own brand.** Set a product name, logo, browser icon, sign-in picture and colour once, for every page and for the name MCP clients show.
- **User check.** The product behind a shared project confirms that a person exists before a tenant gives them that project.
- **One operator workspace.** The dashboard has its own accounts, and Settings has API tokens and a reference for every operator endpoint.
- **Shared projects.** Publish your own projects to tenants in versions, and roll updates out with a status you can retry.

### Before you update hosted mode

- Back up the database, then run `mcp-forge migrate`.
- **Tenant subdomains are gone.** Tenants are reached at `/t/<tenant>/` or on their own verified domain. Update saved addresses and MCP clients that use a subdomain.
- **The dashboard asks for a username and password** instead of a pasted token. API tokens still work for the API.
- **Adding a person now needs their email**, and new usernames end with the tenant's slug.

### Also changed

- The dashboard skips ngrok's warning page, and says so when a proxy or tunnel answers instead of the server.
- The guide covers all of this with new screenshots, and the website has a new look.
