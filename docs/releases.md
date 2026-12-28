# Releases

[canopa-tools](../README.md)

The scripts in [`scripts/`](../scripts) split distribution releases across three
isolated environments. GitHub Actions tests the code without any signing credentials, a
self-hosted rehearsal host tests signed candidate catalogs on representative
images, and a separate signing host signs candidates, promotes rehearsed
digests, widens rollouts, and deploys to the mirror.

## On this page

- [Keys on each host](#keys-on-each-host)
- [Configure the signing host](#configure-the-signing-host)
- [Prepare, rehearse, and promote](#prepare-rehearse-and-promote)
- [Rehearsal cases](#rehearsal-cases)
- [Widen a phased rollout](#widen-a-phased-rollout)
- [Deploy and refresh the mirror](#deploy-and-refresh-the-mirror)
- [Upload to static hosting](#upload-to-static-hosting)
- [Rotate keys in a release process](#rotate-keys-in-a-release-process)
- [Publish signed release notes](#publish-signed-release-notes)

## Keys on each host

Keep credentials strictly partitioned so no build or rehearsal runner ever
touches a signing key:

| Host | Holds | Never holds |
| --- | --- | --- |
| Offline root key holders | Publisher [root keys](https://github.com/kevinard/cps/blob/main/docs/publisher/publishing.md#publisher-trust-root) and TUF root keys | Anything online |
| Signing host | Publisher catalog keys, TUF targets/snapshot/timestamp keys, and release notes key (files outside repo/mirror or [external signers](https://github.com/kevinard/cps/blob/main/docs/publisher/mirrors.md#release-keys-and-external-signers)) | Root keys |
| Rehearsal runner | Read-only copy of release objects and publisher trust roots | Signing or deployment credentials |
| GitHub Actions | Nothing secret | Signing keys of any kind |

> **Warning:** Give the rehearsal runner no access to the signing host and no
> write access to its repository, release requests, scripts, or mirror. Keep
> the TUF `targets` key in a hardware token attached only for deployments; daily
> refreshes need only `timestamp` (and occasionally `snapshot`). Rotate any key
> exposed to a runner that may have executed untrusted code.

## Configure the signing host

Install the reviewed CPS binary and release scripts on the signing host through
a separate administrator process, then set these variables (using **absolute
paths** for every file and directory):

| Variable | Value |
| --- | --- |
| `CPS_BIN` | Reviewed CPS binary |
| `CPS_RELEASE_REPO` | Writable publishing repository |
| `CPS_RELEASE_PUBLISHER` | Publisher name |
| `CPS_RELEASE_SIGNING_KEY` | Catalog keys outside the repo, one per line, matching the catalog threshold (`PATH`, `file:PATH`, or `command:DESCRIPTOR`) |
| `CPS_RELEASE_INPUTS` | Trusted parent directory of release requests |
| `CPS_RELEASE_SOURCE_CACHE` | Optional source cache for release build bundles |
| `CPS_RELEASE_ROLLOUT_GATE` | Administrator-installed cohort health adapter |
| `CPS_RELEASE_ROLLOUT_PLAN` | Approved JSON policy for scheduled rollout advancement |
| `CPS_RELEASE_DEPLOY` | Administrator-installed deployment adapter (such as `scripts/deploy-mirror.sh`) |
| `CPS_RELEASE_DEPLOYED_OUTPUT` | Optional file where `scripts/release.sh` writes the deployed catalog SHA-256 |

For `scripts/deploy-mirror.sh` mirror variables, see
[Serving a basic HTTPS mirror](https://github.com/kevinard/cps/blob/main/docs/publisher/mirrors.md#serving-a-basic-https-mirror) and
[cps-repo(1)](https://github.com/kevinard/cps/blob/main/docs/reference/man/cps-repo.1).

## Prepare, rehearse, and promote

1. **Prepare on the signing host:**

   ```sh
   bash scripts/release.sh prepare REQUEST /path/to/new-snapshot
   ```

   Runs `cps publish release --prepare` from `REQUEST/release.kdl` (leaving
   `repo/current` and the live mirror untouched) and writes a snapshot containing
   catalogs, shards, manifests, blobs, attestations, file indexes, rebuild
   inputs, archived sources, the publisher's `trust-root.json`, `candidate`,
   and `base`. Record both printed digests.

2. **Transfer the snapshot one-way to the rehearsal host:** Place the snapshot,
   case directories, VM gate adapter, companion repos, and public keys inside
   one absolute directory `CPS_REHEARSAL_DATA` (bind-mounted read-only inside
   the pinned image) and configure `CPS_REHEARSAL_REPO` (snapshot dir),
   `CPS_REHEARSAL_CASES`, `CPS_REHEARSAL_VM_GATE`, and `CPS_RELEASE_PUBLISHER`.

3. **Rehearse on the self-hosted runner:** Trigger the **`Release rehearsal`**
   workflow on `main` with the request name and both digests (leave base empty
   for an initial release). It runs preflight and rehearsal on a self-hosted
   x86-64 Linux runner labeled `cps-rehearsal` with Docker. Profiles with
   trigger handlers need unprivileged user namespaces on that host, so on
   Ubuntu 24.04 and later set `kernel.apparmor_restrict_unprivileged_userns=0`.

4. **Promote on the signing host:** Once preflight and rehearsal pass, promote
   with the recorded candidate digest:

   ```sh
   bash scripts/release.sh promote REQUEST REHEARSED_SHA256
   ```

   Promotion rebuilds with `--expect-catalog`, checks that both digest and base
   still match, advances `repo/current`, and runs `CPS_RELEASE_DEPLOY`.

## Rehearsal cases

Each named directory under `CPS_REHEARSAL_CASES` holds a required `image.kdl`
(pinned trust roots, target profile, and architecture), an optional `baselines`
file (extra historical catalog digests, one per line), and an optional
`before-upgrade` executable.

> **Warning:** Rehearsal cases must cover every release profile signed in the
> candidate catalog. `scripts/rehearse-release.sh` fails if any signed profile has
> no matching case.

Before any case runs, `cps repo verify` checks that every object the candidate
reaches is in the snapshot with the signed digest, including payloads, rebuild
inputs, and archived sources, and that each archived recipe authenticates
against its attestation.

For each case, the runner tests fresh install plus upgrades from the current
signed profile and every `baselines` digest, invokes `before-upgrade` (args:
CPS binary, baseline root, baseline digest, candidate digest) before upgrading,
and runs `CPS_REHEARSAL_VM_GATE` (args: `fresh`|`upgrade`, profile, candidate
digest, baseline digest, resulting root, previous root).

## Widen a phased rollout

Advance a [phased rollout](https://github.com/kevinard/cps/blob/main/docs/publisher/profiles.md#phased-profile-updates) manually on the
signing host after your health adapter approves (raises `rollout-percentage`
while keeping cohort assignments unchanged):

```sh
bash scripts/release.sh widen CURRENT_SHA256 PROFILE PERCENTAGE
```

For scheduled advancement, write JSON at `CPS_RELEASE_ROLLOUT_PLAN` with
`catalog` (initial promoted digest), `profile`, and `percentages` (at least two
strictly increasing steps from `0` to `100` starting at the initial percentage),
then schedule `bash scripts/release.sh advance` (requires `jq`). Each run advances at
most one step; `CPS_RELEASE_ROLLOUT_GATE` returns exit status `75` to defer and
wait for more observations.

## Deploy and refresh the mirror

`scripts/release.sh` invokes `CPS_RELEASE_DEPLOY` with the repository, publisher, and
exact catalog digest, recording the deployed digest in `.ci-deployed-catalog`.
The bundled adapter runs [`cps repo deploy`](https://github.com/kevinard/cps/blob/main/docs/publisher/mirrors.md#serving-a-basic-https-mirror).
If deployment fails after promotion, retry safely with:

```sh
bash scripts/release.sh deploy-current CURRENT_SHA256
```

Schedule `bash scripts/release.sh refresh-mirror` daily on the signing host (requires
`CPS_MIRROR_DIR`, `jq`, `stat`, `timeout`). It exits without writing if more
than 48 hours remain on an unchanged origin timestamp; otherwise it invokes the
adapter with `refresh`, running `cps repo refresh` without touching `targets` or
catalog keys. It keeps serving the deployed catalog, even if the repository has
published newer ones since. As defense in depth, `scripts/release.sh` strips
`CPS_RELEASE_SIGNING_KEY` from the adapter's environment on every deployment and
refresh.

## Upload to static hosting

The signing host does not have to serve the mirror. Set `CPS_MIRROR_UPLOAD` to a
command that copies the directory `{}` to an object storage bucket or a web
server, and the bundled adapter runs it after every deployment and refresh:

```sh
export CPS_MIRROR_UPLOAD='rclone copy --update --use-server-modtime {} remote:bucket'
```

The command runs four times, so that clients never see metadata before the files
it names. It must replace changed files and never delete others. The two options
let rclone skip unchanged files without a request for each one. Do not use
`--size-only`: a new timestamp can have the size of the old one.

With an upload, `refresh-mirror` always refreshes and uploads, so run it once a
day. If an upload fails, the hosting keeps the previous release, and the next
`refresh-mirror` completes the new one.

The hosting must:

- answer 404 for a missing file. Clients look for the next TUF root on every
  sync, and a 403, which some buckets send, makes the sync fail;
- not cache `metadata/timestamp.json`, `publisher.json`, or 404 answers. All
  other files never change.

## Rotate keys in a release process

Keep publisher root keys off the signing host at all times:

1. Sign the next trust root version via `cps repo trust rotate` or `draft` /
   `sign` / `commit` ([Rotate, revoke, and recover keys](https://github.com/kevinard/cps/blob/main/docs/publisher/publishing.md#rotate-revoke-and-recover-keys)).
2. Update `CPS_RELEASE_SIGNING_KEY` on the signing host if catalog keys changed.
3. Publish the next release (or run `cps repo resign`), then run
   `bash scripts/release.sh deploy-current` with the new catalog digest.

> **Warning:** Renew your trust root well before its `expires` timestamp: clients
> reject new current catalogs signed under an expired trust root regardless of
> mirror refresh policy.

Rotate your mirror's TUF root separately via
[Rotating a mirror's TUF root](https://github.com/kevinard/cps/blob/main/docs/publisher/mirrors.md#rotating-a-mirrors-tuf-root). Exercise
the full split workflow locally with `bash tests/release-ci.sh`.

## Publish signed release notes

After deploying a mirror, publish a signed GitHub Release carrying the mirror
URL, catalog digest, and trust-anchor fingerprints (rerun with the same digest
to retry safely):

```sh
bash scripts/publish-release-notes.sh PUBLISHER [DEPLOYED_CATALOG_SHA256]
```

Requires `gh`, `ssh-keygen`, `python3`, `jq`, and environment variables
`CPS_MIRROR_URL`, `CPS_MIRROR_DIR`, `CPS_RELEASE_REPO`, `CPS_MIRROR_TUF_ROOT`,
`CPS_MIRROR_TRUST_ROOT`, `GH_REPO`, `GITHUB_SHA`, GitHub release credentials,
and `CPS_RELEASE_NOTES_SIGNING_KEY` (an Ed25519 OpenSSH private key kept
outside the web root). The script reads the deployed catalog digest from
`$CPS_RELEASE_REPO/.ci-deployed-catalog` (refusing if an explicit
`DEPLOYED_CATALOG_SHA256` differs), verifies `publisher.json`
(`"schema_version": 1`, `"kind": "publisher-bootstrap"`), and tags
`cps-mirror-<CATALOG_SHA256>` with `release-notes.md` and
`release-notes.md.sig`. Test locally with `bash tests/release-notes.sh`.

To verify independently with a trusted `cps-release-notes.pub`:

```sh
printf 'cps-release namespaces="cps-release-notes" %s\n' \
    "$(cat cps-release-notes.pub)" > cps-release-allowed-signers
ssh-keygen -Y verify -f cps-release-allowed-signers -I cps-release \
    -n cps-release-notes -s release-notes.md.sig < release-notes.md
```
