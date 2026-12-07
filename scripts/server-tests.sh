#!/bin/sh
# The tests that need a database server: starts a Postgres 18 and a MySQL 5.7 in Docker (and a Postgres 10 and 9.6
# for the oldest-version test), runs them against those, and removes the containers again, also when a test fails or
# the run is stopped. Each test empties its database first, so nothing here may point at data anyone wants. Only
# images that need no licence accepted are started, unless whoever runs it accepts one (ACCEPT_EULA below).
#
#   scripts/server-tests.sh                 # all of them
#   scripts/server-tests.sh some_test_name  # what `cargo test` takes after the tests' names
#
# The last line is always `SERVER TESTS: ran N, failed M`, a stopped run's too. It exits 0 only when every test ran
# and passed: a container that did not start, a test that failed, a test program that did not build or ended early,
# no test at all (a name that matches none) or a stop is not 0.
#
# Ports, when the default ones are taken: HC_TEST_PG_PORT, HC_TEST_MYSQL_PORT, HC_TEST_PG10_PORT, HC_TEST_PG96_PORT.
#
# Through ODBC (`odbc:` addresses), in a Rust container with the drivers, nothing installed on this machine:
#
#   ODBC=1          the same tests again through psqlODBC and MariaDB's driver, and tests/owndb_odbc.rs; not
#                   appforms_kinds, as the back office's Data pages are refused through `odbc:` (README).
#   ORACLE=1        with ODBC=1, also Oracle Free 23 through Oracle's Instant Client (from Oracle's package
#                   repository). Oracle's terms for both apply as Oracle publishes them.
#   ACCEPT_EULA=Y   with ODBC=1, also SQL Server 2022 through FreeTDS. Microsoft's image runs only once its licence
#                   is accepted: setting this yourself is accepting it. This script never sets it.
#   KEEP=1          keeps the container's build folder and downloaded crates, so a next run compiles less.
set -u
cd "$(dirname "$0")/.."
pw=hc-test-only
pg=hc-server-tests-pg my=hc-server-tests-my pg10=hc-server-tests-pg10 pg96=hc-server-tests-pg96
pg_port=${HC_TEST_PG_PORT:-55432} my_port=${HC_TEST_MYSQL_PORT:-53306}
pg10_port=${HC_TEST_PG10_PORT:-55410} pg96_port=${HC_TEST_PG96_PORT:-55496}
odbc=${ODBC:-} oracle= mssql=
net=hc-server-tests ora=hc-server-tests-ora ms=hc-server-tests-mssql build=hc-server-tests-build
# SQL Server's and Oracle's: theirs must have capitals and digits.
pw2=HcTestOnly1
out=$(mktemp)

# A Docker that cannot start containers leaves its commands waiting without end: each gets a limit, and one that
# reaches it fails.
within() { perl -e 'alarm shift; exec @ARGV' "$@"; }
gone() {
	within 60 docker rm -f "$pg" "$my" "$pg10" "$pg96" "$ora" "$ms" "$build" >/dev/null 2>&1 || true
	within 60 docker network rm $net >/dev/null 2>&1 || true
	[ "${KEEP:-}" = 1 ] || within 60 docker volume rm $net-target $net-cargo $net-oracle >/dev/null 2>&1 || true
	rm -f "$out" "$out.status"
}
# What the test programs have said so far: `test result: ok. 6 passed; 1 failed; …`, one line for each that ran to
# its end.
counted() {
	ran=$(awk '/^test result:/ { n += $4 + $6 } END { print n + 0 }' "$out")
	failed=$(awk '/^test result:/ { n += $6 } END { print n + 0 }' "$out")
}
trap gone EXIT
trap 'counted; echo "stopped" >&2; echo "SERVER TESTS: ran $ran, failed $failed"; exit 130' INT TERM
within 60 docker rm -f "$pg" "$my" "$pg10" "$pg96" "$ora" "$ms" "$build" >/dev/null 2>&1
within 60 docker network rm $net >/dev/null 2>&1

# Nothing was run: said, and not 0.
unstarted() {
	echo "$1 did not start:" >&2
	within 10 docker logs --tail 20 "$1" >&2 2>&1
	echo "SERVER TESTS: ran 0, failed 0"
	exit 1
}

if [ "$odbc" = 1 ]; then
	[ "${ORACLE:-}" = 1 ] && oracle=1
	if [ "${ACCEPT_EULA:-}" = Y ]; then
		mssql=1
	else
		echo "SQL Server: skipped. Its image runs only once Microsoft's licence is accepted, and that is yours to do: set ACCEPT_EULA=Y yourself to run it."
	fi
else
	echo "Through ODBC: not run (ODBC=1 runs it)."
fi

