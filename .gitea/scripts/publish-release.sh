#!/usr/bin/env bash
set -euo pipefail

: "${GITEA_URL:?}" "${GITEA_REPO:?}" "${GITEA_TOKEN:?}"
tag="${1:?usage: publish-release.sh TAG FILE...}"
shift

api="${GITEA_URL%/}/api/v1/repos/$GITEA_REPO/releases"
response="$(mktemp)"
trap 'rm -f "$response"' EXIT

request() {
  local expected="$1" status
  shift
  status="$(curl -sS -o "$response" -w '%{http_code}' -H "Authorization: token $GITEA_TOKEN" "$@")"
  if [[ " $expected " != *" $status "* ]]; then
    echo "unexpected HTTP $status from ${*: -1}" >&2
    cat "$response" >&2
    return 1
  fi
}

request "200 404" "$api/tags/$tag"
if ! jq -e .id "$response" >/dev/null; then
  body="$(jq -n --arg tag "$tag" '{tag_name: $tag, name: $tag, prerelease: ($tag | contains("-"))}')"
  request 201 -X POST -H 'Content-Type: application/json' -d "$body" "$api"
fi
release="$(cat "$response")"
id="$(jq -er .id <<<"$release")"

stale=()
for file in "$@"; do
  name="$(basename "$file")"
  while read -r asset; do
    stale+=("$asset")
  done < <(jq -r --arg name "$name" '.assets[]? | select(.name == $name) | .id' <<<"$release")
done

for file in "$@"; do
  name="$(basename "$file")"
  request 201 -X POST -F "attachment=@$file" "$api/$id/assets?name=$name"
  jq -r .browser_download_url "$response"
done

for asset in ${stale[@]+"${stale[@]}"}; do
  request 204 -X DELETE "$api/$id/assets/$asset"
done
