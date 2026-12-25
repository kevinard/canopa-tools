#!/usr/bin/env bash
# Deploy and refresh a mirror through scripts/release.sh and the bundled
# adapter. CPS's own tests cover the signing behind them.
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
echo 'deploy-mirror.sh: passed'
