-- Roles for mcp-forge hosted mode. Run once as a superuser, before
-- `mcp-forge migrate`, and replace the passwords:
--
--   psql "$ADMIN_URL" -v app_password=... -v operator_password=... \
--        -f deploy/postgres-roles.sql
--
-- forge_app serves all tenant traffic: row-level security applies to it, so
-- it sees one tenant's rows at a time. forge_operator runs tenant admin and
-- cross-tenant lookups and bypasses row-level security. mcp-forge refuses to
-- start if forge_app can bypass it (or is a superuser).
--
-- The migrations run as the database owner (the role that creates the
-- database below), which grants the two roles their table rights.

CREATE ROLE forge_app LOGIN NOBYPASSRLS NOSUPERUSER PASSWORD :'app_password';
CREATE ROLE forge_operator LOGIN BYPASSRLS NOSUPERUSER PASSWORD :'operator_password';
CREATE DATABASE mcp_forge;
