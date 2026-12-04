#!/usr/bin/env sh
# Start the demo MySQL 8 (port 33069, user/pass/db = breakfast) and load
# demo/seed-mysql.sql (the `shop` schema adapted to MySQL). Local Docker only.
# general_log is on so you can watch what the IDE sends:
#   docker exec bfz-datagrip-mysql tail -f /var/lib/mysql/general.log
set -e
cd "$(dirname "$0")"
docker rm -f bfz-datagrip-mysql >/dev/null 2>&1 || true
docker run -d --name bfz-datagrip-mysql -p 33069:3306 \
  -e MYSQL_ROOT_PASSWORD=breakfast -e MYSQL_USER=breakfast -e MYSQL_PASSWORD=breakfast \
  -e MYSQL_DATABASE=breakfast \
  mysql:8 --general-log=1 --general-log-file=/var/lib/mysql/general.log >/dev/null
# The entrypoint starts a temporary server first; wait for the real one (TCP).
until docker exec bfz-datagrip-mysql mysql -h127.0.0.1 -ubreakfast -pbreakfast -e 'select 1' breakfast >/dev/null 2>&1; do sleep 1; done
docker exec -i bfz-datagrip-mysql mysql -h127.0.0.1 -ubreakfast -pbreakfast breakfast < seed-mysql.sql 2>&1 >/dev/null \
  | grep -v 'Using a password' || true
echo "demo mysql up: DATAFASTZ_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast"
