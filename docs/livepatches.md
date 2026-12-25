# Kernel livepatches

[canopa-tools](../README.md)

`scripts/livepatch-build.sh` builds a livepatch module with the kernel's own
`klp-build`, signs it, and lays it out as a CPS package.

A livepatch fits one exact x86-64 kernel build. Start from a fresh copy of that
build's configured tree, with `CONFIG_LIVEPATCH` and `CONFIG_KLP_BUILD` enabled
and `vmlinux` and `scripts/sign-file` built. You also need `patchutils` and
binutils. `klp-build` changes the tree in place.

```sh
scripts/livepatch-build.sh \
    --kernel-tree /build/linux --vmlinux /releases/linux/vmlinux \
    --module canopa_livepatch_2026_01 \
    --signing-key /secure/kernel-signing.pem \
    --signing-cert /secure/kernel-signing.x509 \
    --publisher canopa --package livepatch/server-2026-01 --version 1.0-0 \
    --output prepared-livepatch fixes/*.patch

cps publish manifests --repo repo --proto prepared-livepatch/proto \
    --key private.der prepared-livepatch/manifest.kdl
```

List the patches in the order they apply. The script refuses a tree whose
`vmlinux` has another build ID than the released one.

A new livepatch for the same kernel must contain the earlier fixes and use a new
module name. Relate the packages in the manifest: `exclude` the package this one
replaces, or `require` the one it stacks on. Clients cannot choose between
livepatches that are not related.

> **Warning:** Keep the module signing key outside the kernel tree, and publish
> the signed module without changing a byte of it.

## Sign without a key file

`--signing-key` also takes a `pkcs11:` URI, which goes to the kernel's
`sign-file` unchanged. For any other signing service, use `--signer PROGRAM`. The
program reads the unsigned module on standard input and writes a raw detached
PKCS#7 signature to standard output, with these variables set:

| Variable | Value |
| --- | --- |
| `CPS_SIGNER_PROTOCOL` | `1` |
| `CPS_SIGNER_CONTEXT` | `kernel-module` |
| `CPS_SIGNER_ALGORITHM` | The kernel's module digest, such as `sha512` |
| `CPS_SIGNER_CERT` | Path of the signing certificate |

If the repository has a publishing policy, use the signed module as a source of
a reviewed recipe and publish that build instead.
