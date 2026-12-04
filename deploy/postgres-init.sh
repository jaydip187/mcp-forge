#!/bin/sh
# Creates the hosted-mode roles and database (see postgres-roles.sql) with the
# placeholder passwords compose.hosted.yml uses.
set -e
psql -v ON_ERROR_STOP=1 -U postgres \
  -v app_password=app-password -v operator_password=operator-password \
  -f /roles.sql