# A first run pulls the image: minutes.
postgres() { within 900 docker run -d --rm --name "$1" -e POSTGRES_PASSWORD=$pw -e POSTGRES_DB=hc_test -p "127.0.0.1:$2:5432" "$3" >/dev/null || unstarted "$1"; }
postgres "$pg" "$pg_port" postgres:18
postgres "$pg10" "$pg10_port" postgres:10-alpine
postgres "$pg96" "$pg96_port" postgres:9.6-alpine
# MySQL 5.7 has no image for ARM: on an ARM Mac it runs emulated, and takes a minute or so to start.
within 900 docker run -d --rm --name "$my" --platform linux/amd64 -e MYSQL_ROOT_PASSWORD=$pw -e MYSQL_DATABASE=hc_test -p "127.0.0.1:$my_port:3306" mysql:5.7 >/dev/null || unstarted "$my"

if [ "$odbc" = 1 ]; then
	# The servers above, and these, reached from the build container by name.
	within 60 docker network create $net >/dev/null || unstarted $net
	for name in "$pg" "$my" "$pg10" "$pg96"; do within 60 docker network connect $net "$name" || unstarted "$name"; done
	if [ "$oracle" = 1 ]; then
		within 900 docker run -d --rm --name "$ora" --network $net -e ORACLE_PASSWORD=$pw2 -e APP_USER=hc -e APP_USER_PASSWORD=$pw2 gvenzl/oracle-free:23-slim-faststart >/dev/null || unstarted "$ora"
		within 900 docker run --rm -v $net-oracle:/out oraclelinux:9-slim sh -c '[ -d /out/oracle ] || {
			microdnf -y install oracle-instantclient-release-23ai-el9 && microdnf -y install oracle-instantclient-odbc &&
			cp -a /usr/lib/oracle /out/; } >/dev/null' || unstarted "Oracle's client"
	fi
	# `-e ACCEPT_EULA` passes on the value of whoever runs this, as it is.
	if [ "$mssql" = 1 ]; then
		within 900 docker run -d --rm --name "$ms" --network $net --platform linux/amd64 -e ACCEPT_EULA -e MSSQL_SA_PASSWORD=$pw2 \
			mcr.microsoft.com/mssql/server:2022-latest >/dev/null || unstarted "$ms"
	fi
	within 900 docker run -d --rm --name "$build" --network $net -v "$PWD:/src:ro" -v $net-target:/target -v $net-cargo:/usr/local/cargo/registry \
		-v $net-oracle:/opt/oracle:ro -e CARGO_TARGET_DIR=/target -e CARGO_PROFILE_DEV_DEBUG=0 rust:1-trixie sleep infinity >/dev/null || unstarted "$build"
	# Oracle's client wants `libaio.so.1`, which Debian 13 names `libaio.so.1t64`.
	within 900 docker exec "$build" sh -c 'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -qq -y odbc-postgresql odbc-mariadb tdsodbc libaio1t64 &&
		aio=$(find /usr/lib -name libaio.so.1t64 | head -1) && ln -sf "$aio" "${aio%t64}"' >/dev/null || unstarted "$build"
	# Compiled while the servers start.
	docker exec -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-}" -w /src "$build" sh -c '[ -n "$CARGO_BUILD_JOBS" ] || unset CARGO_BUILD_JOBS
		cargo test --locked --no-run --test owndb_servers --test owncoll_servers --test owndb_review --test owndb_odbc 2>&1 | grep -E "^(error|warning)" -A5; exit 0' &
	compiling=$!
fi

# Compiled while the servers start: the tests begin as soon as the servers answer, not minutes after (an emulated
# MySQL that answered then may not answer by then).
cargo test --no-run --test owndb_servers --test appforms_kinds --test owncoll_servers --test owndb_review 2>&1 | grep -E "^(error|warning)" -A5

# Each image first starts a server of its own to set the database up, reachable only inside: ready is when the
# real one answers over TCP. Oracle's makes its user after its server answers: ready is when its log says so.
ready() {
	name=$1
	shift
	i=0
	until within 10 "$@" >/dev/null 2>&1; do
		i=$((i + 1))
		[ $i -lt 300 ] || unstarted "$name"
		sleep 1
	done
}
for name in "$pg" "$pg10" "$pg96"; do
	ready "$name" docker exec "$name" pg_isready -h 127.0.0.1 -U postgres
done
ready "$my" docker exec "$my" mysqladmin ping -h 127.0.0.1 -uroot -p$pw --silent
[ "$oracle" = 1 ] && ready "$ora" sh -c "docker logs $ora 2>&1 | grep -q 'DATABASE IS READY TO USE'"
[ "$mssql" = 1 ] && ready "$ms" docker exec "$ms" /opt/mssql-tools18/bin/sqlcmd -C -b -S localhost -U sa -P $pw2 -Q "IF DB_ID('hc_test') IS NULL CREATE DATABASE hc_test"
# Not while the native tests run: they time things.
[ "$odbc" = 1 ] && wait $compiling

