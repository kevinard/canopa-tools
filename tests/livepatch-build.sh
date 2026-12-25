#!/usr/bin/env bash
# Build livepatch packages from a stand-in kernel tree, whose klp-build and
# sign-file imitate the kernel's, and publish one with CPS.
#
# usage: CPS_BIN=PATH tests/livepatch-build.sh
set -euo pipefail

project=$(cd -- "$(dirname -- "$0")/.." && pwd)
cps=${CPS_BIN:?Set CPS_BIN to the cps executable}
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd -- "$work"

release=7.3.8-test
mkdir -p linux/scripts/livepatch linux/include/config
echo "$release" > linux/include/config/kernel.release
echo 'CONFIG_MODULE_SIG_HASH="sha512"' > linux/.config
echo 'void _start(void) {}' > vmlinux.c
gcc -nostdlib -static -no-pie -Wl,--build-id -o vmlinux vmlinux.c
cp vmlinux linux/vmlinux
id=$(readelf -n vmlinux | sed -n 's/^ *Build ID: //p')

# klp-build names the module after its output file, as the kernel's does.
cat > linux/scripts/livepatch/klp-build <<'SH'
#!/bin/sh
set -e
[ "$1" = --output ]
output=$2
shift 2
[ "$1" != --jobs ] || shift 2
name=${KLP_TEST_NAME:-$(basename "$output" .ko)}
cat "$@" > /dev/null
{
    printf '__attribute__((section(".modinfo"))) const char info[] = '
    printf '"livepatch=Y\\0vermagic=%s SMP mod_unload \\0name=%s";\n' "$(cat include/config/kernel.release)" "$name"
} | gcc -c -x c -o "$output" -
SH
cat > linux/scripts/sign-file <<'SH'
#!/bin/sh
set -e
printf '%s\n' "$@" > "$SIGN_FILE_LOG"
for module; do :; done
if [ "$1" = -s ]; then cat "$2" >> "$module"; fi
printf '~Module signature appended~\n' >> "$module"
SH
chmod +x linux/scripts/livepatch/klp-build linux/scripts/sign-file
export SIGN_FILE_LOG=$work/sign-file.log
touch fix.patch key.pem cert.x509

build() {
    local output=$1
    shift
    "$project/scripts/livepatch-build.sh" --kernel-tree linux --vmlinux vmlinux --module canopa_lp_1 \
        --signing-cert cert.x509 --publisher canopa --package livepatch/kernel-lp-1 --version 1.0-1 \
        --output "$output" "$@" fix.patch
}
refused() {
    local message=$1
    shift
    if "$@" 2> refused.log; then echo "accepted, expected: $message" >&2; exit 1; fi
    grep -qF -- "$message" refused.log || { cat refused.log >&2; exit 1; }
    [[ ! -e refused && ! -e linux/refused ]] || { echo 'a refused build left output' >&2; exit 1; }
}

refused 'keep the signing key outside' build refused --signing-key linux/.config
refused 'keep the output outside' build linux/refused --signing-key key.pem
refused 'give either' build refused --signing-key key.pem --signer key.pem
KLP_TEST_NAME=other refused 'named the module other' build refused --signing-key key.pem
gcc -nostdlib -static -no-pie -Wl,--build-id=0x1234 -o linux/vmlinux vmlinux.c
refused 'another build ID' build refused --signing-key key.pem
cp vmlinux linux/vmlinux

# A PKCS#11 URI reaches sign-file unchanged, and the package publishes.
uri='pkcs11:token=canopa;object=kernel;type=private'
build out --signing-key "$uri" --jobs 2
[[ $(sed -n 1,2p sign-file.log) == "sha512"$'\n'"$uri" ]]
[[ -f out/proto/usr/lib/livepatch/$id/canopa_lp_1.ko ]]
refused_output=$(build out --signing-key key.pem 2>&1) && exit 1
[[ $refused_output == *'already exists'* ]]
openssl genpkey -algorithm ML-DSA-65 -outform DER -out publisher.der
"$cps" repo trust init --repo repo --publisher canopa --key publisher.der > /dev/null
"$cps" publish manifests --repo repo --proto out/proto --key publisher.der out/manifest.kdl > /dev/null

# An external signer sees the unsigned module and its detached signature is attached.
cat > signer <<SH
#!/bin/sh
printf '%s|%s|%s|%s' "\$CPS_SIGNER_PROTOCOL" "\$CPS_SIGNER_CONTEXT" "\$CPS_SIGNER_ALGORITHM" "\$CPS_SIGNER_CERT" > "$work/signer.env"
cat > /dev/null
printf 'PKCS7'
SH
chmod +x signer
build external --signer signer
[[ $(cat signer.env) == "1|kernel-module|sha512|$work/cert.x509" ]]
[[ $(tail -c 33 "external/proto/usr/lib/livepatch/$id/canopa_lp_1.ko" | head -c 5) == PKCS7 ]]
printf '#!/bin/sh\ncat > /dev/null\n' > signer
refused 'returned no signature' build refused --signer signer
printf '#!/bin/sh\ncat > /dev/null\nhead -c 70000 /dev/zero\n' > signer
refused 'over 64 KiB' build refused --signer signer
echo 'livepatch-build.sh: passed'
