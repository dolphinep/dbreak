#!/usr/bin/env sh
# Build demo/shop.sqlite (the V4 `shop` schema adapted to SQLite) from
# demo/seed-sqlite.sql. Uses the sqlite3 CLI, or Python's sqlite3 module.
# The file is generated and git-ignored; run this again to reset it.
set -e
cd "$(dirname "$0")"
rm -f shop.sqlite
if command -v sqlite3 >/dev/null 2>&1; then
  sqlite3 shop.sqlite < seed-sqlite.sql
else
  python3 -I -c 'import sqlite3,sys; c=sqlite3.connect("shop.sqlite"); c.executescript(open("seed-sqlite.sql").read()); c.commit()'
fi
echo "demo sqlite ready: DATAFASTZ_SQLITE=demo/shop.sqlite"
