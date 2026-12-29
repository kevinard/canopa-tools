# Disk images

[canopa-tools](../README.md)

`canopa-tools disk` writes a bootable disk for cloud servers and virtual
machines. There is no install step: every server starts from a copy of the same
file. To install on a real machine, use the [ISO](iso.md).

```sh
canopa-tools disk --output canopa.raw \
    --facet debug.symbols=false --facet devel=false \
    --options 'console=tty0 console=ttyS0' \
    system/canopa-cloud system/canopa-vm-guest
```

The packages come from the published repository and its upstreams, as in
[`build`](repositories.md#build-and-publish). They must include a kernel and
systemd-boot. `system/canopa-cloud` is Canopa's server with the
[first-boot setup](#log-in) below.

You need `systemd-repart`, `btrfs-progs`, `dosfstools`, `mtools`, and subordinate
user IDs for your account. Root is not needed.

| Option | Meaning |
| --- | --- |
| `--size SIZE` | Size of the disk, 8G by default. Real disks must be at least this large |
| `--facet FACET=BOOL` | Leave out or add optional content |
| `--options ARGS` | More kernel arguments, also used after upgrades. Most providers show the serial console, `console=ttyS0` |

The file is sparse, so it takes much less space than its size. Many platforms
take qcow2, which is also compressed:

```sh
qemu-img convert -c -O qcow2 canopa.raw canopa.qcow2
```

The machine must boot with UEFI, and with Secure Boot turned off.

## First boot

The root partition and its file system grow to fill the disk. They do so again
at a later boot if you enlarge the disk. Each copy makes its own machine ID and
SSH host keys.

The file system's UUID is the same in all copies. Don't attach the disk of one
server to another one made from the same image: Btrfs can't tell them apart. Use
your provider's rescue system instead.

## Log in

The image has no password and no SSH key. On a cloud server,
`system/canopa-cloud` gives the key that you chose at the provider to the user
`canopa`, who can use `sudo`. The hostname, more users, and other settings can
come from the server's metadata too.

For your own virtual machines, pass the same settings as
[systemd credentials](https://systemd.io/CREDENTIALS/). With QEMU:

```sh
qemu-system-x86_64 ... \
    -smbios type=11,value=io.systemd.credential:firstboot.hostname=demo \
    -smbios type=11,value=io.systemd.credential.binary:ssh.authorized_keys.root=$(base64 -w0 key.pub)
```

The credential is named after `root`, but the key also goes to `canopa`.

## Upgrades

The disk has the layout of an installed system, so upgrades and rollbacks work
the same way. The image doesn't include a package repository. It expects each
publisher's in `/var/lib/cps/PUBLISHER`, and has the publisher's trust root. Once
you have [synced a mirror](https://github.com/kevinard/cps/blob/main/docs/client/mirrors.md)
there, select it:

```sh
sudo cps publisher set-repository --repo canopa=/var/lib/cps/canopa
sudo cps upgrade
```
