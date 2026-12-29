# canopa-tools

Maintain and release a [CPS](https://github.com/kevinard/cps) package
repository. CPS builds, signs, and installs packages; these tools run it over a
whole tree of recipes. Canopa's package repositories use them, and so can yours.

```sh
canopa-tools check                  # pins, build order, and manifest rules
canopa-tools try apps/hello         # build one recipe without publishing it
canopa-tools build -j 4             # build and publish what changed
canopa-tools check-updates          # look for new upstream releases
```

- [Recipe repositories](docs/repositories.md): `repo.kdl`, building, release tracks, and upstream checks.
- [Publish your own packages](docs/publishing.md): a template that builds, signs, and uploads to static hosting.
- [Installation media](docs/iso.md): an ISO that boots from a USB stick or a CD and installs offline.
- [Disk images](docs/disk.md): a ready-made disk for cloud servers and virtual machines.
- [Build on another machine](docs/remote-builds.md): publish what a separate builder uploads, without giving it a signing key.
- [Releases](docs/releases.md): rehearse, promote, and roll out a distribution release from separate hosts.
- [Kernel livepatches](docs/livepatches.md): build and sign a livepatch package.

## Install

You need `cps` on your `PATH`, or its path in `CPS_BIN`, and `git`, `curl`, and
OpenSSL 3.5 or newer. Checking for upstream releases also needs
[nvchecker](https://nvchecker.readthedocs.io/), and building for another machine
needs `rsync`.

```sh
cargo install --locked --git https://github.com/kevinard/canopa-tools
```

[cps.pin](cps.pin) names the CPS commit this version is tested with. The tools
use CPS only through its command line, so other versions work as long as those
commands do.

## Develop

```sh
export CPS_BIN=/path/to/cps
cargo test
cargo build
for test in tree receive iso disk livepatch-build release-ci release-notes deploy-mirror publisher-template; do
    bash tests/$test.sh
done
```

The scripts in `tests/` run real sandboxed builds as an ordinary user. They
need the tools in [CPS's CI image](https://github.com/kevinard/cps/blob/main/ci/Dockerfile),
`erofs-utils`, and `rsync`.
