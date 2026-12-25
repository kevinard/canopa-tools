#!/usr/bin/env bash
# Publish this recipe repository to static hosting, from a machine that keeps
# the signing keys and the publishing repository between runs.
#
# usage: ./publish.sh setup PUBLISHER   create the keys and an empty repository
#        ./publish.sh publish           build changed recipes, sign, and upload
#        ./publish.sh refresh           renew the mirror's timestamp; run daily
#
# CPS_PUBLISHER_HOME, a directory outside this checkout, holds:
#   workspace/       the keys and trust roots; back it up
#   cache/           what canopa-tools builds and reuses, with the publishing
#                    repository in cache/rolling/repo; back that up too
#   web/             the signed mirror that is uploaded
#   upstreams/NAME/  a publisher that recipes build against: write its mirror's
#                    address to `url`, and put its tuf-root.json and
#                    trust-root.json, received over a trusted channel, beside it
#
# CPS_UPLOAD is a command that receives a directory to copy to the hosting, as
# in `rclone copy DIR remote:bucket/example`: `rclone copy {} remote:bucket/example`.
# It must add and replace files without deleting others.
set -euo pipefail
umask 077

fail() { printf 'publish.sh: %s\n' "$*" >&2; exit 1; }
cd -- "$(dirname -- "$0")"
cps=${CPS_BIN:-cps}
tools=${CANOPA_TOOLS:-canopa-tools}
home=$(realpath -m -- "${CPS_PUBLISHER_HOME:?Set CPS_PUBLISHER_HOME to a private directory}")
workspace=$home/workspace
repo=$home/cache/rolling/repo
mirror=(--workspace "$workspace" --repo "$repo" --trust-root "$repo/trust/1.json" --output "$home/web")

# Upload the signed files first and the metadata that points at them last, so
# that clients never see a release whose files are missing.
upload() {
    [[ ${CPS_UPLOAD:?Set CPS_UPLOAD to the upload command} == *{}* ]] ||
        fail 'CPS_UPLOAD needs {} for the directory'
    stage=$(mktemp -d -- "$home/.upload.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    mkdir -p -- "$stage/last/metadata"
    cp -al -- "$home/web" "$stage/files"
    mv -- "$stage/files/metadata/timestamp.json" "$stage/last/metadata/"
    for part in files last; do
        bash -euc "${CPS_UPLOAD//\{\}/\"\$1\"}" upload "$stage/$part"
    done
}

sync_upstreams() {
    local dir name
    upstreams=()
    for dir in "$home"/upstreams/*/; do
        [[ -d $dir ]] || continue
        dir=${dir%/}
        name=${dir##*/}
        mkdir -p -- "$dir/rolling" "$dir/keys"
        "$cps" repo sync --repo "$dir/rolling/repo" --url "$(cat -- "$dir/url")" \
            --tuf-root "$dir/tuf-root.json" --trust-root "$dir/trust-root.json"
        cp -- "$dir/trust-root.json" "$dir/keys/$name.trust.json"
        upstreams+=(--upstream "$name=$dir")
    done
}

case ${1:-} in
    setup)
        [[ $# == 2 ]] || fail 'usage: publish.sh setup PUBLISHER'
        [[ ! -e $workspace ]] || fail "$workspace already exists"
        mkdir -p -- "$home/cache/rolling" "$home/upstreams"
        "$cps" repo init --publisher "$2" --output "$workspace"
        # canopa-tools publishes into its own cache directory.
        mv -- "$workspace/repo" "$repo"
        install -d -m 0755 -- "$home/web"
        printf 'Move %s off this machine, and give %s and %s to your users.\n' \
            "$workspace/offline" "$workspace/tuf-root.json" "$repo/trust/1.json"
        ;;
    publish)
        [[ -d $workspace ]] || fail 'run publish.sh setup first'
        sync_upstreams
        "$tools" check "${upstreams[@]}" --cache "$home/cache"
        "$tools" build "${upstreams[@]}" --cache "$home/cache" --key "$workspace/keys/catalog.der"
        "$cps" repo deploy "${mirror[@]}"
        upload
        ;;
    refresh)
        "$cps" repo refresh "${mirror[@]}"
        upload
        ;;
    *) fail 'usage: publish.sh setup PUBLISHER | publish | refresh' ;;
esac
