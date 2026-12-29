#!/usr/bin/env bash
# Write a disk image of one small package with a fixture kernel. Check its
# partitions, its boot loader and entry, and the settings on its root.
#
# usage: CPS_BIN=PATH tests/disk.sh
set -euo pipefail
export LC_ALL=C
umask 022

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
tools=$project/target/debug/canopa-tools
export CPS_BIN=${CPS_BIN:?Set CPS_BIN to the cps executable}
work=$(mktemp -d "${TMPDIR:-/tmp}/canopa-tools.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
cd -- "$work"

fail() { printf 'disk.sh: %s\n' "$*" >&2; exit 1; }

# A tree whose repository holds one published package, laid out as
# canopa-tools leaves its own.
modules=usr/lib/modules/1.0-demo
mkdir -p proto/$modules proto/usr/lib/systemd/boot/efi tree/recipes \
    tree/.cache/rolling tree/.cache/keys out
echo 'fixture kernel' > proto/$modules/vmlinuz
echo 'fixture initramfs' > proto/$modules/initrd
cp /usr/lib/systemd/boot/efi/systemd-bootx64.efi proto/usr/lib/systemd/boot/efi/
"$CPS_BIN" repo init --publisher demo --output workspace > /dev/null
"$CPS_BIN" manifest generate --proto proto --publisher demo --version 1.0.0-0 system/server > server.kdl
sed -i '$ s/^}$/    kernel-install "1.0-demo" initrd=#true\n}/' server.kdl
"$CPS_BIN" publish manifests --repo workspace/repo --proto proto --key workspace/keys/catalog.der server.kdl > /dev/null
mv workspace/repo tree/.cache/rolling/repo
cp tree/.cache/rolling/repo/trust/1.json tree/.cache/keys/demo.trust.json
cat > tree/repo.kdl <<'KDL'
schema-version 1 kind="recipe-tree"
tree publisher="demo"
KDL
cd tree

echo '== the disk is written, and nothing else is left behind'
# The package belongs to root alone, so this works without subordinate IDs.
unshare --map-root-user "$tools" disk --size 2G --facet debug.symbols=false \
    --options 'console=ttyS0' --output ../out/demo.raw system/server > ../log
[[ $(ls -A ../out) == demo.raw && $(stat -c '%a %s' ../out/demo.raw) == "644 $((2 << 30))" ]] ||
    fail 'unexpected output files'
cd ../out

echo '== it starts the packages'"'"' kernel from its root partition'
sfdisk --verify demo.raw > /dev/null
esp=$(sfdisk --part-uuid demo.raw 1) root=$(sfdisk --part-uuid demo.raw 2)
esp=${esp,,} root=${root,,}
mcopy -s -i demo.raw@@1M ::/EFI ::/loader ..
for name in BOOT/BOOTX64.EFI systemd/systemd-bootx64.efi; do
    cmp ../EFI/$name /usr/lib/systemd/boot/efi/systemd-bootx64.efi
done
grep -rqx 'fixture kernel' ../EFI/cps || fail 'the kernel is not on the ESP'
grep -h '^options' ../loader/entries/*.conf > ../options
for option in "root=PARTUUID=$root" rw systemd.firstboot=no console=ttyS0; do
    grep -qwF -- "$option" ../options || fail "the boot entry lacks $option"
done

echo '== the root mounts and grows its partition, and names no path of this machine'
start=$(sfdisk --json demo.raw | jq '.partitiontable.partitions[1].start')
dd if=demo.raw of=../root.btrfs bs=1M skip=$((start / 2048)) conv=sparse status=none
mkdir ../files
btrfs restore --snapshots ../root.btrfs ../files > /dev/null
etc=../files/@/etc
for entry in "PARTUUID=$root / btrfs .*x-systemd.growfs" "PARTUUID=$root /var btrfs .*subvol=/@var" \
    "PARTUUID=$root /home btrfs .*subvol=/@home" "PARTUUID=$esp /efi vfat "; do
    grep -q "^$entry" $etc/fstab || fail "fstab lacks $entry"
done
[[ $(cat $etc/repart.d/50-root.conf) == $'[Partition]\nType=linux-generic' ]] || fail 'the root partition does not grow'
[[ ! -e $etc/machine-id ]] || fail 'every copy would have the same machine ID'
cmp $etc/cps/keys/demo.trust.json ../tree/.cache/keys/demo.trust.json
grep -qF 'repository "/var/lib/cps/demo"' $etc/cps/image.kdl || fail 'wrong repository'
grep -q "^boot-btrfs .*root-partuuid=\"$root\" options=\"rw systemd.firstboot=no console=ttyS0\"" \
    $etc/cps/image.kdl || fail 'upgrades would boot differently'
! grep -rqaF -- "$work" demo.raw || fail "the disk names $work"
echo 'disk.sh: passed'
