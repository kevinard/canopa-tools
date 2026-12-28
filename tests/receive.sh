#!/usr/bin/env bash
# Build packages on one "machine" and publish them on another, which holds the
# catalog key and accepts only what Git's main branch describes: first with
# uploads made by hand, then with `canopa-tools build --inbox`.
#
# usage: CPS_BIN=PATH tests/receive.sh
set -euo pipefail
export LC_ALL=C
umask 022

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
tools=$project/target/debug/canopa-tools
export CPS_BIN=${CPS_BIN:?Set CPS_BIN to the cps executable}
work=$(mktemp -d "${TMPDIR:-/tmp}/canopa-tools.XXXXXX")
trap 'touch -- "$work/stop"; wait; chmod -R u+rwX -- "$work" 2>/dev/null || true; rm -rf -- "$work" 2>/dev/null || true' EXIT
cd -- "$work"

fail() { printf 'receive.sh: %s\n' "$*" >&2; exit 1; }
arch=$(uname -m)
zero=$(printf '0%.0s' {1..64})

# The upstream publisher "seed", which both machines have. Its build/sandbox is
# the worker environment, which cps adds to the recipes it builds.
"$project/tests/seed-upstream.sh" seed workspace
install -D -m644 /dev/null sandbox/usr/share/sandbox
"$CPS_BIN" manifest generate --proto sandbox --publisher seed --version 1.0.0-0 \
    --arch "$arch" build/sandbox > sandbox.kdl
"$CPS_BIN" publish manifests --repo workspace/repo --proto sandbox \
    --key workspace/keys/catalog.der sandbox.kdl > /dev/null
mkdir -p seed/rolling seed/keys
mv workspace/repo seed/rolling/repo
cp seed/rolling/repo/trust/1.json seed/keys/seed.trust.json