export HC_TEST_PG_URL="postgres://postgres:$pw@127.0.0.1:$pg_port/hc_test"
export HC_TEST_MYSQL_URL="mysql://root:$pw@127.0.0.1:$my_port/hc_test"
export HC_TEST_PG_OLDEST_URL="postgres://postgres:$pw@127.0.0.1:$pg10_port/hc_test"
export HC_TEST_PG_TOO_OLD_URL="postgres://postgres:$pw@127.0.0.1:$pg96_port/hc_test"
{
	# owndb_review: all but six of its tests need these servers (the six read no server: E10, E17's address, E17's
	# SQLite file, E20, F4's names, F11's run that can never be asked after).
	cargo test --no-fail-fast --test owndb_servers --test appforms_kinds --test owncoll_servers --test owndb_review -- "$@" 2>&1
	echo $? >"$out.status"
} | tee "$out"
status=$(cat "$out.status")

if [ "$odbc" = 1 ]; then
	# The same programs through ODBC, then owndb_odbc. Each program's `test result:` line is passed on as it is, so
	# the count below takes them in.
	{
		docker exec -i -e PW=$pw -e PW2=$pw2 -e ORA="$oracle" -e MSSQL="$mssql" -e PG="$pg" -e MY="$my" -e PG10="$pg10" -e PG96="$pg96" \
			-e OR="$ora" -e MS="$ms" -w /src "$build" bash -s -- "$@" <<'EOF'
set -u
lib=$(dirname "$(find /usr/lib -name psqlodbcw.so | head -1)")
pg() { echo "odbc:Driver=$lib/psqlodbcw.so;Server=$1;Port=5432;Database=hc_test;UID=postgres;PWD=$PW"; }
my="odbc:Driver=$lib/libmaodbc.so;Server=$MY;Port=3306;Database=hc_test;UID=root;PWD=$PW"
ms="odbc:Driver=$lib/libtdsodbc.so;Server=$MS;Port=1433;Database=hc_test;UID=sa;PWD=$PW2;TDS_Version=7.4"
status=0
run() { # what, VAR=value..., then cargo's arguments after --
	local what=$1 t0=$SECONDS vars=()
	shift
	while [ "$1" != -- ]; do vars+=("$1"); shift; done
	shift
	env "${vars[@]}" cargo test --locked --no-fail-fast "$@" >/tmp/run.log 2>&1 || status=1
	echo "== $what, through ODBC ($((SECONDS - t0)) s)"
	grep -a -E "^test result:|^(RAN with|SKIPPED)" /tmp/run.log
	grep -a -E "^test .*FAILED|panicked at" -A2 /tmp/run.log | cut -c1-300 | head -40
}
run "owndb_servers, owncoll_servers, owndb_review" HC_TEST_PG_URL="$(pg "$PG")" HC_TEST_MYSQL_URL="$my" \
	HC_TEST_PG_OLDEST_URL="$(pg "$PG10")" HC_TEST_PG_TOO_OLD_URL="$(pg "$PG96")" -- \
	--test owndb_servers --test owncoll_servers --test owndb_review -- "$@"
# With the native addresses, to compare what each reads.
odbc=(HC_TEST_PG_URL="postgres://postgres:$PW@$PG:5432/hc_test" HC_TEST_MYSQL_URL="mysql://root:$PW@$MY:3306/hc_test" HC_TEST_ODBC_PG_URL="$(pg "$PG")" HC_TEST_ODBC_MYSQL_URL="$my")
[ "$MSSQL" = 1 ] && odbc+=(HC_TEST_ODBC_MSSQL_URL="$ms")
run "owndb_odbc: Postgres, MySQL$([ "$MSSQL" = 1 ] && echo ', SQL Server')" "${odbc[@]}" -- --test owndb_odbc -- "$@"
# Oracle's client in a process of its own: its library is loaded only where it is used.
if [ "$ORA" = 1 ]; then
	driver=$(ls /opt/oracle/oracle/*/client64/lib/libsqora.so.* | head -1)
	run "owndb_odbc: Oracle" HC_TEST_ODBC_ORACLE_URL="odbc:Driver=$driver;DBQ=//$OR:1521/FREEPDB1;UID=hc;PWD=$PW2" NLS_LANG=.AL32UTF8 \
		LD_LIBRARY_PATH="$(dirname "$driver")" -- --test owndb_odbc -- "$@"
fi
exit $status
EOF
		echo $? >"$out.status"
	} | tee -a "$out"
	[ "$(cat "$out.status")" = 0 ] || status=1
fi

counted
[ "$status" = 0 ] || [ "$failed" != 0 ] || echo "cargo test ended with $status: a test program did not build or ended early" >&2
[ "$ran" != 0 ] || echo "no test ran: nothing matches the name given" >&2
echo "SERVER TESTS: ran $ran, failed $failed"
[ "$status" = 0 ] && [ "$failed" = 0 ] && [ "$ran" != 0 ]
