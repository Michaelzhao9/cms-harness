#!/usr/bin/env bash
# Attaches a release's notes, signature and upgrade packages to the release of the same tag on Gitee, where
# servers inside China download them. The tag must already be on Gitee.
#
#   GITEE_TOKEN=… gitee-release.sh <tag> <commit> <folder holding latest.json, latest.json.sig and *.upgrade.zip>
#
# `latest.json` is attached last and removed first: a release on Gitee that has no `latest.json` is one that
# is not finished, and the program takes it as no answer. So this can stop anywhere and be run again.
# Ends by fetching the release the way the program will, without the token, and comparing every byte.
set -euo pipefail
tag=$1 commit=$2 dir=$3
repo=${GITEE_REPO:-mr_z1111/cms-harness}
web=${GITEE_WEB:-https://gitee.com}
api=$web/api/v5/repos/$repo
[ -n "${GITEE_TOKEN:-}" ] || { echo "gitee-release: GITEE_TOKEN is not set" >&2; exit 1; }

# call <METHOD> <path under the repository> [curl options…]: prints the answer, stops on anything but success.
call() {
  local method=$1 path=$2; shift 2
  curl -sS --fail-with-body --max-time 600 -X "$method" -H "Authorization: Bearer $GITEE_TOKEN" "$@" "$api$path" \
    || { echo "gitee-release: $method $path failed" >&2; exit 1; }
}

# upload <file>: attaches it to the release and prints Gitee's answer. From GitHub's runners this crosses the
# border and can crawl (the first release took more than ten minutes for 15 MB and was cut off): it is given
# forty minutes, and given up on sooner only when it stalls. Not tried again by itself: a second copy under
# the same name would be worse than a run that stops, and this script can be run again.
upload() {
  local f=$1 answer
  answer=$(mktemp)
  curl -sS --fail-with-body --max-time 2400 --speed-limit 1000 --speed-time 300 -X POST -H "Authorization: Bearer $GITEE_TOKEN" -F "file=@$f" \
      -o "$answer" -w '  sent at %{speed_upload} bytes a second, %{time_total}s\n' "$api/releases/$id/attach_files" >&2 \
    || { echo "gitee-release: POST /releases/$id/attach_files failed" >&2; cat "$answer" >&2; exit 1; }
  cat "$answer"
  rm -f "$answer"
}

files=("$dir"/*.upgrade.zip "$dir/latest.json.sig" "$dir/latest.json")
for f in "${files[@]}"; do [ -s "$f" ] || { echo "gitee-release: $f is missing or empty" >&2; exit 1; }; done
[ "${#files[@]}" = 5 ] || { echo "gitee-release: expected three upgrade packages in $dir, found $((${#files[@]} - 2))" >&2; exit 1; }

# Gitee answers `null` for a tag that has no release yet.
id=$(call GET "/releases/tags/$tag" | jq -r '.id // empty')
if [ -z "$id" ]; then
  body=$(jq -r '"\(.notes.zh)\n\n\(.notes.en)"' "$dir/latest.json")
  id=$(jq -n --arg tag "$tag" --arg body "$body" --arg commit "$commit" \
      '{tag_name: $tag, name: $tag, body: $body, target_commitish: $commit, prerelease: false}' \
    | call POST /releases -H 'Content-Type: application/json' --data-binary @- | jq -r '.id // empty')
  [ -n "$id" ] || { echo "gitee-release: Gitee made no release for $tag" >&2; exit 1; }
fi

# What an earlier run left under these names goes first, `latest.json` before the rest.
names=$(printf '%s\n' "${files[@]##*/}" | jq -R . | jq -sc .)
stale=$(call GET "/releases/$id/attach_files?per_page=100" \
  | jq -r --argjson names "$names" '[.[] | select(.name as $n | $names | index($n))] | sort_by(.name != "latest.json") | .[].id')
for old in $stale; do call DELETE "/releases/$id/attach_files/$old" > /dev/null; done
# ponytail: packages of older releases stay on Gitee, and Gitee allows a repository 1 GB of attachments in all
# (about 20 releases). When an upload is refused for that, delete the old releases' packages here.
for f in "${files[@]}"; do
  name=$(basename "$f")
  [ "$(upload "$f" | jq -r '.name // empty')" = "$name" ] \
    || { echo "gitee-release: Gitee did not take $name" >&2; exit 1; }
  echo "attached $name"
done

# The addresses the program uses, with no token. `latest` must now be this release.
# (Gitee counts requests without a token by address, and a runner's address is shared: when it says the
# count is used up, the same question is asked with the token, which proves less but stops no release.)
latest=$({ curl -sS --fail --max-time 60 "$api/releases/latest" || call GET /releases/latest; } | jq -r '.tag_name // empty')
[ "$latest" = "$tag" ] || { echo "gitee-release: Gitee's latest release is '$latest', not $tag" >&2; exit 1; }
for f in "${files[@]}"; do
  name=$(basename "$f")
  curl -sS --fail -L --max-time 2400 --speed-limit 1000 --speed-time 300 "$web/$repo/releases/download/$tag/$name" | cmp - "$f" \
    || { echo "gitee-release: $name on Gitee is not the file that was attached" >&2; exit 1; }
done
echo "Gitee has $tag: every file downloads without signing in and matches"
