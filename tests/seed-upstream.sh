#!/usr/bin/env bash
# Create a publisher whose build/seed package is a shell and a few utilities
# of this machine: a `cps repo init` workspace, with its signed mirror in web/.
#
# usage: CPS_BIN=PATH tests/seed-upstream.sh PUBLISHER DIR
set -euo pipefail

publisher=$1 dir=$2
proto=$(mktemp -d)
trap 'rm -rf -- "$proto"' EXIT
copy_elf() {
    local library
    install -D -m755 -- "$1" "$proto/$2"
    while IFS= read -r library; do
        [[ -e $proto/${library#/} ]] || install -D -m755 -- "$library" "$proto/${library#/}"
    done < <(ldd "$1" | awk '$2 == "=>" && $3 ~ /^\// { print $3 } $1 ~ /^\// { print $1 }')
}
copy_elf "$(command -v bash)" bin/sh
for tool in cat install; do copy_elf "$(command -v "$tool")" "usr/bin/$tool"; done

"$CPS_BIN" repo init --publisher "$publisher" --output "$dir" > /dev/null
"$CPS_BIN" manifest generate --proto "$proto" --publisher "$publisher" --version 1.0.0-0 \
    --arch "$(uname -m)" build/seed > "$dir/seed.kdl"
"$CPS_BIN" publish manifests --repo "$dir/repo" --proto "$proto" --key "$dir/keys/catalog.der" \
    "$dir/seed.kdl" > /dev/null
install -d -m 0755 -- "$dir/web"
"$CPS_BIN" repo deploy --workspace "$dir" --output "$dir/web" > /dev/null
