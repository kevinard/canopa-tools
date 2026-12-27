# Build on another machine

[canopa-tools](../README.md)

`canopa-tools build` builds and signs on one machine. For official releases you
can split the two: recipes run code, so the builder holds no catalog key, and a
publishing machine checks what the builder uploads before signing it.

`canopa-tools receive` is the publishing side. `build` cannot upload yet, so a
builder makes each bundle with `canopa-tools try` and uploads it as described
below.

## Set up the publishing machine

1. Clone the recipe repository. `receive` only accepts recipes that are in
   `main` of its `origin`, or in `release/NAME` on a checkout of a release track.
2. Put the publishing repository in `.cache/rolling/repo` of the checkout, and
   that of every upstream in its own cache directory. `--cache` and
   `--upstream` change these places.
3. Copy the builder's public key, `.cache/keys/builder-public.der` on the
   builder, to `builder-public.der` in the publishing repository.
4. Create an inbox that the builder can write to. Run `receive` as a user that
   can delete from it, and keep the catalog key out of the builder's reach.

```sh
canopa-tools receive --key command:/etc/cps/signers/catalog.signer.kdl /srv/canopa/inbox
```

It handles every complete upload and exits, so run it again when more arrive.

## Upload a bundle

The builder needs a current copy of the publishing repository and its trust
root, laid out as `build` leaves them. It uploads each bundle to a new directory
of the inbox, whose name it must never reuse:

| Path | Contents |
| --- | --- |
| `ID/bundle/` | The bundle, `.cache/try/CATEGORY-NAME/bundle` |
| `ID/sources/` | The recipe's sources, as in `.cache/sources`; those already in the repository can be left out |
| `ID/submission.json` | The full commit ID and the recipe, uploaded last |

```json
{"commit": "0ad0c5a1f3b2...", "recipe": "apps/hello"}
```

The outcome appears in `.cache/rolling/results/ID.json`, as
`{"status":"published","recipe":"apps/hello","catalog":"..."}` or
`{"status":"rejected","reason":"..."}`. Copy the repository again before
building a package that depends on a published one.

## What is checked

The bundle's recipe must be the one in Git, apart from the catalogs it was built
against and the worker environment from `repo.kdl`. Those catalogs must be the
publishing machine's own, and it works out the toolchain again from them.
The builder's signature, the digest of every file, and the paths that `repo.kdl`
forbids are checked too. A rejected upload leaves the repository unchanged.

> **Warning:** A compromised builder can still put harmful files in a package
> whose recipe is approved. Only a second, independent build reveals that.

Publishing signs a catalog but does not upload it anywhere. Clients see it once
you [deploy the mirror](releases.md#deploy-and-refresh-the-mirror).
