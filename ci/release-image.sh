#!/usr/bin/env bash
set -euo pipefail

arch=${1:?expected amd64 or arm64}
case "$arch" in amd64|arm64) ;; *) exit 1 ;; esac
version=$(bash ci/version.sh)
image="mymedia-metadata:v$version"
docker build -t "$image" \
  --label "org.opencontainers.image.version=$version" \
  --label "org.opencontainers.image.revision=$(git rev-parse HEAD)" \
  --label "org.opencontainers.image.source=https://github.com/guangl/mymedia-metadata" \
  --label "org.opencontainers.image.licenses=Apache-2.0" .
test "$(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$image")" = "linux/$arch"

id=$(docker run -d --pull=never --cap-drop ALL -p 127.0.0.1::8789 --read-only -e MYMEDIA_METADATA_TOKEN=fixture-only-metadata-token "$image")
trap 'docker rm -f "$id" >/dev/null' EXIT
for file in LICENSE NOTICE THIRD_PARTY.md; do
  docker exec "$id" cat "/usr/share/doc/mymedia-metadata/$file" | cmp - "$file"
done
url="http://$(docker port "$id" 8789/tcp)"
request=(curl -sS --max-time 10 --retry 5 --retry-connrefused)
test "$("${request[@]}" -o /dev/null -w '%{http_code}' "$url/health")" = 204
test "$("${request[@]}" -o /dev/null -w '%{http_code}' --json '{}' "$url/v1/search")" = 401

mkdir -p dist
docker save "$image" | gzip -1 > "dist/mymedia-metadata-$version-linux-$arch.tar.gz"
