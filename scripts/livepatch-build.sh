#!/usr/bin/env bash
# Build and sign a kernel livepatch module, and lay it out as a CPS package.
#
# usage: livepatch-build.sh --kernel-tree DIR --vmlinux FILE --module NAME
#            (--signing-key KEY | --signer PROGRAM) --signing-cert FILE
#            --publisher NAME --package NAME --version VERSION --output DIR
#            [--jobs N] PATCH...
#
#   --kernel-tree  clean, configured build tree that reproduces the target
#   --vmlinux      the ELF vmlinux archived from the deployed kernel; the
#                  tree's own vmlinux must have the same build ID
#   --module       module name: ASCII letters, digits, and underscores
#   --signing-key  key file (PATH or file:PATH) or pkcs11: URI that the target
#                  kernel trusts for modules
#   --signer       program that reads the unsigned module on standard input
#                  and writes a raw PKCS#7 signature to standard output, with
#                  CPS_SIGNER_{PROTOCOL,CONTEXT,ALGORITHM,CERT} set
#   --output       new directory for manifest.kdl and the proto/ tree, for
#                  `cps publish manifests`
#   PATCH          the cumulative kernel patches, in order
#
# The module is installed as usr/lib/livepatch/BUILD_ID/NAME.ko, where
# `cps kernel livepatch apply-package` looks for the running kernel's build.
# It needs binutils besides what the kernel build itself needs, so that it can
# run inside `cps develop` with the kernel recipe's toolchain.
set -euo pipefail

fail() { printf 'livepatch-build: %s\n' "$*" >&2; exit 1; }
usage() { sed -n '2,/^[^#]/s/^# \{0,1\}//p' "$0" >&2; exit 2; }

tree='' vmlinux='' module='' key='' signer='' cert='' publisher='' package='' version='' output='' jobs=''
while (($#)); do
    case $1 in
        --kernel-tree | --vmlinux | --module | --signing-key | --signer | --signing-cert | \
            --publisher | --package | --version | --output | --jobs)
            (($# >= 2)) || usage
            case $1 in
                --kernel-tree) tree=$2 ;;
                --vmlinux) vmlinux=$2 ;;
                --module) module=$2 ;;
                --signing-key) key=$2 ;;
                --signer) signer=$2 ;;
                --signing-cert) cert=$2 ;;
                --publisher) publisher=$2 ;;
                --package) package=$2 ;;
                --version) version=$2 ;;
                --output) output=$2 ;;
                --jobs) jobs=$2 ;;
            esac
            shift 2
            ;;
        --) shift; break ;;
        -*) usage ;;
        *) break ;;
    esac
done
for value in "$tree" "$vmlinux" "$module" "$cert" "$publisher" "$package" "$version" "$output"; do
    [[ -n $value ]] || usage
