# Installation media

[canopa-tools](../README.md)

`canopa-tools iso` writes a live system to one file that boots under UEFI from a
USB stick, from a CD, and in a virtual machine. It carries everything needed to
install the same packages without a network.

```sh
canopa-tools iso --output canopa.iso --label CANOPA --files live \
    --facet debug.symbols=false --facet devel=false \
    --live system/canopa-install \
    system/canopa-server system/canopa-hw-generic
```

The packages come from the published repository and its upstreams, as in
[`build`](repositories.md#build-and-publish). They must include one kernel with
an initramfs, and systemd-boot. The initramfs needs the `erofs` and `overlay`
modules. To boot from a CD, it also needs `systemd-dissect`,
`systemd-loop@.service`, and the `loop` and `sr_mod` modules: a CD has 2048-byte
sectors, so systemd reads the disk through a loop device.

You need systemd 261 or newer for `systemd-repart --el-torito`, plus
`erofs-utils`, `dosfstools`, `mtools`, and subordinate user IDs for your account.
Root is not needed.

| Option | Meaning |
| --- | --- |
| `--live PACKAGE` | Add a package to the live system but not to the bundle, such as an installer or a rescue tool. Repeat it for more packages |
| `--files DIR` | Copy the contents of DIR onto the live root, owned by root. Use it for live settings. They are not part of the bundle |
| `--facet FACET=BOOL` | Leave out or add optional content, for the live system and the bundle |
| `--options ARGS` | More kernel arguments, such as `console=ttyS0` for a serial console |
| `--label LABEL` | Volume label of the CD, the publisher's name by default |

The file is as large as its contents need. The live system is compressed, so
compressing the file again saves little.

## The live system

The medium is never written to: changes stay in memory and are gone after a
reboot. Root is logged in on the consoles, without a password. Nothing else is
set up, and nobody can log in over the network unless `--files` adds a key.

## Install from it

The live system has these files in `/install`:

| Path | Content |
| --- | --- |
| `bundle` | The packages, with their signed metadata, and `image.lock.json` |
| `PUBLISHER.trust.json` | The trust root of each publisher |
| `image.kdl` | An image configuration that names both, with the medium's facets |

With the target's root mounted on `/target`:

```sh
cps image create --root /target --config /install/image.kdl --bundle /install/bundle
cps install --root /target -y --lock /install/bundle/image.lock.json
```

The installer still has to partition the disk, configure the system, point its
publishers at a repository, and install the boot loader.
