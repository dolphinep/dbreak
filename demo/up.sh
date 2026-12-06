#!/usr/bin/env sh
# Start the demo Postgres (port 55439, user/pass/db = breakfast) and load demo/seed.sql
# plus demo/seed-erd.sql (the `shop` schema for the ERD) and demo/seed-w2c.sql
# (`reports`: a view and a function for Go to anything / Find in files) and demo/seed-w4b.sql
# (`cafe`: an enum, booleans, dates, jsonb, bytea and Thai text for the W4b cell editors) and
# demo/seed-x6.sql (a CHECK + a trigger on shop.orders for the X6 Structure tab).
# log_statement=all so you can watch what the IDE sends: docker logs -f bfz-datagrip-pg
set -e
cd "$(dirname "$0")"
docker rm -f bfz-datagrip-pg >/dev/null 2>&1 || true
docker run -d --name bfz-datagrip-pg -p 55439:5432 \
  -e POSTGRES_USER=breakfast -e POSTGRES_PASSWORD=breakfast -e POSTGRES_DB=breakfast \
  postgres:16-alpine -c log_statement=all >/dev/null
until docker exec bfz-datagrip-pg pg_isready -U breakfast >/dev/null 2>&1; do sleep 1; done
docker exec -i bfz-datagrip-pg psql -U breakfast -d breakfast -q < seed.sql
docker exec -i bfz-datagrip-pg psql -U breakfast -d breakfast -q -v ON_ERROR_STOP=1 < seed-erd.sql
docker exec -i bfz-datagrip-pg psql -U breakfast -d breakfast -q -v ON_ERROR_STOP=1 < seed-w2c.sql
docker exec -i bfz-datagrip-pg psql -U breakfast -d breakfast -q -v ON_ERROR_STOP=1 < seed-w4b.sql
docker exec -i bfz-datagrip-pg psql -U breakfast -d breakfast -q -v ON_ERROR_STOP=1 < seed-x6.sql
echo "demo db up: PGHOST=127.0.0.1 PGPORT=55439 PGUSER=breakfast PGPASSWORD=breakfast PGDATABASE=breakfast"
