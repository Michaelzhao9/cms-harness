#!/bin/sh
# The tests that need a database server: starts a Postgres 18 and a MySQL 5.7 in Docker (and a Postgres 10 and 9.6
# for the oldest-version test), runs them against those, and removes the containers again, also when a test fails or
# the run is stopped. Each test empties its database first, so nothing here may point at data anyone wants.
#
#   scripts/server-tests.sh                 # all of them
#   scripts/server-tests.sh some_test_name  # what `cargo test` takes after the tests' names
#
# Ports, when the default ones are taken: HC_TEST_PG_PORT, HC_TEST_MYSQL_PORT, HC_TEST_PG10_PORT, HC_TEST_PG96_PORT.
set -eu
cd "$(dirname "$0")/.."
pw=hc-test-only
pg=hc-server-tests-pg my=hc-server-tests-my pg10=hc-server-tests-pg10 pg96=hc-server-tests-pg96
pg_port=${HC_TEST_PG_PORT:-55432} my_port=${HC_TEST_MYSQL_PORT:-53306}
pg10_port=${HC_TEST_PG10_PORT:-55410} pg96_port=${HC_TEST_PG96_PORT:-55496}

gone() { docker rm -f "$pg" "$my" "$pg10" "$pg96" >/dev/null 2>&1 || true; }
trap gone EXIT
trap 'exit 130' INT TERM
gone

postgres() { docker run -d --rm --name "$1" -e POSTGRES_PASSWORD=$pw -e POSTGRES_DB=hc_test -p "127.0.0.1:$2:5432" "$3" >/dev/null; }
postgres "$pg" "$pg_port" postgres:18
postgres "$pg10" "$pg10_port" postgres:10-alpine
postgres "$pg96" "$pg96_port" postgres:9.6-alpine
# MySQL 5.7 has no image for ARM: on an ARM Mac it runs emulated, and takes a minute or so to start.
docker run -d --rm --name "$my" --platform linux/amd64 -e MYSQL_ROOT_PASSWORD=$pw -e MYSQL_DATABASE=hc_test -p "127.0.0.1:$my_port:3306" mysql:5.7 >/dev/null

# Each image first starts a server of its own to set the database up, reachable only inside: ready is when the
# real one answers over TCP.
ready() {
	name=$1
	shift
	i=0
	until docker exec "$name" "$@" >/dev/null 2>&1; do
		i=$((i + 1))
		if [ $i -ge 300 ]; then
			echo "$name did not start in 5 minutes:" >&2
			docker logs --tail 20 "$name" >&2
			exit 1
		fi
		sleep 1
	done
}
for name in "$pg" "$pg10" "$pg96"; do
	ready "$name" pg_isready -h 127.0.0.1 -U postgres
done
ready "$my" mysqladmin ping -h 127.0.0.1 -uroot -p$pw --silent

export HC_TEST_PG_URL="postgres://postgres:$pw@127.0.0.1:$pg_port/hc_test"
export HC_TEST_MYSQL_URL="mysql://root:$pw@127.0.0.1:$my_port/hc_test"
export HC_TEST_PG_OLDEST_URL="postgres://postgres:$pw@127.0.0.1:$pg10_port/hc_test"
export HC_TEST_PG_TOO_OLD_URL="postgres://postgres:$pw@127.0.0.1:$pg96_port/hc_test"
cargo test --test owndb_servers --test appforms_kinds --test owncoll_servers -- "$@"
