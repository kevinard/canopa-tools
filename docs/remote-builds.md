# Build on another machine

[canopa-tools](../README.md)

`canopa-tools build` normally builds and signs on one machine. Recipes run code,
so for official releases you can split the two: a builder that holds no catalog
key uploads what it built, and a publishing machine checks and signs it. Local
builds keep working as before, for development and tests.

Both machines need `rsync`.

## Set up the publishing machine

1. Clone the recipe repository. Only recipes in `main` of its `origin` can be
   published, or in `release/NAME` on a checkout of a release track.
2. Put the publishing repository in `.cache/rolling/repo` of the checkout, and
   that of every upstream in its own cache directory. `--cache` and
   `--upstream` change these places.
3. Copy the builder's public key to `builder-public.der` in the publishing
   repository. The builder creates it as `keys/builder-public.der` in its cache
   the first time it runs, and then stops because the key is not accepted yet.
4. Create the inbox. The builder logs in as its owner, and the user who runs
   `receive` shares its group: `chmod 2770` keeps that group on every upload.
   Keep the catalog key out of the inbox owner's reach.

```sh
canopa-tools receive --key command:/etc/cps/signers/catalog.signer.kdl /srv/canopa/inbox
```

It handles every complete upload and exits, so run it again when more arrive.
A path unit of systemd can do that with
`PathExistsGlob=/srv/canopa/inbox/*.json`.

Give the builder two SSH keys, limited to rsync in one direction each by
`rrsync`, which comes with rsync and needs Python:

```text
restrict,command="rrsync -wo /srv/canopa/inbox" ssh-ed25519 AAAA... inbox
restrict,command="rrsync -ro /srv/canopa/checkout/.cache/rolling" ssh-ed25519 AAAA... published
```

Repository files are readable only by the user who runs `receive`. For the
second key, either log in as that user, or show the directory to the builder's
user through a read-only bind mount with `X-mount.idmap`.

## Build

Give each key a `Host` in the builder's `~/.ssh/config`, here `canopa-inbox` and
`canopa-published`. Then build from a clean checkout of a commit that is merged:

```sh
canopa-tools build --cache ~/canopa-official --inbox canopa-inbox: --published canopa-published:
```

The builder copies the publishing repository into its cache, which can take a
while the first time. It uploads each package, waits for the result, and updates
its copy before building what depends on that package. A remote build needs a
cache of its own, but can share downloads with a local one through
`CPS_DISTFILES`.

If the connection or the publishing machine fails, run the same command again.
Packages that were built but not published are submitted again without a rebuild.

## What is checked

The recipe must be the one in Git, apart from the catalogs it was built against
and the worker environment from `repo.kdl`. Those catalogs must be the
publishing machine's own, and it works out the toolchain again from them.
The builder's signature, the digest of every file, and the paths that `repo.kdl`
forbids are checked too. A rejected upload leaves the repository unchanged, and
the builder prints the reason.

> **Warning:** A compromised builder can still put harmful files in a package
> whose recipe is approved. Only a second, independent build reveals that.

## Release

Publishing signs a catalog but does not upload it anywhere. Test the packages
from the publishing repository first. Then release that exact catalog on the
publishing machine, with the [release variables](releases.md#configure-the-signing-host)
set:

```sh
export CPS_BIN=/usr/local/bin/cps CPS_RELEASE_PUBLISHER=canopa
export CPS_RELEASE_REPO=/srv/canopa/checkout/.cache/rolling/repo
export CPS_RELEASE_DEPLOY=/opt/canopa-tools/scripts/deploy-mirror.sh
export CPS_MIRROR_DIR=/srv/canopa/web CPS_MIRROR_TUF_ROOT=/etc/cps/canopa.tuf-root.json
export CPS_MIRROR_TUF_KEYS=/etc/cps/tuf CPS_MIRROR_TRUST_ROOT=$CPS_RELEASE_REPO/trust/1.json
export CPS_MIRROR_UPLOAD='rclone copy --update --use-server-modtime {} remote:bucket'
bash /opt/canopa-tools/scripts/release.sh deploy-current CATALOG_SHA256
```

The release is refused if a newer catalog was published after your test. Run
`release.sh refresh-mirror` every day with the same variables. It renews the
released catalog and leaves newer ones private. See
[Upload to static hosting](releases.md#upload-to-static-hosting).

> **Warning:** A refresh cannot extend the release itself, which expires after
> 30 days. Release again before then, or set `CPS_MIRROR_TARGETS_LIFETIME` to a
> longer time.
