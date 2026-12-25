#!/usr/bin/env bash
# Take a small recipe repository through its life with real sandboxed builds:
# pins, a try build, publication, a bump, an image, and a release track.
#
# usage: CPS_BIN=PATH tests/tree.sh
set -euo pipefail
export LC_ALL=C
umask 022

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
tools=$project/target/debug/canopa-tools
export CPS_BIN=${CPS_BIN:?Set CPS_BIN to the cps executable}
work=$(mktemp -d "${TMPDIR:-/tmp}/canopa-tools.XXXXXX")
trap 'chmod -R u+rwX -- "$work" 2>/dev/null || true; rm -rf -- "$work" 2>/dev/null || true' EXIT
cd -- "$work"

fail() { printf 'tree.sh: %s\n' "$*" >&2; exit 1; }
arch=$(uname -m)
zero=$(printf '0%.0s' {1..64})

# The upstream publisher "seed", laid out as canopa-tools leaves its own.
"$project/tests/seed-upstream.sh" seed workspace
mkdir -p seed/rolling seed/keys
mv workspace/repo seed/rolling/repo
mv workspace/keys/catalog.der seed/keys/seed.der
cp seed/rolling/repo/trust/1.json seed/keys/seed.trust.json

# The recipe repository: apps/hello is built with lib/greeting installed.
git init -q -b main tree
cd tree
git config user.name test
git config user.email test@example.invalid
echo /.cache/ > .gitignore
cat > repo.kdl <<'KDL'
schema-version 1 kind="recipe-tree"
tree publisher="demo" {
    upstream "seed" cache="../seed"
    forbid-prefix "var"
}
KDL
recipe() {
    local name=$1 toolchain=$2 script=$3
    mkdir -p "recipes/$name"
    cat > "recipes/$name/package.kdl" <<KDL
schema-version 1 kind="package-manifest"
package "$name" publisher="demo" {
    file "usr/share/${name#*/}" mode="0644"
}
KDL
    cat > "recipes/$name/build.kdl" <<KDL
schema-version 1 kind="build-recipe"
build architecture="$arch" epoch=1700000000 {
    toolchain solver="sat-v2" {
        publisher "seed" catalog-sha256="$zero" key-sha256="$zero"
        package "build/seed"
$toolchain    }
    version "1.0.0-1"
    manifest "package.kdl" sha256="$zero"
    source "text" size=1 sha256="$zero"
    script """
    $script
    """
}
KDL
    echo "$name" > "recipes/$name/text"
}
# shellcheck disable=SC2016 # The recipe's shell expands these.
recipe lib/greeting '' 'install -D -m644 "$CPS_SOURCES/text" "$DESTDIR/usr/share/greeting"'
# shellcheck disable=SC2016
recipe apps/hello $'        package "lib/greeting"\n' \
    'install -d "$DESTDIR/usr/share"; cat /usr/share/greeting "$CPS_SOURCES/text" > "$DESTDIR/usr/share/hello"'

echo '== stale pins are found, then updated'
rc=0; "$tools" check > out || rc=$?
[[ $rc == 3 ]] || fail "check exited with $rc for stale pins"
grep -q '^stale .*apps/hello/build.kdl' out
"$tools" update-pins > /dev/null
[[ $("$tools" check) == 'All checks passed' ]]
git add -A
git commit -qm 'Add recipes'

echo '== a try build is published unchanged, and its dependent built after it'
"$tools" try lib/greeting
"$tools" build -j 2 > out 2> err
grep -q 'adopting the canopa-tools try build of lib/greeting' err
grep -q '^published: *lib/greeting apps/hello$' out
"$tools" build > out 2> /dev/null
grep -q '^up-to-date: *apps/hello lib/greeting$\|^up-to-date: *lib/greeting apps/hello$' out
"$tools" build --check-reproducible lib/greeting > /dev/null

echo '== a stale pin and a failing script stop a build'
echo changed >> recipes/apps/hello/text
rc=0; "$tools" build > out 2> err || rc=$?
[[ $rc == 1 ]] && grep -q 'stale pin' err
git checkout -q recipes
sed -i 's/^    install -d.*/    exit 7/' recipes/apps/hello/build.kdl
[[ $("$tools" bump apps/hello) == 1.0.0-2 ]]
rc=0; "$tools" build > out 2> err || rc=$?
[[ $rc == 1 ]] && grep -q '^failed: *apps/hello$' out
git checkout -q recipes

if unshare --map-root-user --map-auto true 2> /dev/null; then
    echo '== the packages install into an image'
    "$tools" image > out
    grep -q 'apps/hello' out
else
    echo '== skipping the image: no subordinate user IDs here'
fi

echo '== a release track follows main'
"$CPS_BIN" repo branch --repo ../seed/tracks/2027/repo --from ../seed/rolling/repo --track 2027 \
    --catalog "$(cat ../seed/rolling/repo/current)" --key ../seed/keys/seed.der > /dev/null
"$tools" mint-track 2027
git checkout -q release/2027
[[ $(cat TRACK) == 2027 ]]
[[ $("$tools" bump lib/greeting) == 1.0.0-1.2027.1 ]]
"$tools" check > /dev/null
rc=0; "$tools" build lib/greeting > /dev/null 2> err || rc=$?
[[ $rc == 1 ]] && grep -q 'lib/greeting 1.0.0-1.2027.1 is not older than' err
git stash -q
git checkout -q main
[[ $("$tools" bump lib/greeting) == 1.0.0-2 ]]
"$tools" build lib/greeting > /dev/null 2>&1
git commit -qam 'Bump lib/greeting'
git checkout -q release/2027
git stash pop -q
"$tools" build lib/greeting > out 2> /dev/null
grep -q '^published: *lib/greeting$' out
before=$(cat .cache/tracks/2027/repo/current)
"$tools" resign
[[ $(cat .cache/tracks/2027/repo/current) != "$before" ]]
echo 'tree.sh: passed'
