#!/usr/bin/env bash
# Publish the publisher template's repository with a small upstream, then
# install a package from the uploaded mirror.
#
# usage: CPS_BIN=PATH tests/publisher-template.sh
set -euo pipefail
export LC_ALL=C
umask 022

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
export CPS_BIN=${CPS_BIN:?Set CPS_BIN to the cps executable}
export CANOPA_TOOLS=$project/target/debug/canopa-tools
work=$(mktemp -d "${TMPDIR:-/tmp}/canopa-tools.XXXXXX")
trap 'chmod -R u+rwX -- "$work"; rm -rf -- "$work"' EXIT
cd -- "$work"
arch=$(uname -m)
sha() { sha256sum -- "$1" | cut -d' ' -f1; }

# The upstream mirror.
"$project/tests/seed-upstream.sh" canopa upstream
install -d hosting

cp -r "$project/templates/publisher" checkout
export CPS_PUBLISHER_HOME=$work/home CPS_UPLOAD="cp -a {}/. $work/hosting/"
cd checkout
./publish.sh setup example > /dev/null
mkdir "$work/home/upstreams/canopa"
printf 'file://%s\n' "$work/upstream/web" > "$work/home/upstreams/canopa/url"
cp "$work/upstream/tuf-root.json" "$work/home/upstreams/canopa/"
cp "$work/upstream/repo/trust/1.json" "$work/home/upstreams/canopa/trust-root.json"

mkdir -p recipes/apps/hello
echo hello > recipes/apps/hello/text
cat > recipes/apps/hello/package.kdl <<'KDL'
schema-version 1 kind="package-manifest"
package "apps/hello" publisher="example" {
    file "usr/share/hello" mode="0644"
}
KDL
zero=$(printf '0%.0s' {1..64})
cat > recipes/apps/hello/build.kdl <<KDL
schema-version 1 kind="build-recipe"
build architecture="$arch" epoch=1700000000 {
    toolchain solver="sat-v2" {
        publisher "canopa" catalog-sha256="$zero" key-sha256="$zero"
        package "build/seed"
    }
    version "1.0.0-1"
    manifest "package.kdl" sha256="$(sha recipes/apps/hello/package.kdl)"
    source "text" size=6 sha256="$(sha recipes/apps/hello/text)"
    script "install -D -m644 \$CPS_SOURCES/text \$DESTDIR/usr/share/hello"
}
KDL
./publish.sh publish > /dev/null
before=$(sha "$work/hosting/metadata/timestamp.json")
./publish.sh refresh > /dev/null
[[ $(sha "$work/hosting/metadata/timestamp.json") != "$before" ]]

cd "$work"
"$CPS_BIN" repo sync --repo client --url "file://$work/hosting" \
    --tuf-root home/workspace/tuf-root.json --trust-root home/cache/rolling/repo/trust/1.json > /dev/null
"$CPS_BIN" image create --root image --repo client \
    --trust-root home/cache/rolling/repo/trust/1.json > /dev/null
"$CPS_BIN" install --root image -y apps/hello > /dev/null
[[ $(cat image/usr/share/hello) == hello ]]
echo 'publisher-template.sh: passed'
