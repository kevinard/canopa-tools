#!/usr/bin/env bash
# Deploy and refresh a mirror through scripts/release.sh and the bundled
# adapter, then upload it to static hosting. CPS's own tests cover the signing
# behind them.
#
# usage: CPS_BIN=PATH tests/deploy-mirror.sh
set -euo pipefail

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
export CPS_BIN=${CPS_BIN:?Set CPS_BIN to the cps executable}
work=$(mktemp -d "${TMPDIR:-/tmp}/canopa-mirror.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
cd -- "$work"

"$project/tests/seed-upstream.sh" canopa seed
mkdir public
export CPS_RELEASE_REPO=$work/seed/repo CPS_RELEASE_PUBLISHER=canopa
export CPS_RELEASE_DEPLOY=$project/scripts/deploy-mirror.sh
export CPS_MIRROR_DIR=$work/public CPS_MIRROR_TUF_ROOT=$work/seed/tuf-root.json
export CPS_MIRROR_TUF_KEYS=$work/seed/keys/tuf CPS_MIRROR_TRUST_ROOT=$work/seed/repo/trust/1.json
catalog=$(cat seed/repo/current)
# seed-upstream.sh already deployed this repository to another web root.
rm seed/repo/.tuf-publication.json

if CPS_RELEASE_PUBLISHER=runtime "$project/scripts/release.sh" deploy-current "$catalog" 2> refused.log; then
    echo 'a deployment for another publisher was accepted' >&2
    exit 1
fi
grep -qF 'The trust root is for publisher canopa, not runtime' refused.log

"$project/scripts/release.sh" deploy-current "$catalog" > /dev/null
[[ $(cat seed/repo/.ci-deployed-catalog) == "$catalog" ]]
"$CPS_BIN" repo sync --repo client --url "file://$work/public" --tuf-root seed/tuf-root.json \
    --trust-root seed/repo/trust/1.json --require-catalog "$catalog" > /dev/null

# A timestamp is left alone until it is close to expiring.
before=$(cat public/metadata/timestamp.json)
"$project/scripts/release.sh" refresh-mirror > /dev/null
[[ $(cat public/metadata/timestamp.json) == "$before" ]]
CPS_MIRROR_TIMESTAMP_LIFETIME=1d "$project/scripts/deploy-mirror.sh" seed/repo canopa "$catalog" refresh > /dev/null
short=$(cat public/metadata/timestamp.json)
[[ $short != "$before" ]]
"$project/scripts/release.sh" refresh-mirror > /dev/null
[[ $(cat public/metadata/timestamp.json) != "$short" ]]

# upload STEP_DIR: copy a step to the hosting and log what it holds.
cat > upload <<'UPLOAD'
#!/usr/bin/env bash
set -euo pipefail
[[ ! -e full ]] || exit 1
(cd "$1" && find . -type f -printf '%P\n') | sed 's/^targets\/.*/targets/; s/[0-9]*\.\(root\|snapshot\|targets\|objects-.\)\.json/\1/' |
    sort -u | tr '\n' ' ' >> uploads
echo >> uploads
cp -a "$1/." hosting/
UPLOAD
chmod +x upload
install -d -m 0755 hosting
export CPS_MIRROR_UPLOAD='./upload {}'
release() { "$project/scripts/release.sh" "$@"; }
# served CATALOG: a new client gets exactly this catalog from the hosting.
served() {
    rm -rf client
    "$CPS_BIN" repo sync --repo client --url "file://$work/hosting" --tuf-root seed/tuf-root.json \
        --trust-root seed/repo/trust/1.json > /dev/null
    [[ $(cat client/current) == "$1" ]]
}
# publish NAME: add a package to the repository without releasing it.
publish() {
    install -D -m 0644 /dev/null "$1/usr/share/$1"
    "$CPS_BIN" manifest generate --proto "$1" --publisher canopa --version 1.0.0-0 \
        --arch "$(uname -m)" "apps/$1" > "$1.kdl"
    "$CPS_BIN" publish manifests --repo seed/repo --proto "$1" --key seed/keys/catalog.der "$1.kdl" > /dev/null
}

# Metadata follows the files it names, and the timestamp comes after both.
release deploy-current "$catalog" > /dev/null
[[ $(sed -n '1s/metadata\/objects-. //g; 1p; 2,$p' uploads) == \
    $'metadata/snapshot metadata/targets targets \nmetadata/root \nmetadata/timestamp.json \npublisher.json ' ]]
[[ $(stat -c %a hosting/metadata) == 755 ]]
served "$catalog"

# Publishing a package does not release it, and refreshes keep the old catalog.
publish first
next=$(cat seed/repo/current)
[[ $next != "$catalog" ]]
before=$(cat hosting/metadata/timestamp.json)
release refresh-mirror > /dev/null
[[ $(cat hosting/metadata/timestamp.json) != "$before" ]]
served "$catalog"
if release deploy-current "$catalog" 2> refused.log; then
    echo 'a catalog that is no longer current was released' >&2
    exit 1
fi
grep -qF 'advanced before deployment' refused.log

# A release whose upload failed is completed by the next refresh, even if the
# repository has moved on.
touch full
if release deploy-current "$next" > /dev/null 2>&1; then
    echo 'a failed upload was reported as a release' >&2
    exit 1
fi
served "$catalog"
[[ $(cat seed/repo/.ci-deployed-catalog) == "$catalog" ]]
publish second
rm full
release refresh-mirror > /dev/null
served "$next"
[[ $(cat seed/repo/.ci-deployed-catalog) == "$next" ]]
[[ -z $(find . -maxdepth 1 -name '.cps-upload.*') ]]
echo 'deploy-mirror.sh: passed'