# The recipe repository. apps/hello is built with lib/greeting installed.
git init -q --bare -b main origin.git
git clone -q origin.git builder 2> /dev/null
cd builder
git config user.name test
git config user.email test@example.invalid
echo /.cache/ > .gitignore
cat > repo.kdl <<'KDL'
schema-version 1 kind="recipe-tree"
tree publisher="demo" {
    worker-environment "build/sandbox"
    upstream "seed" cache="../seed"
    forbid-prefix "opt"
}
KDL
recipe() {
    local name=$1 file=$2 toolchain=$3 script=$4
    mkdir -p "recipes/$name"
    cat > "recipes/$name/package.kdl" <<KDL
schema-version 1 kind="package-manifest"
package "$name" publisher="demo" {
    file "$file" mode="0644"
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
{
    recipe lib/greeting usr/share/greeting '' \
        'install -D -m644 "$CPS_SOURCES/text" "$DESTDIR/usr/share/greeting"'
    recipe apps/hello usr/share/hello $'        package "lib/greeting"\n' \
        'install -d "$DESTDIR/usr/share"; cat /usr/share/greeting "$CPS_SOURCES/text" > "$DESTDIR/usr/share/hello"'
    recipe apps/optional opt/optional '' \
        'install -D -m644 "$CPS_SOURCES/text" "$DESTDIR/opt/optional"'
}
"$tools" update-pins > /dev/null
git add -A
git commit -qm 'Add recipes'
git push -q origin main
cd ..

# The publishing machine: a checkout, a new repository, and its catalog key.
git clone -q origin.git server
"$CPS_BIN" repo init --publisher demo --output demo > /dev/null
mkdir -p server/.cache/rolling inbox
mv demo/repo server/.cache/rolling/repo
repo=$PWD/server/.cache/rolling/repo
results=$PWD/server/.cache/rolling/results
receive() {
    (cd server && "$tools" receive --key "$work/demo/keys/catalog.der" "$work/inbox")
}

# The builder gets a copy of the repository and creates its own key.
pull() {
    mkdir -p builder/.cache/rolling builder/.cache/keys
    rm -rf builder/.cache/rolling/repo
    cp -a "$repo" builder/.cache/rolling/repo
    cp "$repo/trust/1.json" builder/.cache/keys/demo.trust.json
}
build() { (cd builder && "$tools" try "$1" > "$work/build.log" 2>&1) || fail "building $1 failed: $(cat build.log)"; }
# upload ID RECIPE [COMMIT]: upload the last build of RECIPE.
upload() {
    local commit=${3:-$(git -C builder rev-parse origin/main)}
    mkdir "inbox/$1"
    cp -r "builder/.cache/try/${2/\//-}/bundle" "inbox/$1/bundle"
    cp -r builder/.cache/sources "inbox/$1/sources"
    printf '{"commit": "%s", "recipe": "%s"}\n' "$commit" "$2" > "inbox/$1.json"
}
# rejected ID REASON: receive the upload, which must change nothing.
rejected() {
    local before policy
    before=$(cat "$repo/current") policy=$(sha256sum "$repo/publish-policy.kdl")
    receive > out 2> err || fail "receive failed for $1: $(cat err)"
    grep -q "^rejected $1: .*$2" out || fail "expected $1 to be rejected for '$2', got: $(cat out)"
    grep -q '"status":"rejected"' "$results/$1.json"
    [[ ! -e inbox/$1 && ! -e inbox/$1.json ]] || fail "$1 is still in the inbox"
    [[ $(cat "$repo/current") == "$before" ]] || fail "$1 changed the catalog"
    [[ $(sha256sum "$repo/publish-policy.kdl") == "$policy" ]] || fail "$1 changed the policy"
}

echo '== the builder key must be installed first'
pull
build lib/greeting
rc=0; receive > /dev/null 2> err || rc=$?
[[ $rc == 1 ]] && grep -q 'builder-public.der' err
cp builder/.cache/keys/builder-public.der "$repo/"

echo '== an incomplete upload waits, a complete one is published'
upload first lib/greeting
mv inbox/first.json .
receive > out
[[ ! -s out && -d inbox/first ]]
mv first.json inbox/
receive > out
grep -q '^published lib/greeting (first): catalog ' out
grep -q "\"status\":\"published\".*\"catalog\":\"$(cat "$repo/current")\"" "$results/first.json"
[[ ! -e inbox/first ]]

echo '== a dependent is built against the new catalog'
pull
build apps/hello
upload second apps/hello
receive > out
grep -q '^published apps/hello (second)' out
[[ ! -e builder/.cache/keys/demo.der ]] || fail 'the builder has a catalog key'
"$CPS_BIN" image create --root image --repo "$repo" --trust-root "$repo/trust/1.json" > /dev/null
"$CPS_BIN" install --root image -y apps/hello > /dev/null
[[ $(cat image/usr/share/hello) == $'lib/greeting\napps/hello' ]]

echo '== the same bundle again changes nothing'
before=$(cat "$repo/current")
upload again apps/hello
receive > out
grep -q '^published apps/hello (again)' out
[[ $(cat "$repo/current") == "$before" ]]

echo '== a recipe outside main is rejected'
pull
sed -i 's/"1.0.0-1"/"1.0.0-2"/' builder/recipes/apps/hello/build.kdl
build apps/hello
upload changed apps/hello
rejected changed "recipe is not apps/hello of commit"
git -C builder commit -qam 'Bump apps/hello'
upload unmerged apps/hello "$(git -C builder rev-parse HEAD)"
rejected unmerged 'is not in refs/remotes/origin/main'
upload option apps/hello --output=/tmp/x
rejected option 'full commit ID'
upload outside apps/hello
sed -i 's#apps/hello#../apps/hello#' inbox/outside.json
rejected outside 'invalid relative path'

echo '== once merged, it is accepted, but not with other files or another key'
git -C builder push -q origin main
upload payload apps/hello
echo changed >> inbox/payload/bundle/proto/usr/share/hello
rejected payload 'attested payload digest mismatch'
upload link apps/hello
ln -s "$work/demo/keys/catalog.der" inbox/link/bundle/proto/key
rejected link 'opening .*/proto/key'
upload pipe apps/hello
mkfifo inbox/pipe/bundle/pipe
rejected pipe 'is not a regular file'
upload elsewhere apps/hello
mv inbox/elsewhere outside
ln -s "$work/outside" inbox/elsewhere
rejected elsewhere 'the upload has no directory'
[[ -d outside/bundle ]]
# The builder's own signature does not help it claim a toolchain it did not use.
upload toolchain apps/hello
(
    cd inbox/toolchain/bundle
    jq -r .payload attestation.json | base64 -d > payload
    sha=$(jq -r '.predicate.toolchain.package_manifests."lib/greeting".sha256' payload)
    [[ $sha =~ ^[0-9a-f]{64}$ ]]
    sed -i "s/$sha/$zero/" payload
    type=application/vnd.in-toto+json
    { printf 'DSSEv1 %d %s %d ' "${#type}" "$type" "$(stat -c %s payload)"; cat payload; } > signed
    openssl pkeyutl -sign -rawin -keyform DER -inkey "$work/builder/.cache/keys/builder.der" \
        -in signed -out signature
    jq -cj --arg payload "$(base64 -w0 payload)" --arg sig "$(base64 -w0 signature)" \
        '.payload = $payload | .signatures[0].sig = $sig' attestation.json > forged
    mv forged attestation.json
)
rejected toolchain 'attested toolchain differs from the independently resolved toolchain'
mkdir other-keys
mv builder/.cache/keys/builder*.der other-keys/
build apps/hello
upload stranger apps/hello
rejected stranger 'signature'
mv other-keys/* builder/.cache/keys/

echo '== a toolchain from another repository of the same name is rejected'
"$CPS_BIN" repo init --publisher demo --output fake > /dev/null
cp -a builder/.cache/rolling/repo real
rm -rf builder/.cache/rolling/repo
mv fake/repo builder/.cache/rolling/repo
cp builder/.cache/keys/builder-public.der builder/.cache/rolling/repo/
cp builder/.cache/rolling/repo/trust/1.json builder/.cache/keys/demo.trust.json
(cd builder && "$tools" build --key "$work/fake/keys/catalog.der" lib/greeting > /dev/null 2>&1)
build apps/hello
upload fake apps/hello
rejected fake 'recipe is not apps/hello of commit'

echo '== a package with a forbidden path is rejected'
pull
build apps/optional
upload forbidden apps/optional
rejected forbidden 'forbidden path /opt/optional'

echo '== the merged recipe is published'
build apps/hello
upload merged apps/hello
receive > out
grep -q '^published apps/hello (merged)' out

echo '== uploads wait while the approved branch cannot be fetched'
upload offline apps/hello
mv origin.git gone.git
rc=0; receive > /dev/null 2>&1 || rc=$?
[[ $rc == 1 && -d inbox/offline && ! -e $results/offline.json ]]
mv gone.git origin.git
receive > out
grep -q '^published apps/hello (offline)' out

if ! command -v rsync > /dev/null; then
    echo '== skipping remote builds: no rsync here'
    echo 'receive.sh: passed'
    exit
fi

# serve KEY: receive in the background with this catalog key, until unserve.
serve() {
    while [[ ! -e stop ]]; do
        (cd server && "$tools" receive --key "$1" "$work/inbox") >> serve.log 2>&1 || true
        sleep 0.1
    done &
}
unserve() { touch stop; wait; rm stop; }
# remote [ARG...]: build with a cache of its own, as on a new builder.
remote() {
    (cd builder && "$tools" build --cache "$work/official" --inbox "$work/inbox" \
        --published "$work/server/.cache/rolling" "$@") > out 2> err
}
refused() {
    local rc=0
    remote || rc=$?
    [[ $rc == 1 ]] || fail "the build exited with $rc instead of being refused"
    grep -q "$1" err || fail "expected '$1', got: $(cat err)"
}
merge() { git -C builder commit -qam "$1" && git -C builder push -q origin main; }

echo '== a remote build is refused before it builds anything'
git -C builder rm -qr recipes/apps/optional
merge 'Remove apps/optional'
refused 'does not accept this builder'
cp builder/.cache/keys/builder*.der official/keys/
echo >> builder/recipes/apps/hello/text
refused 'commit or discard the changes in recipes'
git -C builder checkout -q recipes
(cd builder && "$tools" bump lib/greeting apps/hello > /dev/null)
git -C builder commit -qam 'Bump both'
refused 'merge it first'
git -C builder push -q origin main
rc=0
(cd builder && "$tools" build --inbox "$work/inbox" --published "$work/server/.cache/rolling") 2> err || rc=$?
[[ $rc == 1 ]] && grep -q 'give a remote build another --cache' err

echo '== it uploads both packages, the second built against the first'
serve "$work/demo/keys/catalog.der"
remote || fail "the remote build failed: $(cat err)"
grep -q '^published: *lib/greeting apps/hello$' out
[[ $(cat official/rolling/repo/current) == "$(cat "$repo/current")" ]]
"$CPS_BIN" repo attestation --repo "$repo" --trust-root "$repo/trust/1.json" \
    cps://demo/apps/hello@1.0.0-3 | jq -r .payload | base64 -d > statement
[[ $(jq -r '.predicate.toolchain.package_manifests."lib/greeting".version' statement) == 1.0.0-2 ]]
[[ ! -e official/keys/demo.der ]] || fail 'the builder has a catalog key'
[[ -z $(ls inbox) && -z $(ls official/rolling/bundles) ]]
remote
grep -q '^up-to-date: *lib/greeting apps/hello$' out
rm -rf official/rolling
remote
grep -q '^up-to-date: *lib/greeting apps/hello$' out
unserve

echo '== a changed recipe needs a new version'
sed -i 's/^    install -d/    true; install -d/' builder/recipes/apps/hello/build.kdl
merge 'Change apps/hello without a bump'
refused 'apps/hello 1.0.0-3 is published with another recipe'

echo '== a build that could not be published is submitted again, not repeated'
(cd builder && "$tools" bump apps/hello > /dev/null)
merge 'Bump apps/hello'
serve "$work/fake/keys/catalog.der"
refused 'the publishing machine rejected apps/hello'
unserve
serve "$work/demo/keys/catalog.der"
remote || fail "the remote build failed: $(cat err)"
unserve
grep -q 'submitting the earlier build of apps/hello' err
grep -q '^published: *apps/hello$' out
if grep -q 'building apps/hello (log' err; then fail 'apps/hello was built twice'; fi
echo 'receive.sh: passed'
