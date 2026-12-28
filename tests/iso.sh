#!/usr/bin/env bash
# Write a live ISO of a small package with a fixture kernel, and check its
# partitions, its CD header, its boot entry, and the files of its root.
#
# usage: CPS_BIN=PATH tests/iso.sh
set -euo pipefail
export LC_ALL=C
umask 022

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
tools=$project/target/debug/canopa-tools
export CPS_BIN=${CPS_BIN:?Set CPS_BIN to the cps executable}
work=$(mktemp -d "${TMPDIR:-/tmp}/canopa-tools.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
cd -- "$work"

fail() { printf 'iso.sh: %s\n' "$*" >&2; exit 1; }

# A tree whose repository holds one published package, laid out as
# canopa-tools leaves its own.
mkdir -p proto/boot proto/usr/lib/systemd/boot/efi tree/.cache/rolling tree/.cache/keys live/root out
install -d -m700 proto/root
echo 'fixture kernel' > proto/boot/vmlinuz
cp /usr/lib/systemd/boot/efi/systemd-bootx64.efi proto/usr/lib/systemd/boot/efi/
"$CPS_BIN" repo init --publisher demo --output workspace > /dev/null
"$CPS_BIN" manifest generate --proto proto --publisher demo --version 1.0.0-0 system/live > live.kdl
"$CPS_BIN" publish manifests --repo workspace/repo --proto proto --key workspace/keys/catalog.der live.kdl > /dev/null
mv workspace/repo tree/.cache/rolling/repo
cp tree/.cache/rolling/repo/trust/1.json tree/.cache/keys/demo.trust.json
cat > tree/repo.kdl <<'KDL'
schema-version 1 kind="recipe-tree"
tree publisher="demo"
KDL
echo 'install me' > live/root/README
mkdir tree/recipes
cd tree

# The packages belong to root alone, so this works without subordinate IDs.
iso() { unshare --map-root-user "$tools" iso "$@"; }

echo '== the medium is written, and nothing else is left behind'
iso --size 1 --label DEMO --files ../live --facet debug.symbols=false --options 'console=ttyS0' \
    --output ../out/demo.iso system/live > ../log
[[ $(ls -A ../out) == demo.iso && $(stat -c %a ../out/demo.iso) == 644 ]] || fail 'unexpected output files'
rc=0; iso --size 1 --output ../out/demo.iso system/live 2> ../err || rc=$?
[[ $rc == 1 ]] && grep -q 'already exists' ../err || fail 'an existing file was not refused'
cd ../out

echo '== it is a GPT disk and a bootable CD'
sfdisk --verify demo.iso > /dev/null
[[ $(sfdisk --dump demo.iso | grep -c 'type=') == 2 ]] || fail 'unexpected partitions'
bytes() { dd if=demo.iso bs=1 skip="$1" count="$2" status=none | tr -d '\0 '; }
[[ $(bytes $((16 * 2048 + 1)) 5) == CD001 ]] || fail 'no ISO 9660 header'
[[ $(bytes $((16 * 2048 + 40)) 32) == DEMO ]] || fail 'wrong volume label'
[[ $(bytes $((17 * 2048 + 7)) 23) == ELTORITOSPECIFICATION ]] || fail 'no El Torito boot record'

echo '== the boot entry starts a live system'
mcopy -s -i demo.iso@@1M ::/loader ::/EFI/BOOT ../
cmp ../BOOT/BOOTX64.EFI /usr/lib/systemd/boot/efi/systemd-bootx64.efi
partuuid=$(sfdisk --part-uuid demo.iso 2)
grep -hi '^options' ../loader/entries/*.conf > ../options
for option in "root=PARTUUID=${partuuid,,}" ro systemd.volatile=overlay console=ttyS0; do
    grep -qiwF -- "$option" ../options || fail "the boot entry lacks $option"
done

echo '== the root has the bundle and the extra files, and no path of this machine'
dd if=demo.iso of=root.btrfs bs=1M skip=257 status=none conv=sparse
mkdir root
btrfs restore -S root.btrfs root > /dev/null
live=$(dirname "$(find root -name install -type d -prune)")
[[ -s $live/install/bundle/image.lock.json ]] || fail 'no bundle on the live root'
cmp "$live/install/demo.trust.json" ../tree/.cache/keys/demo.trust.json
cmp "$live/root/README" ../live/root/README
! grep -qaF -- "$work" demo.iso || fail "the medium names $work"

echo '== the bundle installs offline'
unshare --map-root-user "$CPS_BIN" image create --root ../target --config "$live/install/image.kdl" \
    --bundle "$live/install/bundle" > /dev/null
unshare --map-root-user "$CPS_BIN" install --root ../target -y \
    --lock "$live/install/bundle/image.lock.json" > /dev/null
[[ $(cat ../target/boot/vmlinuz) == 'fixture kernel' ]] || fail 'the bundle did not install'
echo 'iso.sh: passed'