done
(($#)) || usage
[[ -n $key && -z $signer || -z $key && -n $signer ]] || fail 'give either --signing-key or --signer'
[[ $module =~ ^[A-Za-z0-9_]+$ ]] || fail "invalid module name $module"
name='[a-z0-9][a-z0-9._-]*'
[[ $publisher =~ ^$name$ ]] || fail "invalid publisher $publisher"
[[ $package =~ ^$name(/$name)*$ ]] || fail "invalid package name $package"
[[ $version =~ ^[A-Za-z0-9:._+~-]+$ ]] || fail "invalid version $version"
[[ -z $jobs || $jobs =~ ^[1-9][0-9]*$ ]] || fail "invalid job count $jobs"

tree=$(realpath -e -- "$tree") || fail 'cannot find the kernel tree'
cert=$(realpath -e -- "$cert") || fail 'cannot find the signing certificate'
output=$(realpath -- "$output")
[[ ! -e $output && ! -L $output ]] || fail "$output already exists"
# A clean build tree must not pick up the signing key or this script's output.
outside() { [[ $1/ != "$tree"/* ]] || fail "keep the $2 outside the kernel tree"; }
outside "$output" output
if [[ -n $signer ]]; then
    signer=$(realpath -e -- "$signer") || fail 'cannot find the external signer'
    outside "$signer" 'external signer'
elif [[ $key == pkcs11:* ]]; then
    [[ $key =~ ^pkcs11:[[:print:]]+$ ]] || fail 'invalid PKCS#11 URI'
else
    key=$(realpath -e -- "${key#file:}") || fail 'cannot find the signing key'
    outside "$key" 'signing key'
fi
patches=()
for patch in "$@"; do
    patches+=("$(realpath -e -- "$patch")") || fail "cannot find the patch $patch"
done

# The GNU build ID of an x86-64 vmlinux.
build_id() {
    local header id
    header=$(LC_ALL=C readelf -h -- "$1") || fail "cannot read $1"
    [[ $header == *'EXEC (Executable file)'* && $header == *'Advanced Micro Devices X86-64'* ]] ||
        fail "$1 is not an x86-64 vmlinux"
    id=$(LC_ALL=C readelf -n -- "$1" | sed -n 's/^ *Build ID: \([0-9a-f]*\)$/\1/p')
    [[ $id =~ ^[0-9a-f]+$ ]] || fail "$1 has no GNU build ID"
    printf '%s\n' "$id"
}
id=$(build_id "$vmlinux")
[[ $(build_id "$tree/vmlinux") == "$id" ]] ||
    fail "the tree's vmlinux has another build ID than the deployed kernel's, $id"
release=$(cat -- "$tree/include/config/kernel.release")
digest=$(sed -n 's/^CONFIG_MODULE_SIG_HASH="\(.*\)"$/\1/p' "$tree/.config")
[[ -n $digest ]] || fail 'the kernel does not check module signatures: no CONFIG_MODULE_SIG_HASH'

stage=$(mktemp -d -- "$(dirname -- "$output")/.livepatch.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
path=usr/lib/livepatch/$id/$module.ko
built=$stage/package/proto/$path
install -d -- "$(dirname -- "$built")"
(cd -- "$tree" && scripts/livepatch/klp-build --output "$built" ${jobs:+--jobs "$jobs"} "${patches[@]}")

# The module must be the requested livepatch, for exactly this kernel.
modinfo=$(LC_ALL=C readelf -W -p .modinfo -- "$built" | sed -n 's/^ *\[ *[0-9a-f]*\]  //p')
field() { sed -n "s/^$1=//p" <<< "$modinfo"; }
[[ $(field livepatch) == Y ]] || fail 'klp-build did not produce a livepatch'
[[ $(field name) == "$module" ]] || fail "klp-build named the module $(field name), not $module"
read -r target _ <<< "$(field vermagic)"
[[ $target == "$release" ]] || fail "the module targets Linux $target, not $release"

sign_file() { (cd -- "$tree" && scripts/sign-file "$@"); }
if [[ -n $signer ]]; then
    signature=$stage/signature
    CPS_SIGNER_PROTOCOL=1 CPS_SIGNER_CONTEXT=kernel-module CPS_SIGNER_ALGORITHM=$digest \
        CPS_SIGNER_CERT=$cert "$signer" < "$built" > "$signature" || fail 'the external signer failed'
    [[ -s $signature ]] || fail 'the external signer returned no signature'
    (($(stat -c %s -- "$signature") <= 65536)) || fail 'the external signature is over 64 KiB'
    sign_file -s "$signature" "$digest" "$cert" "$built"
else
    sign_file "$digest" "$key" "$cert" "$built"
fi
cmp -s -- <(tail -c 28 -- "$built") <(printf '~Module signature appended~\n') ||
    fail 'scripts/sign-file did not sign the module'

cat > "$stage/package/manifest.kdl" <<KDL
schema-version 1 kind="package-manifest"
package "$package" publisher="$publisher" version="$version" architecture="x86_64" {
    file "$path" mode="0644"
}
KDL
mv -T --no-clobber -- "$stage/package" "$output"
[[ ! -e $stage/package ]] || fail "$output appeared during the build"
printf 'Prepared %s for kernel build %s in %s\n' "$package" "$id" "$output"
