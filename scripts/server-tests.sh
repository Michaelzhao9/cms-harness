#!/bin/sh
# The tests that need a database server: starts a Postgres 18 and a MySQL 5.7 in Docker (and a Postgres 10 and 9.6
# for the oldest-version test), runs them against those, and removes the containers again, also when a test fails or
# the run is stopped. Each test empties its database first, so nothing here may point at data anyone wants. Only
# images that need no licence accepted are started; SQL Server and Oracle are not.
#
#   scripts/server-tests.sh                 # all of them
#   scripts/server-tests.sh some_test_name  # what `cargo test` takes after the tests' names
#
# The last line is always `SERVER TESTS: ran N, failed M`, a stopped run's too. It exits 0 only when every test ran
# and passed: a container that did not start, a test that failed, a test program that did not build or ended early,
# no test at all (a name that matches none) or a stop is not 0.
#
# Ports, when the default ones are taken: HC_TEST_PG_PORT, HC_TEST_MYSQL_PORT, HC_TEST_PG10_PORT, HC_TEST_PG96_PORT.
set -u
cd "$(dirname "$0")/.."
pw=hc-test-only
pg=hc-server-tests-pg my=hc-server-tests-my pg10=hc-server-tests-pg10 pg96=hc-server-tests-pg96
pg_port=${HC_TEST_PG_PORT:-55432} my_port=${HC_TEST_MYSQL_PORT:-53306}
pg10_port=${HC_TEST_PG10_PORT:-55410} pg96_port=${HC_TEST_PG96_PORT:-55496}
out=$(mktemp)

# A Docker that cannot start containers leaves its commands waiting without end: each gets a limit, and one that
# reaches it fails.
within() { perl -e 'alarm shift; exec @ARGV' "$@"; }
gone() { within 60 docker rm -f "$pg" "$my" "$pg10" "$pg96" >/dev/null 2>&1 || true; rm -f "$out" "$out.status"; }
# What the test programs have said so far: `test result: ok. 6 passed; 1 failed; …`, one line for each that ran to
# its end.
counted() {
	ran=$(awk '/^test result:/ { n += $4 + $6 } END { print n + 0 }' "$out")
	failed=$(awk '/^test result:/ { n += $6 } END { print n + 0 }' "$out")
}
trap gone EXIT
trap 'counted; echo "stopped" >&2; echo "SERVER TESTS: ran $ran, failed $failed"; exit 130' INT TERM
within 60 docker rm -f "$pg" "$my" "$pg10" "$pg96" >/dev/null 2>&1

# Nothing was run: said, and not 0.
unstarted() {
	echo "$1 did not start:" >&2
	within 10 docker logs --tail 20 "$1" >&2 2>&1
	echo "SERVER TESTS: ran 0, failed 0"
	exit 1
}

# A first run pulls the image: minutes.
postgres() { within 900 docker run -d --rm --name "$1" -e POSTGRES_PASSWORD=$pw -e POSTGRES_DB=hc_test -p "127.0.0.1:$2:5432" "$3" >/dev/null || unstarted "$1"; }
postgres "$pg" "$pg_port" postgres:18
postgres "$pg10" "$pg10_port" postgres:10-alpine
postgres "$pg96" "$pg96_port" postgres:9.6-alpine
# MySQL 5.7 has no image for ARM: on an ARM Mac it runs emulated, and takes a minute or so to start.
within 900 docker run -d --rm --name "$my" --platform linux/amd64 -e MYSQL_ROOT_PASSWORD=$pw -e MYSQL_DATABASE=hc_test -p "127.0.0.1:$my_port:3306" mysql:5.7 >/dev/null || unstarted "$my"

# Each image first starts a server of its own to set the database up, reachable only inside: ready is when the
# real one answers over TCP.
ready() {
	name=$1
	shift
	i=0
	until within 10 docker exec "$name" "$@" >/dev/null 2>&1; do
		i=$((i + 1))
		[ $i -lt 300 ] || unstarted "$name"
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
{
	# owndb_review: all but five of its tests need these servers (the five read no server: E10, E17's address, E17's
	# SQLite file, E20, F4's names).
	cargo test --no-fail-fast --test owndb_servers --test appforms_kinds --test owncoll_servers --test owndb_review -- "$@" 2>&1
	echo $? >"$out.status"
} | tee "$out"
status=$(cat "$out.status")
counted
[ "$status" = 0 ] || [ "$failed" != 0 ] || echo "cargo test ended with $status: a test program did not build or ended early" >&2
[ "$ran" != 0 ] || echo "no test ran: nothing matches the name given" >&2
echo "SERVER TESTS: ran $ran, failed $failed"
[ "$status" = 0 ] && [ "$failed" = 0 ] && [ "$ran" != 0 ]
