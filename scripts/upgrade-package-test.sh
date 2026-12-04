#!/usr/bin/env bash
# Runs upgrade-package.py for real, with a throwaway key and stand-in programs in a throwaway folder, and
# checks what it wrote with other tools than the script's own: unzip, jq, and openssl called directly.
# The release runs this before it builds anything, so a runner whose openssl cannot sign stops the release early.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

mkdir scripts src licenses
cp "$here/upgrade-package.py" scripts/
cp "$here/../LICENSE" "$here/../THIRD-PARTY-NOTICES.md" .
cp "$here/../licenses/LGPL-2.1.txt" licenses/
printf '[package]\nname = "cms-harness"\nversion = "9.8.7"\n' > Cargo.toml
notes() { printf '{ "version": "9.8.7", "security": true, "back_to": "%s", "notes": { "zh": "测试用的一句话", "en": "A line for the test" }%s }\n' "$1" "${2:-}" > release.json; }
notes 9.0.0
for p in linux-x86_64 linux-arm64 macos-arm64; do printf 'the program for %s\n' "$p" > "$p.bin"; done
programs=(linux-x86_64=linux-x86_64.bin linux-arm64=linux-arm64.bin macos-arm64=macos-arm64.bin)
run() { python3 scripts/upgrade-package.py "$@"; }
# refused <words the refusal must contain> <command…>
refused() {
  local words=$1; shift
  if "$@" > refusal 2>&1; then echo "FAIL, not refused: $*"; exit 1; fi
  grep -q -- "$words" refusal || { echo "FAIL, refused without saying '$words': $*"; cat refusal; exit 1; }
}

run check v9.8.7 > /dev/null
refused "the tag is v9.8.8" run check v9.8.8
notes 9.9.0;                     refused "newer than" run check v9.8.7
notes 9.0.0 ', "backto": "1.0.0"'; refused "does not know" run check v9.8.7
notes 9.0.0

unset UPGRADE_SIGNING_KEY
refused "UPGRADE_SIGNING_KEY is not set" run build v9.8.7 2026-12-20 dist "${programs[@]}"
[ ! -e dist ] || { echo "FAIL: something was written without a key"; exit 1; }
UPGRADE_SIGNING_KEY=$(openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 2>/dev/null) \
  refused "not an Ed25519" run build v9.8.7 2026-12-20 dist "${programs[@]}"

export UPGRADE_SIGNING_KEY
UPGRADE_SIGNING_KEY=$(openssl genpkey -algorithm ed25519)
refused "exactly these platforms" run build v9.8.7 2026-12-20 dist "${programs[@]:0:2}"
refused "does not trust this key" run check v9.8.7 --key-in src
refused "does not trust this key" run build v9.8.7 2026-12-20 dist "${programs[@]}" --key-in src
[ ! -e dist ] || { echo "FAIL: something was written with a key the program does not trust"; exit 1; }
public=$(printf '%s\n' "$UPGRADE_SIGNING_KEY" | openssl pkey -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n')
echo "const KEY: &str = \"$public\";" > src/upgrade.rs
run check v9.8.7 --key-in src | grep -q "$public"
run build v9.8.7 2026-12-20 dist "${programs[@]}" --key-in src > built
grep -q "$public" built

[ "$(ls dist | sort | tr '\n' ' ')" = "cms-harness-v9.8.7-linux-arm64.upgrade.zip cms-harness-v9.8.7-linux-x86_64.upgrade.zip cms-harness-v9.8.7-macos-arm64.upgrade.zip latest.json latest.json.sig " ]
[ "$(wc -c < dist/latest.json.sig | tr -d ' ')" = 64 ]
printf '%s\n' "$UPGRADE_SIGNING_KEY" | openssl pkey -pubout -out public.pem
verify() { openssl pkeyutl -verify -pubin -inkey "$1" -rawin -in "$2" -sigfile dist/latest.json.sig > /dev/null 2>&1; }
verify public.pem dist/latest.json
openssl genpkey -algorithm ed25519 | openssl pkey -pubout -out other.pem
if verify other.pem dist/latest.json; then echo "FAIL: another key verifies the signature"; exit 1; fi
sed 's/"security": true/"security": false/' dist/latest.json > changed.json
if cmp -s changed.json dist/latest.json; then echo "FAIL: the test did not change the notes"; exit 1; fi
if verify public.pem changed.json; then echo "FAIL: changed notes still verify"; exit 1; fi

[ "$(jq -c '[.version, .date, .security, .back_to, .notes.zh, .notes.en, (.files | keys)]' dist/latest.json)" = \
  '["9.8.7","2026-12-20",true,"9.0.0","测试用的一句话","A line for the test",["linux-arm64","linux-x86_64","macos-arm64"]]' ]
for p in linux-x86_64 linux-arm64 macos-arm64; do
  zip=dist/cms-harness-v9.8.7-$p.upgrade.zip
  [ "$(unzip -Z1 "$zip" | LC_ALL=C sort | tr '\n' ' ')" = "LICENSE THIRD-PARTY-NOTICES.md cms-harness latest.json latest.json.sig licenses/LGPL-2.1.txt " ]
  mkdir "out-$p" && unzip -q "$zip" -d "out-$p"
  cmp "out-$p/cms-harness" "$p.bin"
  [ -x "out-$p/cms-harness" ]
  cmp "out-$p/latest.json" dist/latest.json
  cmp "out-$p/latest.json.sig" dist/latest.json.sig
  [ "$(openssl dgst -sha256 -r "$p.bin" | cut -d' ' -f1)" = "$(jq -r ".files[\"$p\"].sha256" dist/latest.json)" ]
  [ "$(wc -c < "$p.bin" | tr -d ' ')" = "$(jq -r ".files[\"$p\"].size" dist/latest.json)" ]
done

# Without `back_to` the notes have no such key at all.
printf '{ "version": "9.8.7", "security": false, "notes": { "zh": "测试", "en": "A test" } }\n' > release.json
run build v9.8.7 2026-12-20 dist2 "${programs[@]}" > /dev/null
[ "$(jq 'has("back_to")' dist2/latest.json)" = false ]
echo "upgrade-package: all checks passed with $(openssl version)"
