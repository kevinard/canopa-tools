# Recipe repositories

[canopa-tools](../README.md)

A recipe repository is a Git repository with a `repo.kdl` and one directory per
recipe, `recipes/CATEGORY/NAME`, holding a `build.kdl`, its manifests, and its
local sources. Run the commands anywhere inside it.

```kdl
schema-version 1 kind="recipe-tree"
tree publisher="canopa-extra" {
    recipes "recipes"
    worker-environment "build/sandbox"
    upstream "canopa" cache="../cps-packages/.cache"
    forbid-prefix "var"
    exclusive "library/llvm"
}
```

| Node | Meaning |
| --- | --- |
| `recipes` | Directory of the recipes, `recipes` by default |
| `worker-environment` | Package that every build has installed |
| `upstream` | Another publisher whose packages the recipes build against, and its cache directory. Repeat it in order of preference |
| `forbid-prefix` | Path that no package may ship |
| `exclusive` | Recipe that builds alone, with every CPU |

## Change a package

Edit the recipe, then raise its revision and refresh the digests it pins. A
published version never changes, so every change needs a new one.

```sh
canopa-tools bump apps/hello
canopa-tools update-pins recipes/apps/hello
canopa-tools try apps/hello
```

`update-pins` downloads missing sources. A recipe directory may also have an
executable `sources.sh`, which receives the directory to put generated sources
in. `try` leaves the package in `.cache/try`; the next `build` publishes that
result if nothing changed since.

`canopa-tools check` verifies pins, build order, and manifest rules offline. It
exits with status 3 when it finds a problem, which makes it a good CI check.

## Build and publish

```sh
canopa-tools build
canopa-tools image
```

`build` publishes new and changed recipes, in dependency order, to the signed
repository in `.cache/rolling/repo`. The first run creates its keys in
`.cache/keys`. Name recipes to build only those and what they need, and use
`-j` to build several at once. `--keep-going` continues with unrelated recipes
after a failure, and `--check-reproducible` builds each recipe twice and
requires equal results.

To sign on another machine instead, see [Build on another machine](remote-builds.md).

`image` installs the published packages into a scratch image and verifies it.

Builds keep toolchain trees in `.cache/toolchains`, which makes the next ones
start faster. You can delete it when nothing is building.

> **Warning:** Back up `.cache/keys` and the repository. Clients trust the key,
> and nothing can recreate it.

These variables change the defaults:

| Variable | Default |
| --- | --- |
| `CPS_BIN` | `cps` on `PATH` |
| `CPS_TREE_CACHE` | `.cache` in the repository |
| `CPS_TREE_KEY` | `.cache/keys/PUBLISHER.der` |
| `CPS_TREE_UPSTREAM_PUBLISHER` | The upstream's `cache` in `repo.kdl`; the publisher is in capitals, with `_` for other characters |
| `CPS_TREE_JOBS` | 1 recipe at a time |
| `CPS_TREE_BUILD_JOBS` | The CPUs, divided between concurrent recipes |
| `CPS_DISTFILES` | More directories to look for sources in, separated by `:` |
| `CPS_WORKER_CONFIG` | A build worker configuration generated from `repo.kdl` |

## Release tracks

A track is a supported release that keeps its own fixes while `main` moves on.
Every upstream needs a track of the same name first. From a clean `main` whose
recipes are all published:

```sh
canopa-tools mint-track 2027
```

This branches the published packages into `.cache/tracks/2027`, tags
`track/2027`, and creates the branch `release/2027`, whose `TRACK` file makes
the commands work on the track. Nothing is rebuilt or pushed.

On a track, `bump` adds a suffix: a fix on top of `1.4.0-2` is `1.4.0-2.2027.1`.
Fix `main` and newer tracks first. `build` refuses a package that they do not
publish at a higher version, because clients that move forward would lose the
fix.

After rotating the publisher's trust root on `main`, run
`canopa-tools resign` on each track. See CPS's guide to
[release tracks](https://github.com/kevinard/cps/blob/main/docs/publisher/tracks.md)
for how clients follow and leave one.

## Check for upstream releases

```sh
canopa-tools check-updates
canopa-tools check-updates --format markdown --fail-on-updates
```

This works out where each recipe's releases come from by its source URL, or by
the `source-repo` and `homepage` of its manifest, and asks nvchecker. It uses
`GITHUB_TOKEN` and `GITLAB_TOKEN` when set. `--check-coverage` instead lists the
recipes it cannot check, offline.

An `updates.kdl` at the root of the repository sets the policy:

```kdl
schema-version 1 kind="tree-updates"
updates {
    watchlist "system/kernel-unsigned" "library/openssl"
    ignore "system/cps"
    directory-host "ftp.gnu.org"
}
```

Recipes on the `watchlist` are reported first, and `--watchlist-only` checks
nothing else. A `directory-host` serves plain directory listings beside its
tarballs.

For a recipe that needs its own rule, put an `updates.kdl` in its directory with
the [nvchecker settings](https://nvchecker.readthedocs.io/en/latest/usage.html)
to use, or `updates ignore=#true`:

```kdl
schema-version 1 kind="recipe-updates"
updates {
    source "regex"
    url "https://www.example.org/releases"
    regex "example-([0-9.]+)\\.tar"
}
```
